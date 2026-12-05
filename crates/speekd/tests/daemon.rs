//! Runs the real `speekd` against an isolated environment (own config, log
//! and runtime dir, no tray/hotkey/layout watcher) and talks to it over the
//! control socket. Nothing here needs a microphone. The one test that loads
//! a real Vosk model is behind the `real-model` feature:
//! `cargo test -p speekd --features real-model --test daemon real_model`.

use speek_core::ipc::{send_to, ClientError, Command};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_speekd");

/// A spawned daemon that is killed when dropped, so a failing test never
/// leaves one running.
struct Daemon(Child);

impl std::ops::Deref for Daemon {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}
impl std::ops::DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A short path: unix socket paths are limited to ~107 bytes.
struct Env {
    root: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let root = std::env::temp_dir().join(format!("spk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("rt")).unwrap();
        Env { root }
    }

    fn sock(&self) -> PathBuf {
        self.root.join("rt/speek.sock")
    }

    fn write_config(&self, text: &str) {
        let dir = self.root.join("cfg/speek");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), text).unwrap();
    }

    fn spawn(&self) -> Daemon {
        Daemon(std::process::Command::new(BIN)
            .env("XDG_RUNTIME_DIR", self.root.join("rt"))
            .env("XDG_CONFIG_HOME", self.root.join("cfg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("SPEEK_DISABLE", "tray,hotkey,layout")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap())
    }

    fn ask(&self, cmd: Command) -> Result<(bool, String), ClientError> {
        send_to(&self.sock(), &cmd).map(|r| (r.ok, r.text))
    }

    /// Wait until the daemon answers `status` and `pred` accepts the text.
    fn wait_status(&self, pred: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok((true, text)) = self.ask(Command::Status) {
                if pred(&text) {
                    return text;
                }
            }
            assert!(Instant::now() < end, "daemon never reached the expected state");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn config_with_models(dir: &Path, default: &str) -> String {
    format!("default_model = \"{default}\"\nmodel_paths = [\"{}\"]\n", dir.display())
}

fn wait_exit(child: &mut Daemon) -> std::process::ExitStatus {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        assert!(Instant::now() < end, "daemon did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn no_models_is_red_start_refused_and_quit_is_clean() {
    let env = Env::new("nomodels");
    let empty = env.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    env.write_config(&config_with_models(&empty, "x"));
    let mut d = env.spawn();

    let status = env.wait_status(|s| s.contains("state: failed"));
    assert!(status.contains("no models found"), "{status}");
    let (ok, msg) = env.ask(Command::Start).unwrap();
    assert!(!ok);
    assert!(msg.contains("no model loaded"), "{msg}");

    let (ok, _) = env.ask(Command::Quit).unwrap();
    assert!(ok);
    assert!(wait_exit(&mut d).success());
    assert!(!env.sock().exists(), "socket should be removed on exit");
}

#[test]
fn invalid_model_folder_is_red_and_daemon_survives() {
    let env = Env::new("badmodel");
    let models = env.root.join("models");
    std::fs::create_dir_all(models.join("fake/am")).unwrap();
    std::fs::create_dir_all(models.join("fake/conf")).unwrap();
    env.write_config(&config_with_models(&models, "fake"));
    let mut d = env.spawn();

    let status = env.wait_status(|s| s.contains("state: failed"));
    assert!(status.contains("could not load model"), "{status}");
    assert!(d.try_wait().unwrap().is_none(), "daemon must stay alive");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);
}

/// The model last switched to is tried before the configured default, and
/// a remembered name that is really a path is ignored, not followed.
#[test]
fn remembered_model_is_tried_first_and_a_path_in_it_is_ignored() {
    let env = Env::new("lastmodel");
    let models = env.root.join("models");
    for m in ["broken-a", "broken-b"] {
        std::fs::create_dir_all(models.join(m).join("am")).unwrap();
        std::fs::create_dir_all(models.join(m).join("conf")).unwrap();
    }
    env.write_config(&config_with_models(&models, "broken-b"));
    let state = env.root.join("state/speek");
    std::fs::create_dir_all(&state).unwrap();

    std::fs::write(state.join("last-model"), "broken-a\n").unwrap();
    let mut d = env.spawn();
    let status = env.wait_status(|s| s.contains("state: failed"));
    let (a, b) = (status.find("'broken-a'"), status.find("'broken-b'"));
    assert!(a.is_some() && a < b, "remembered model first, then the default: {status}");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);

    std::fs::write(state.join("last-model"), "../broken-a\n").unwrap();
    let mut d = env.spawn();
    let status = env.wait_status(|s| s.contains("state: failed"));
    let (a, b) = (status.find("'broken-a'"), status.find("'broken-b'"));
    assert!(b.is_some() && b < a, "a path is not a name; the default comes first: {status}");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);
}

#[test]
fn second_daemon_is_refused_and_first_keeps_working() {
    let env = Env::new("second");
    let empty = env.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    env.write_config(&config_with_models(&empty, "x"));
    let mut first = env.spawn();
    env.wait_status(|_| true);

    let mut second = env.spawn();
    let out = second.wait_with_output_after_exit();
    assert!(!out.0.success());
    assert!(out.1.contains("already running"), "{}", out.1);

    assert!(env.ask(Command::Status).unwrap().0, "first daemon must still answer");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut first);
}

#[test]
fn stale_socket_after_kill_is_recovered() {
    let env = Env::new("stale");
    let empty = env.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    env.write_config(&config_with_models(&empty, "x"));
    let mut first = env.spawn();
    env.wait_status(|_| true);
    first.kill().unwrap(); // SIGKILL: no cleanup runs
    first.wait().unwrap();
    assert!(env.sock().exists(), "kill -9 leaves the socket file behind");
    assert!(matches!(env.ask(Command::Status), Err(ClientError::NotRunning)));

    let mut second = env.spawn();
    env.wait_status(|_| true);
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut second);
}

