use std::fmt;

/// Tray/status colours, worst problem first when several apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indicator {
    Gray,
    Green,
    Cyan,
    Yellow,
    Red,
}

impl fmt::Display for Indicator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Indicator::Gray => "idle",
            Indicator::Green => "recording",
            Indicator::Cyan => "processing",
            Indicator::Yellow => "warning",
            Indicator::Red => "failed",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub level: Level,
    pub msg: String,
}

/// Everything the tray and `speek status` need to know.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub listening: bool,
    /// Loading a model or finishing an utterance.
    pub busy: bool,
    pub model: Option<String>,
    pub device: Option<String>,
    /// Cleared by a successful model load.
    pub model_problem: Option<Problem>,
    /// Keymap failed to build, or the active layout is not the configured one.
    pub layout_problem: Option<Problem>,
    /// Active keyboard layout as reported by the desktop, if known.
    pub layout: Option<String>,
    /// Cleared when listening starts or stops cleanly.
    pub runtime_problem: Option<Problem>,
    /// Most recent error or warning text, kept for display.
    pub last_error: Option<String>,
}

impl Status {
    pub fn indicator(&self) -> Indicator {
        let levels = [&self.model_problem, &self.layout_problem, &self.runtime_problem];
        if levels.iter().any(|p| matches!(p, Some(Problem { level: Level::Fail, .. }))) {
            Indicator::Red
        } else if levels.iter().any(|p| p.is_some()) {
            Indicator::Yellow
        } else if self.busy {
            Indicator::Cyan
        } else if self.listening {
            Indicator::Green
        } else {
            Indicator::Gray
        }
    }

    pub fn render(&self) -> String {
        let mut s = format!("state: {}\n", self.indicator());
        s += &format!("listening: {}\n", if self.listening { "yes" } else { "no" });
        s += &format!("model: {}\n", self.model.as_deref().unwrap_or("none"));
        if let Some(l) = &self.layout {
            let paused = if self.layout_problem.is_some() { " (typing paused)" } else { "" };
            s += &format!("layout: {l}{paused}\n");
        }
        if let Some(d) = &self.device {
            s += &format!("device: {d}\n");
        }
        s += &format!("last_error: {}\n", self.last_error.as_deref().unwrap_or("none"));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(level: Level) -> Option<Problem> {
        Some(Problem { level, msg: "x".into() })
    }

    #[test]
    fn priority() {
        let mut s = Status::default();
        assert_eq!(s.indicator(), Indicator::Gray);
        s.listening = true;
        assert_eq!(s.indicator(), Indicator::Green);
        s.busy = true;
        assert_eq!(s.indicator(), Indicator::Cyan);
        s.runtime_problem = p(Level::Warn);
        assert_eq!(s.indicator(), Indicator::Yellow);
        s.model_problem = None;
        s.runtime_problem = None;
        s.layout_problem = p(Level::Warn);
        assert_eq!(s.indicator(), Indicator::Yellow);
        s.model_problem = p(Level::Fail);
        assert_eq!(s.indicator(), Indicator::Red);
    }
}
