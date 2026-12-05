use crate::capture::{self, Capture};
use crate::recogniser::SpeechModel;
use crate::keymap::{Keymap, KeymapTyper};
use crate::session::Session;
use speek_core::config::Config;
use speek_core::ipc::Command;
use speek_core::log;
use speek_core::models::{
    discover, last_model_path, load_order, read_last_model, search_paths, write_last_model,
    Model as FoundModel,
};
use speek_core::state::{Level, Problem, Status};
use speek_core::typer::{KeySink, StubSink, UictlSink};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type SharedStatus = Arc<Mutex<Status>>;

pub struct Request {
    pub cmd: Command,
    pub reply: Sender<Result<String, String>>,
}

pub struct Engine {
    cfg: Config,
    project_models: Option<PathBuf>,
    verbose: bool,
    status: SharedStatus,
    typing_allowed: Arc<AtomicBool>,
    keymap: Option<Keymap>,
    model: Option<Box<dyn SpeechModel>>,
    session: Option<Session>,
    capture: Option<Capture>,
    audio_rx: Option<Receiver<Vec<i16>>>,
    err_rx: Option<Receiver<String>>,
}

impl Engine {
    pub fn new(
        cfg: Config,
        project_models: Option<PathBuf>,
        verbose: bool,
        status: SharedStatus,
        typing_allowed: Arc<AtomicBool>,
    ) -> Engine {
        Engine {
            cfg,
            project_models,
            verbose,
            status,
            typing_allowed,
            keymap: None,
            model: None,
            session: None,
            capture: None,
            audio_rx: None,
            err_rx: None,
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn found_models(&self) -> Vec<FoundModel> {
        discover(&search_paths(&self.cfg, self.project_models.clone()))
    }

    fn set_problem(&self, slot: fn(&mut Status) -> &mut Option<Problem>, level: Level, msg: String) {
        match level {
            Level::Warn => log::warn(&msg),
            Level::Fail => log::error(&msg),
        }
        let mut st = self.st();
        st.last_error = Some(msg.clone());
        *slot(&mut st) = Some(Problem { level, msg });
    }

    fn runtime(st: &mut Status) -> &mut Option<Problem> {
        &mut st.runtime_problem
    }
    fn model_slot(st: &mut Status) -> &mut Option<Problem> {
        &mut st.model_problem
    }
    fn layout_slot(st: &mut Status) -> &mut Option<Problem> {
        &mut st.layout_problem
    }

    /// Load the configured default (or the next one) at startup.
    pub fn load_initial(&mut self) {
        match Keymap::new(&self.cfg.layout) {
            Ok(k) => self.keymap = Some(k),
            Err(e) => {
                self.set_problem(Self::layout_slot, Level::Fail, format!("keymap: {e}"));
            }
        }
        let models = self.found_models();
        let last_path = last_model_path();
        let last = read_last_model(&last_path).unwrap_or_else(|e| {
            log::warn(&format!("ignoring the remembered model: {e}"));
            None
        });
        let default = self.cfg.default_model.clone();
        let wanted = last.clone().unwrap_or_else(|| default.clone());
        let mut failed = Vec::new();
        for m in load_order(&models, last.as_deref(), &default) {
            match self.load_model(m) {
                Ok(()) if m.name == wanted => return,
                Ok(()) => {
                    let why = if failed.is_empty() {
                        format!("model '{wanted}' not found")
                    } else {
                        failed.join("; ")
                    };
                    let msg = format!("{why}, using '{}'", m.name);
                    self.set_problem(Self::model_slot, Level::Warn, msg);
                    return;
                }
                Err(e) => {
                    log::warn(&format!("model {}: {e}", m.name));
                    failed.push(format!("model '{}': {e}", m.name));
                }
            }
        }
        let msg = if failed.is_empty() {
            "no models found in the configured model_paths".to_owned()
        } else {
            failed.join("; ")
        };
        self.set_problem(Self::model_slot, Level::Fail, msg);
    }

    fn load_model(&mut self, m: &FoundModel) -> Result<(), String> {
        self.st().busy = true;
        log::info(&format!("loading model {} ({})", m.name, m.path.display()));
        let loaded = crate::recogniser::load(&m.path);
        let status = self.status.clone();
        let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
        st.busy = false;
        match loaded {
            Ok(model) => {
                self.model = Some(model);
                st.model = Some(m.name.clone());
                st.model_problem = None;
                drop(st);
                log::info(&format!("model {} ready", m.name));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn start(&mut self) -> Result<String, String> {
        if self.capture.is_some() {
            return Ok("already listening\n".into());
        }
        let Some(model) = &self.model else {
            return Err("no model loaded".into());
        };
        let Some(keymap) = self.keymap.clone() else {
            return Err(format!("no usable keymap for layout '{}'", self.cfg.layout));
        };
        let sink: Box<dyn KeySink> = match self.cfg.typer.as_str() {
            "uictl" => Box::new(UictlSink::new(speek_core::uictl::socket_path()?)),
            _ => Box::new(StubSink),
        };
        let session = Session::new(
            model.as_ref(),
            self.cfg.stable_partials,
            self.cfg.min_lone_word_level,
            self.cfg.live_partials,
            Box::new(KeymapTyper::new(keymap, sink)),
            self.typing_allowed.clone(),
            self.verbose,
        )?;
        let (tx, rx) = channel();
        let (err_tx, err_rx) = channel();
        match capture::start(tx, err_tx) {
            Ok(cap) => {
                log::info(&format!("listening on '{}'", cap.device_name));
                let mut st = self.st();
                st.device = Some(cap.device_name.clone());
                st.runtime_problem = None;
                st.listening = true;
                drop(st);
                self.capture = Some(cap);
                self.session = Some(session);
                self.audio_rx = Some(rx);
                self.err_rx = Some(err_rx);
                Ok("listening\n".into())
            }
            Err(e) => {
                let msg = format!("cannot start microphone: {e}");
                self.set_problem(Self::runtime, Level::Fail, msg.clone());
                Err(msg)
            }
        }
    }

    /// Stop capture, let the recogniser finish the utterance in progress.
    fn stop(&mut self) -> Result<String, String> {
        if self.capture.is_none() {
            return Ok("not listening\n".into());
        }
        self.st().busy = true;
        self.capture = None; // drops the stream
        if let (Some(rx), Some(session)) = (&self.audio_rx, &mut self.session) {
            while let Ok(chunk) = rx.try_recv() {
                if let Err(e) = session.feed(&chunk) {
                    log::error(&format!("recogniser: {e}"));
                    break;
                }
            }
        }
        let result = self.session.as_mut().map(|s| s.finish()).unwrap_or(Ok(()));
        self.session = None;
        self.audio_rx = None;
        self.err_rx = None;
        let mut st = self.st();
        st.busy = false;
        st.listening = false;
        st.runtime_problem = None;
        drop(st);
        log::info("stopped listening");
        result.map(|_| "stopped\n".into())
    }

    fn switch_model(&mut self, name: &str) -> Result<String, String> {
        let models = self.found_models();
        let m = models
            .iter()
            .find(|m| m.name == name)
            .cloned()
            .ok_or_else(|| format!("model '{name}' not found (try `speek model`)"))?;
        self.stop()?;
        self.model = None; // free the old one before loading a big new one
        match self.load_model(&m) {
            Ok(()) => {
                // Not remembering it costs only the next startup's choice.
                if let Err(e) = write_last_model(&last_model_path(), &m.name) {
                    log::warn(&format!("cannot remember the model: {e}"));
                }
                Ok(format!("model: {}\n", m.name))
            }
            Err(e) => {
                self.set_problem(Self::model_slot, Level::Fail, e.clone());
                Err(e)
            }
        }
    }

    fn list_models(&self) -> String {
        let active = self.st().model.clone();
        let mut s = String::new();
        for m in self.found_models() {
            let mark = if Some(&m.name) == active.as_ref() { "*" } else { " " };
            s += &format!("{mark} {}  ({})\n", m.name, m.path.display());
        }
        if s.is_empty() {
            s = "no models found\n".into();
        }
        s
    }

    /// Returns false when the daemon should exit.
    fn handle(&mut self, cmd: Command) -> (Result<String, String>, bool) {
        let r = match cmd {
            Command::Start => self.start(),
            Command::Stop => self.stop(),
            Command::Toggle => {
                if self.capture.is_some() { self.stop() } else { self.start() }
            }
            Command::Status => Ok(self.st().render()),
            Command::Models => Ok(self.list_models()),
            Command::SwitchModel(n) => self.switch_model(&n),
            Command::Quit => {
                let r = self.stop();
                return (r.map(|_| "bye\n".into()), false);
            }
        };
        (r, true)
    }

    fn pump_audio(&mut self) {
        let mut failed = None;
        if let (Some(rx), Some(session)) = (&self.audio_rx, &mut self.session) {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => {
                    if let Err(e) = session.feed(&chunk) {
                        failed = Some(format!("recogniser: {e}"));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => failed = Some("audio capture stopped".into()),
            }
        }
        let stream_err = self.err_rx.as_ref().and_then(|r| r.try_recv().ok());
        if let Some(e) = stream_err {
            // Stays recording: xruns and device changes are often transient.
            self.set_problem(Self::runtime, Level::Warn, format!("audio: {e}"));
        }
        if let Some(e) = failed {
            let _ = self.stop();
            self.set_problem(Self::runtime, Level::Fail, e);
        }
    }

    pub fn run(&mut self, requests: Receiver<Request>) {
        loop {
            let req = if self.capture.is_some() {
                self.pump_audio();
                match requests.try_recv() {
                    Ok(r) => Some(r),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(_) => return,
                }
            } else {
                match requests.recv() {
                    Ok(r) => Some(r),
                    Err(_) => return,
                }
            };
            if let Some(req) = req {
                let (res, keep_running) = self.handle(req.cmd);
                let _ = req.reply.send(res);
                if !keep_running {
                    return;
                }
            }
        }
    }
}
