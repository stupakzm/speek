//! Start at login: a desktop entry in `$XDG_CONFIG_HOME/autostart`. Its
//! state lives in that file, not in `config.toml`, so it is managed only
//! through `speek autostart`.

use std::path::{Path, PathBuf};

const FILE_NAME: &str = "speek.desktop";

pub fn autostart_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("autostart")
}

fn entry(exec: &Path) -> String {
    // The delay gives the shell's tray host time to come up first.
    format!(
        "[Desktop Entry]\nType=Application\nName=speek\n\
         Comment=Offline speech to text\nExec={}\nIcon=audio-input-microphone\n\
         Terminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n\
         X-GNOME-Autostart-Delay=3\n",
        exec.display()
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Off,
    On { exec: PathBuf },
}

pub fn status(dir: &Path) -> Result<State, String> {
    let path = dir.join(FILE_NAME);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let exec = text
                .lines()
                .find_map(|l| l.strip_prefix("Exec="))
                .map(PathBuf::from)
                .ok_or_else(|| format!("{}: no Exec line", path.display()))?;
            Ok(State::On { exec })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::Off),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `exec` must be absolute: a login session has no useful `PATH`.
pub fn enable(dir: &Path, exec: &Path) -> Result<PathBuf, String> {
    if !exec.is_absolute() {
        return Err(format!("{} is not an absolute path", exec.display()));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(FILE_NAME);
    std::fs::write(&path, entry(exec)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Returns whether there was anything to remove.
pub fn disable(dir: &Path) -> Result<bool, String> {
    let path = dir.join(FILE_NAME);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("speek-autostart-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn round_trip() {
        let dir = tmp("rt");
        assert_eq!(status(&dir).unwrap(), State::Off);
        assert!(!disable(&dir).unwrap());
        let exe = Path::new("/home/u/.local/bin/speek");
        enable(&dir, exe).unwrap();
        assert_eq!(status(&dir).unwrap(), State::On { exec: exe.into() });
        enable(&dir, exe).unwrap(); // idempotent
        assert!(disable(&dir).unwrap());
        assert_eq!(status(&dir).unwrap(), State::Off);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_exec_is_refused() {
        let dir = tmp("rel");
        assert!(enable(&dir, Path::new("speek")).is_err());
        assert!(!dir.exists());
    }
}
