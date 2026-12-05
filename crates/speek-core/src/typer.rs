use crate::uictl;
use std::io::Write;
use std::path::PathBuf;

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

/// Types through uictld, connected as `speek` (see `uictl`). uictld
/// enforces who may press what, so it needs a registry line for `speek`
/// with `keys=` covering a-z, apostrophe, space, comma, dot and minus (see README).
///
/// Connects on the first tap. After an I/O error the connection is dropped
/// and the next tap reconnects; the failed tap is not retried, since whether
/// it reached the device is unknown (uictl WIRE.md §8: no replay).
pub struct UictlSink {
    path: PathBuf,
    conn: Option<uictl::Conn>,
}

impl UictlSink {
    pub fn new(path: PathBuf) -> Self {
        UictlSink { path, conn: None }
    }
}

impl KeySink for UictlSink {
    fn tap(&mut self, code: u16, _ch: char) -> Result<(), String> {
        let mut conn = match self.conn.take() {
            Some(c) => c,
            None => uictl::Conn::connect(&self.path).map_err(|e| e.to_string())?,
        };
        let r = conn.key_tap(code);
        if !matches!(r, Err(uictl::Error::Io(_))) {
            self.conn = Some(conn);
        }
        r.map_err(|e| format!("key {code}: {e}"))
    }
}
