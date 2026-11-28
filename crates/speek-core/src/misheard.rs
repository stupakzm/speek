//! Words the recogniser keeps getting wrong, collected from the tray and
//! `speek words add`. One word per line in `misheard.txt` next to the config;
//! nothing reads it yet: it is the list to write fine-tuning sentences from.

use crate::config::config_path;
use crate::words::clean_word;
use std::io::Write;
use std::path::PathBuf;

pub fn path() -> PathBuf {
    config_path().with_file_name("misheard.txt")
}

pub fn list() -> Result<Vec<String>, String> {
    match std::fs::read_to_string(path()) {
        Ok(s) => Ok(s.lines().map(str::to_owned).filter(|l| !l.is_empty()).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path().display())),
    }
}

/// Add each word of `text` that speek could type and the list lacks.
/// Returns the words actually added.
pub fn add(text: &str) -> Result<Vec<String>, String> {
    let mut known = list()?;
    let mut added = Vec::new();
    for w in text.split_whitespace().filter_map(clean_word) {
        if !known.contains(&w) {
            known.push(w.clone());
            added.push(w);
        }
    }
    if added.is_empty() {
        return Ok(added);
    }
    let p = path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    for w in &added {
        writeln!(f, "{w}").map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(added)
}