#[test]
fn garbage_and_unknown_requests_get_an_error_not_a_hang() {
    use std::io::{Read, Write};
    let env = Env::new("garbage");
    let empty = env.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    env.write_config(&config_with_models(&empty, "x"));
    let mut d = env.spawn();
    env.wait_status(|_| true);

    for req in [&b"frobnicate\n"[..], &b"model\n"[..], &b"\n"[..], &[0xff, 0xfe, b'\n'][..]] {
        let mut s = std::os::unix::net::UnixStream::connect(env.sock()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(req).unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("err "), "{req:?} -> {reply:?}");
    }
    // A client that connects and says nothing must not block others.
    let _silent = std::os::unix::net::UnixStream::connect(env.sock()).unwrap();
    assert!(env.ask(Command::Status).unwrap().0);
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);
}

/// Loads the real default model; needs ~3 GB of RAM and a few seconds. A
/// feature rather than #[ignore], so the commit run has nothing it skips
/// and the live check in .claude/checks is what runs it.
#[cfg(feature = "real-model")]
#[test]
fn real_model_loads_lists_and_rejects_unknown_switch() {
    let env = Env::new("real");
    // Default config: ~/vosk-models, default model 0.22.
    let mut d = env.spawn();
    let status = env.wait_status(|s| s.contains("state: idle"));
    assert!(status.contains("model: vosk-model-en-us-0.22"), "{status}");

    let (ok, list) = env.ask(Command::Models).unwrap();
    assert!(ok && list.contains("* vosk-model-en-us-0.22"), "{list}");
    let (ok, msg) = env.ask(Command::SwitchModel("nope".into())).unwrap();
    assert!(!ok && msg.contains("not found"), "{msg}");
    let (ok, msg) = env.ask(Command::SwitchModel("vosk-model-en-us-0.22".into())).unwrap();
    assert!(ok, "{msg}");
    let last = env.root.join("state/speek/last-model");
    assert_eq!(std::fs::read_to_string(&last).unwrap(), "vosk-model-en-us-0.22\n");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);

    // Next start: the remembered model is broken, so speek falls back to
    // the default and says so, rather than coming up with no model.
    let models = env.root.join("models");
    std::fs::create_dir_all(models.join("broken/am")).unwrap();
    std::fs::create_dir_all(models.join("broken/conf")).unwrap();
    let home = std::env::var("HOME").unwrap();
    env.write_config(&format!(
        "default_model = \"vosk-model-en-us-0.22\"\nmodel_paths = [\"{}\", \"{home}/vosk-models\"]\n",
        models.display()
    ));
    std::fs::write(&last, "broken\n").unwrap();
    let mut d = env.spawn();
    // A fallback is a warning, so the state is not "idle": wait for the model.
    let status = env.wait_status(|s| s.contains("model: vosk") || s.contains("state: failed"));
    assert!(status.contains("model: vosk-model-en-us-0.22"), "{status}");
    assert!(status.contains("'broken'"), "the fallback is reported: {status}");
    env.ask(Command::Quit).unwrap();
    wait_exit(&mut d);
}

trait WaitOutput {
    fn wait_with_output_after_exit(&mut self) -> (std::process::ExitStatus, String);
}

impl WaitOutput for Daemon {
    fn wait_with_output_after_exit(&mut self) -> (std::process::ExitStatus, String) {
        use std::io::Read;
        let status = wait_exit(self);
        let mut err = String::new();
        self.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        (status, err)
    }
}
