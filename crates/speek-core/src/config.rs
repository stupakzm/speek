use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub default_model: String,
    pub model_paths: Vec<String>,
    pub layout: String,
    pub stable_partials: u32,
    /// A phrase that never gets louder than this (RMS of its loudest 100 ms,
    /// 0..1 of full scale) is noise the engine made words of ("thank you"),
    /// and none of it is typed. 0 disables the check. It once applied to
    /// lone words only, under the old name.
    #[serde(alias = "min_lone_word_level")]
    pub min_phrase_level: f32,
    /// Engines that only decode whole phrases (Moonshine) re-decode the phrase
    /// so far while you speak, so words appear before you pause. Off = the
    /// whole phrase is typed once, after the pause.
    pub live_partials: bool,
    /// Where recognised text goes: `stub` prints to the daemon's stdout,
    /// `uictl` types it into the focused window via the uictl daemon.
    pub typer: String,
    pub trigger: Trigger,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Trigger {
    pub enabled: bool,
    pub key: String,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Toggle,
    Hold,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            default_model: "vosk-model-en-us-0.22".into(),
            model_paths: vec!["~/vosk-models".into()],
            layout: "us".into(),
            stable_partials: 3,
            min_phrase_level: 0.0,
            live_partials: true,
            typer: "stub".into(),
            trigger: Trigger::default(),
        }
    }
}

impl Default for Trigger {
    fn default() -> Self {
        Trigger { enabled: true, key: "ALT+slash".into(), mode: Mode::Toggle }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("speek").join("config.toml")
}

/// Expand a leading `~` / `~/` to $HOME.
pub fn expand_tilde(s: &str) -> PathBuf {
    if s == "~" || s.starts_with("~/") {
        if let Some(h) = std::env::var_os("HOME") {
            return PathBuf::from(h).join(s.trim_start_matches('~').trim_start_matches('/'));
        }
    }
    PathBuf::from(s)
}

impl Config {
    /// Missing file means defaults; a malformed file is an error (never
    /// silently ignored).
    pub fn load_from(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn load() -> Result<Config, String> {
        Self::load_from(&config_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&config_path())
    }

    /// Dotted-key access for `speek config get|set`.
    pub fn get(&self, key: &str) -> Result<String, String> {
        let v = toml::Value::try_from(self).map_err(|e| e.to_string())?;
        let mut cur = &v;
        for part in key.split('.') {
            cur = cur.get(part).ok_or_else(|| format!("unknown key: {key}"))?;
        }
        Ok(match cur {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let mut v = toml::Value::try_from(&*self).map_err(|e| e.to_string())?;
        let parts: Vec<&str> = key.split('.').collect();
        let (last, parents) = parts.split_last().ok_or("empty key")?;
        let mut cur = &mut v;
        for p in parents {
            cur = cur.get_mut(*p).ok_or_else(|| format!("unknown key: {key}"))?;
        }
        let slot = cur
            .as_table_mut()
            .and_then(|t| t.get_mut(*last))
            .ok_or_else(|| format!("unknown key: {key}"))?;
        // Parse according to the existing value's type.
        *slot = match slot {
            toml::Value::Boolean(_) => toml::Value::Boolean(
                value.parse().map_err(|_| format!("{key}: expected true or false"))?,
            ),
            toml::Value::Integer(_) => toml::Value::Integer(
                value.parse().map_err(|_| format!("{key}: expected an integer"))?,
            ),
            toml::Value::Float(_) => toml::Value::Float(
                value.parse().map_err(|_| format!("{key}: expected a number"))?,
            ),
            toml::Value::Array(_) => toml::Value::Array(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| toml::Value::String(s.to_string()))
                    .collect(),
            ),
            _ => toml::Value::String(value.to_string()),
        };
        let new: Config = v.try_into().map_err(|e| format!("{key}: {e}"))?;
        if new.stable_partials == 0 {
            return Err("stable_partials must be at least 1".into());
        }
        if !(0.0..=1.0).contains(&new.min_phrase_level) {
            return Err("min_phrase_level must be between 0 and 1".into());
        }
        if !matches!(new.typer.as_str(), "stub" | "uictl") {
            return Err("typer must be \"stub\" or \"uictl\"".into());
        }
        *self = new;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip() {
        let c = Config::default();
        let t = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&t).unwrap(), c);
    }

    #[test]
    fn partial_file_fills_defaults() {
        let c: Config = toml::from_str("[trigger]\nmode = \"hold\"\n").unwrap();
        assert_eq!(c.trigger.mode, Mode::Hold);
        assert_eq!(c.trigger.key, "ALT+slash");
        assert_eq!(c.stable_partials, 3);
    }

    #[test]
    fn old_lone_word_name_still_sets_the_phrase_level() {
        let c: Config = toml::from_str("min_lone_word_level = 0.055\n").unwrap();
        assert_eq!(c.min_phrase_level, 0.055);
    }

    #[test]
    fn get_set() {
        let mut c = Config::default();
        c.set("trigger.enabled", "false").unwrap();
        assert_eq!(c.get("trigger.enabled").unwrap(), "false");
        c.set("trigger.mode", "hold").unwrap();
        assert_eq!(c.trigger.mode, Mode::Hold);
        c.set("model_paths", "~/a, /b").unwrap();
        assert_eq!(c.model_paths, vec!["~/a", "/b"]);
        assert!(c.set("trigger.mode", "sideways").is_err());
        assert!(c.set("nope", "1").is_err());
        assert!(c.set("stable_partials", "0").is_err());
        assert!(c.set("stable_partials", "x").is_err());
        assert_eq!(c.typer, "stub");
        c.set("live_partials", "false").unwrap();
        assert!(!c.live_partials);
        c.set("typer", "uictl").unwrap();
        assert!(c.set("typer", "xdotool").is_err());
    }
}
