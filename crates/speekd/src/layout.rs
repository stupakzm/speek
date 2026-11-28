//! Watches GNOME's active keyboard layout. speek types raw keycodes, so
//! typing is only safe while the active layout is the one the keymap was
//! built from. On any other layout typing pauses (yellow) and resumes by
//! itself when the right layout is active again.

use crate::engine::SharedStatus;
use speek_core::log;
use speek_core::state::{Level, Problem};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SCHEMA: &str = "org.gnome.desktop.input-sources";

/// All quoted strings of a GVariant like `[('xkb', 'us'), ('xkb', 'ua')]`,
/// grouped per tuple.
fn parse_sources(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else { break };
        let inner = &rest[open + 1..open + close];
        let q: Vec<&str> = inner.split('\'').skip(1).step_by(2).collect();
        if let [kind, id] = q[..] {
            out.push((kind.to_owned(), id.to_owned()));
        }
        rest = &rest[open + close + 1..];
    }
    out
}

fn gsettings_get(key: &str) -> Option<String> {
    let out = Command::new("gsettings").args(["get", SCHEMA, key]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The active input source id (`us`, `ua`, `us+dvorak`, ...). GNOME keeps the
/// most recently used source first in `mru-sources`; before the first switch
/// that list can be empty, so fall back to `sources[current]`.
pub fn active() -> Option<String> {
    if let Some(first) = gsettings_get("mru-sources").and_then(|s| parse_sources(&s).into_iter().next()) {
        return Some(first.1);
    }
    let sources = parse_sources(&gsettings_get("sources")?);
    let current = gsettings_get("current")?;
    let idx: usize = current.trim_start_matches("uint32").trim().parse().ok()?;
    sources.get(idx).map(|s| s.1.clone())
}

fn apply(status: &SharedStatus, allowed: &AtomicBool, expected: &str, active: Option<String>) {
    let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
    let ok = active.as_deref().is_none_or(|a| a == expected);
    // Do not clobber a keymap failure reported at startup.
    let keymap_failed = matches!(&st.layout_problem, Some(p) if p.level == Level::Fail);
    if st.layout != active {
        match (&active, ok) {
            (Some(a), true) => log::info(&format!("layout '{a}' active, typing enabled")),
            (Some(a), false) => {
                log::warn(&format!("layout '{a}' active (expected '{expected}'), typing paused"))
            }
            (None, _) => {}
        }
    }
    st.layout = active.clone();
    if !keymap_failed {
        st.layout_problem = if ok {
            None
        } else {
            let msg = format!(
                "layout '{}' is active, typing paused (expected '{expected}')",
                active.as_deref().unwrap_or("?")
            );
            st.last_error = Some(msg.clone());
            Some(Problem { level: Level::Warn, msg })
        };
    }
    allowed.store(ok && !keymap_failed, Ordering::SeqCst);
}

/// Follow layout changes for the life of the process. If `gsettings` is
/// missing (not GNOME) typing stays enabled and this logs once.
pub fn spawn(status: SharedStatus, allowed: Arc<AtomicBool>, expected: String) {
    std::thread::spawn(move || {
        let mut warned = false;
        loop {
            apply(&status, &allowed, &expected, active());
            let child = Command::new("gsettings")
                .args(["monitor", SCHEMA])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            match child {
                Ok(mut child) => {
                    if let Some(out) = child.stdout.take() {
                        for line in BufReader::new(out).lines() {
                            if line.is_err() {
                                break;
                            }
                            apply(&status, &allowed, &expected, active());
                        }
                    }
                    let _ = child.wait();
                }
                Err(e) if !warned => {
                    warned = true;
                    log::warn(&format!("cannot watch the keyboard layout ({e}); typing stays enabled"));
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sources() {
        let v = parse_sources("[('xkb', 'us'), ('xkb', 'ua'), ('ibus', 'libpinyin')]");
        assert_eq!(
            v,
            [("xkb".into(), "us".into()), ("xkb".into(), "ua".into()), ("ibus".into(), "libpinyin".into())]
        );
        assert!(parse_sources("@a(ss) []").is_empty());
        assert_eq!(parse_sources("[('xkb', 'us+dvorak')]")[0].1, "us+dvorak");
    }
}
