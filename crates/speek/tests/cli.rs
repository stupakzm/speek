//! Drives the real `speek` binary with an isolated config and runtime dir.

use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_speek");

struct Env {
    root: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let root = std::env::temp_dir().join(format!("spk-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("rt")).unwrap();
        Env { root }
    }

    fn speek(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .args(args)
            .env("XDG_RUNTIME_DIR", self.root.join("rt"))
            .env("XDG_CONFIG_HOME", self.root.join("cfg"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .output()
            .unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Run a freshly copied binary. While a test copies one, the copy is open
/// for writing, and a process another test thread forks then inherits that
/// handle until it execs; running the copy meanwhile fails with ETXTBSY.
/// The window is short, so wait it out.
fn output_retrying(cmd: &mut Command) -> Output {
    for _ in 0..100 {
        match cmd.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return r.unwrap(),
        }
    }
    panic!("copied binary stayed busy for 2 s")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn help_lists_every_command() {
    let env = Env::new("help");
    for flag in ["-h", "--help"] {
        let out = env.speek(&[flag]);
        assert!(out.status.success());
        let t = text(&out.stdout);
        for cmd in ["start", "stop", "toggle", "status", "model", "config", "autostart", "words", "quit"] {
            assert!(t.contains(cmd), "{flag}: missing {cmd} in\n{t}");
        }
    }
}

#[test]
fn config_set_get_roundtrip_and_validation() {
    let env = Env::new("config");
    assert!(env.speek(&["config", "set", "trigger.mode", "hold"]).status.success());
    assert_eq!(text(&env.speek(&["config", "get", "trigger.mode"]).stdout).trim(), "hold");
    assert_eq!(text(&env.speek(&["config", "get", "stable_partials"]).stdout).trim(), "3");

    for bad in [
        &["config", "set", "trigger.mode", "sideways"][..],
        &["config", "set", "stable_partials", "0"][..],
        &["config", "set", "no.such.key", "1"][..],
    ] {
        let out = env.speek(bad);
        assert_eq!(out.status.code(), Some(1), "{bad:?}");
        assert!(text(&out.stderr).starts_with("speek: "), "{}", text(&out.stderr));
    }
    // A failed set must not have changed anything.
    assert_eq!(text(&env.speek(&["config", "get", "trigger.mode"]).stdout).trim(), "hold");
}

#[test]
fn malformed_config_file_is_an_error_not_silently_defaults() {
    let env = Env::new("badcfg");
    let dir = env.root.join("cfg/speek");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "this is = = not toml").unwrap();
    let out = env.speek(&["config", "get", "layout"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("config.toml"), "{}", text(&out.stderr));
}

#[test]
fn daemon_commands_explain_when_it_is_not_running() {
    let env = Env::new("down");
    let st = env.speek(&["status"]);
    assert_eq!(st.status.code(), Some(3));
    assert!(text(&st.stdout).contains("not running"));
    for cmd in ["start", "stop", "toggle", "quit"] {
        let out = env.speek(&[cmd]);
        assert_eq!(out.status.code(), Some(1), "{cmd}");
        assert!(text(&out.stderr).contains("not running"), "{cmd}: {}", text(&out.stderr));
    }
}

#[test]
fn autostart_on_status_off() {
    let env = Env::new("auto");
    // `autostart on` records the binary's own path and wants speekd beside it,
    // so run a copy in a folder that has a stand-in speekd.
    let bin = env.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(BIN, bin.join("speek")).unwrap();
    std::fs::write(bin.join("speekd"), "").unwrap();
    let run = |args: &[&str]| {
        output_retrying(Command::new(bin.join("speek")).args(args).env("XDG_CONFIG_HOME", env.root.join("cfg")))
    };

    assert!(text(&run(&["autostart", "status"]).stdout).contains("off"));
    let on = run(&["autostart", "on"]);
    assert!(on.status.success(), "{}", text(&on.stderr));
    let file = env.root.join("cfg/autostart/speek.desktop");
    let body = std::fs::read_to_string(&file).unwrap();
    assert!(body.contains(&format!("Exec={}", bin.join("speek").display())), "{body}");
    assert!(text(&run(&["autostart", "status"]).stdout).contains("on ("));
    assert!(run(&["autostart", "off"]).status.success());
    assert!(!file.exists());
    assert!(text(&run(&["autostart", "off"]).stdout).contains("already off"));
}

#[test]
fn autostart_on_refuses_without_the_daemon_binary() {
    let env = Env::new("auto-nodaemon");
    let bin = env.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(BIN, bin.join("speek")).unwrap();
    let out = output_retrying(
        Command::new(bin.join("speek")).args(["autostart", "on"]).env("XDG_CONFIG_HOME", env.root.join("cfg")),
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("speekd not found"), "{}", text(&out.stderr));
    assert!(!env.root.join("cfg/autostart/speek.desktop").exists());
}

#[test]
fn words_add_dedups_filters_and_lists() {
    let env = Env::new("words");
    assert!(text(&env.speek(&["words", "list"]).stdout).is_empty());
    let out = env.speek(&["words", "add", "Gold", "ferry", "42"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "added: gold ferry\n");
    assert_eq!(text(&env.speek(&["words", "add", "gold"]).stdout), "nothing new\n");
    assert_eq!(text(&env.speek(&["words", "list"]).stdout), "gold\nferry\n");
    assert_eq!(std::fs::read_to_string(env.root.join("cfg/speek/misheard.txt")).unwrap(), "gold\nferry\n");
    assert!(!env.speek(&["words", "add"]).status.success());
}
