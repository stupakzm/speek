mod capture;
mod control;
mod engine;
mod hotkey;
mod keymap;
mod layout;
mod recogniser;
mod session;
mod tray;

use engine::{Engine, SharedStatus};
use session::Session;
use speek_core::config::Config;
use speek_core::ipc::Command;
use speek_core::log;
use speek_core::models::{discover, pick, project_models, search_paths, Pick};
use speek_core::state::Status;
use speek_core::typer::StubTyper;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

const USAGE: &str = concat!(
    "usage: speekd [--start] [--model NAME] [--wav FILE [--realtime]] [--hotkey-test KEY] [-v]\n",
    "  --start            begin listening as soon as the model is loaded\n",
    "  --model NAME       (with --wav) model to use instead of the configured default\n",
    "  --wav FILE         transcribe a 16 kHz mono 16-bit WAV and exit, no daemon\n",
    "  --realtime         (with --wav) feed the audio at speaking pace, to measure lag\n",
    "  --hotkey-test KEY  bind KEY (e.g. ALT+slash) and print press/release events\n",
    "  -v                 show partial and final recogniser output on stderr\n",
    "\n",
    "Normally started through `speek`. Environment: SPEEK_DISABLE=tray,hotkey,layout\n",
    "skips those desktop integrations (used by the tests)."
);

struct Args {
    start: bool,
    model: Option<String>,
    wav: Option<PathBuf>,
    realtime: bool,
    hotkey_test: Option<String>,
    verbose: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args { start: false, model: None, wav: None, realtime: false, hotkey_test: None, verbose: false };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-v" => a.verbose = true,
            "--start" => a.start = true,
            "--model" => a.model = Some(it.next().ok_or("--model needs a value")?),
            "--hotkey-test" => a.hotkey_test = Some(it.next().ok_or("--hotkey-test needs a value")?),
            "--wav" => a.wav = Some(it.next().ok_or("--wav needs a value")?.into()),
            "--realtime" => a.realtime = true,
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
    }
    Ok(a)
}

/// Offline transcription of a WAV file, for testing without a microphone.
fn transcribe_wav(cfg: &Config, args: &Args, wav: &PathBuf) -> Result<(), String> {
    let models = discover(&search_paths(cfg, project_models()));
    let wanted = args.model.as_deref().unwrap_or(&cfg.default_model);
    let found = match pick(&models, wanted) {
        Pick::Default(m) => m,
        Pick::Fallback(m) => {
            eprintln!("speekd: warning: model '{wanted}' not found, using '{}'", m.name);
            m
        }
        Pick::None => return Err("no models found in the configured model_paths".into()),
    };
    let model = recogniser::load(&found.path)?;
    let mut session = Session::new(
        model.as_ref(),
        cfg.stable_partials,
        cfg.min_lone_word_level,
        cfg.live_partials,
        Box::new(StubTyper),
        Arc::new(AtomicBool::new(true)),
        args.verbose,
    )?;
    let mut reader = hound::WavReader::open(wav).map_err(|e| format!("{}: {e}", wav.display()))?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_rate != 16_000 || spec.bits_per_sample != 16 {
        return Err(format!("{}: need 16 kHz mono 16-bit, got {spec:?}", wav.display()));
    }
    let samples: Vec<i16> =
        reader.samples::<i16>().collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    for (i, chunk) in samples.chunks(capture::CHUNK).enumerate() {
        if args.realtime {
            let due = Duration::from_secs_f64((i * capture::CHUNK) as f64 / f64::from(speek_core::audio::TARGET_RATE));
            std::thread::sleep(due.saturating_sub(started.elapsed()));
        }
        session.feed(chunk)?;
    }
    session.finish()?;
    println!();
    Ok(())
}

/// `SPEEK_DISABLE=tray,hotkey,layout` skips those desktop integrations, so
/// the integration tests never touch the real session.
fn disabled(what: &str) -> bool {
    std::env::var("SPEEK_DISABLE").is_ok_and(|v| v.split(',').any(|x| x.trim() == what))
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let cfg = Config::load()?;
    if let Some(key) = &args.hotkey_test {
        return hotkey::test(key);
    }
    if let Some(wav) = &args.wav {
        return transcribe_wav(&cfg, &args, wav);
    }

    let log_file = log::init()?;

    // Bind first: a second daemon must fail before it loads a 2.7 GB model.
    let server = control::Server::bind()?;
    log::info(&format!("speekd {} started, log: {}", env!("CARGO_PKG_VERSION"), log_file.display()));

    std::panic::set_hook(Box::new(|info| {
        // A panic in any thread is a crash: log it and exit, so a half-dead
        // daemon never lingers (the control socket would stop answering).
        log::error(&format!("panic: {info}"));
        std::process::exit(101);
    }));

    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;
    }

    let status: SharedStatus = Arc::new(Mutex::new(Status::default()));
    // Cleared by the layout watcher when the wrong keyboard layout is active.
    let typing_allowed = Arc::new(AtomicBool::new(true));
    if !disabled("layout") {
        layout::spawn(status.clone(), typing_allowed.clone(), cfg.layout.clone());
    }
    let (req_tx, req_rx) = channel();
    let engine_status = status.clone();
    // Read by the global-shortcut listener (M6); toggled from the tray.
    let hotkey_enabled = Arc::new(AtomicBool::new(cfg.trigger.enabled));
    if !disabled("hotkey") {
        hotkey::spawn(
            cfg.trigger.key.clone(),
            cfg.trigger.mode,
            hotkey_enabled.clone(),
            req_tx.clone(),
        );
    }
    if !disabled("tray") {
        tray::spawn(
            status.clone(),
            cfg.clone(),
            project_models(),
            req_tx.clone(),
            hotkey_enabled,
            stop.clone(),
        );
    }
    let (verbose, start_now) = (args.verbose, args.start);
    let engine_tx = req_tx.clone();
    let engine = std::thread::spawn(move || {
        let mut e = Engine::new(cfg, project_models(), verbose, engine_status, typing_allowed);
        e.load_initial();
        if start_now {
            let (tx, _rx) = channel();
            let _ = engine_tx.send(engine::Request { cmd: Command::Start, reply: tx });
        }
        e.run(req_rx);
    });

    server.serve(req_tx.clone(), &status, &stop);

    // Ctrl-C / SIGTERM / `quit`: stop the engine cleanly (flushes the utterance).
    let (tx, rx) = channel();
    if req_tx.send(engine::Request { cmd: Command::Quit, reply: tx }).is_ok() {
        let _ = rx.recv();
    }
    let _ = engine.join();
    log::info("speekd exiting");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("speekd: {e}");
            ExitCode::FAILURE
        }
    }
}
