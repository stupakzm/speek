use std::io::Write;
use std::process::{Command, Stdio};

/// Where recognised text goes. `StubTyper` prints; the uictl-backed
/// implementation arrives in the last milestone.
pub trait Typer {
    fn type_text(&mut self, text: &str) -> Result<(), String>;
}

pub struct StubTyper;

impl Typer for StubTyper {
    fn type_text(&mut self, text: &str) -> Result<(), String> {
        let mut out = std::io::stdout().lock();
        out.write_all(text.as_bytes()).and_then(|_| out.flush()).map_err(|e| e.to_string())
    }
}

/// Receives individual key taps (evdev keycodes). The uictl-backed sink
/// arrives in the last milestone; `StubSink` prints the character.
pub trait KeySink {
    fn tap(&mut self, code: u16, ch: char) -> Result<(), String>;
}

pub struct StubSink;

impl KeySink for StubSink {
    fn tap(&mut self, _code: u16, ch: char) -> Result<(), String> {
        let mut out = std::io::stdout().lock();
        write!(out, "{ch}").and_then(|_| out.flush()).map_err(|e| e.to_string())
    }
}

/// Types by running `uictl key-tap CODE` once per key. The uictl daemon
/// enforces who may press what, so speek needs a registry line with `keys=`
/// covering a-z, apostrophe and space (see README).
pub struct UictlSink {
    exe: String,
}

impl UictlSink {
    pub fn new(exe: &str) -> Self {
        UictlSink { exe: exe.to_string() }
    }
}

impl KeySink for UictlSink {
    fn tap(&mut self, code: u16, _ch: char) -> Result<(), String> {
        let out = Command::new(&self.exe)
            .args(["key-tap", &code.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .map_err(|e| format!("{}: {e}", self.exe))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(format!("uictl key-tap {code}: {}", err.trim()))
        }
    }
}
