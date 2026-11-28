use crate::engine::{Request, SharedStatus};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{Category, Icon, MenuItem, Status as SniStatus, ToolTip};
use speek_core::config::Config;
use speek_core::ipc::Command;
use speek_core::log;
use speek_core::models::{discover, search_paths};
use speek_core::state::Indicator;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the menu and icon are built from; the tray only redraws on change.
#[derive(Clone, PartialEq)]
struct Snapshot {
    indicator: Indicator,
    listening: bool,
    model: Option<String>,
    models: Vec<String>,
    problem: Option<String>,
    hotkey: bool,
}

struct SpeekTray {
    snap: Snapshot,
    /// The configured trigger, e.g. "Alt+/".
    hotkey_label: String,
    engine: Sender<Request>,
    hotkey_enabled: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
}

impl SpeekTray {
    fn send(&self, cmd: Command) {
        // Fire and forget: the icon and menu follow the shared status.
        let (reply, _) = channel();
        let _ = self.engine.send(Request { cmd, reply });
    }
}

fn colour(i: Indicator) -> [u8; 3] {
    match i {
        Indicator::Gray => [0x8a, 0x8a, 0x8a],
        Indicator::Green => [0x2e, 0xcc, 0x71],
        Indicator::Cyan => [0x00, 0xb8, 0xd4],
        Indicator::Yellow => [0xf1, 0xc4, 0x0f],
        Indicator::Red => [0xe7, 0x4c, 0x3c],
    }
}

/// An anti-aliased filled circle with a slightly darker rim, ARGB32.
fn circle(size: i32, rgb: [u8; 3]) -> Icon {
    let c = (size as f32 - 1.0) / 2.0;
    let r = size as f32 / 2.0 - 1.0;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let alpha = (r + 0.5 - d).clamp(0.0, 1.0);
            let k = if d > r - 1.5 { 0.75 } else { 1.0 }; // rim
            let ch = |v: u8| (v as f32 * k) as u8;
            data.extend_from_slice(&[(alpha * 255.0) as u8, ch(rgb[0]), ch(rgb[1]), ch(rgb[2])]);
        }
    }
    Icon { width: size, height: size, data }
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        s.chars().take(max - 1).collect::<String>() + "…"
    }
}

impl ksni::Tray for SpeekTray {
    fn id(&self) -> String {
        "speek".into()
    }
    fn title(&self) -> String {
        "speek".into()
    }
    fn category(&self) -> Category {
        Category::ApplicationStatus
    }
    fn status(&self) -> SniStatus {
        SniStatus::Active
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        let rgb = colour(self.snap.indicator);
        vec![circle(22, rgb), circle(44, rgb)]
    }
    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: format!("speek: {}", self.snap.indicator),
            description: self.snap.problem.clone().unwrap_or_default(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let s = &self.snap;
        let mut items: Vec<MenuItem<Self>> = vec![StandardItem {
            label: format!("speek: {}", s.indicator),
            enabled: false,
            ..Default::default()
        }
        .into()];
        if let Some(p) = &s.problem {
            items.push(
                StandardItem { label: short(p, 60), enabled: false, ..Default::default() }.into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: if s.listening { "Stop listening" } else { "Start listening" }.into(),
                activate: Box::new(|t: &mut Self| t.send(Command::Toggle)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                // Menu items have no tooltips under GNOME, so the key goes in the label.
                label: format!("Global hotkey ({})", self.hotkey_label),
                checked: s.hotkey,
                activate: Box::new(|t: &mut Self| {
                    let on = !t.hotkey_enabled.load(Ordering::SeqCst);
                    let saved = Config::load().and_then(|mut c| {
                        c.set("trigger.enabled", if on { "true" } else { "false" })?;
                        c.save()
                    });
                    match saved {
                        Ok(()) => {
                            t.hotkey_enabled.store(on, Ordering::SeqCst);
                            t.snap.hotkey = on;
                            log::info(&format!("global hotkey {}", if on { "enabled" } else { "disabled" }));
                        }
                        Err(e) => log::warn(&format!("cannot save hotkey setting: {e}")),
                    }
                }),
                ..Default::default()
            }
            .into(),
        );
        let selected = s.models.iter().position(|m| Some(m) == s.model.as_ref()).unwrap_or(0);
        items.push(
            SubMenu {
                label: "Model".into(),
                enabled: !s.models.is_empty(),
                submenu: vec![RadioGroup {
                    selected,
                    select: Box::new(|t: &mut Self, i| {
                        if let Some(m) = t.snap.models.get(i).cloned() {
                            t.send(Command::SwitchModel(m));
                        }
                    }),
                    options: s
                        .models
                        .iter()
                        .map(|m| RadioItem { label: m.clone(), ..Default::default() })
                        .collect(),
                }
                .into()],
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Add misheard word…".into(),
                activate: Box::new(|_: &mut Self| {
                    std::thread::spawn(ask_misheard_word);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit speek".into(),
                activate: Box::new(|t: &mut Self| t.quit.store(true, Ordering::SeqCst)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// A tray menu cannot hold a text field, so a zenity box asks for the word.
/// Runs on its own thread: the box stays open until the user answers.
fn ask_misheard_word() {
    let out = std::process::Command::new("zenity")
        .args(["--entry", "--title=speek", "--text=Word speek got wrong (Enter to add):"])
        .output();
    match out {
        // Exit 1 is Cancel or closing the box.
        Ok(o) if !o.status.success() => {}
        Ok(o) => match speek_core::misheard::add(&String::from_utf8_lossy(&o.stdout)) {
            Ok(added) if added.is_empty() => {}
            Ok(added) => log::info(&format!("misheard words added: {}", added.join(" "))),
            Err(e) => log::warn(&format!("cannot save misheard word: {e}")),
        },
        Err(e) => log::warn(&format!("cannot run zenity for the misheard word box: {e}")),
    }
}

fn snapshot(status: &SharedStatus, models: &[String], hotkey: bool) -> Snapshot {
    let st = status.lock().unwrap_or_else(|e| e.into_inner());
    let problem = st
        .model_problem
        .iter()
        .chain(st.layout_problem.iter())
        .chain(st.runtime_problem.iter())
        .map(|p| p.msg.clone())
        .next();
    Snapshot {
        indicator: st.indicator(),
        listening: st.listening,
        model: st.model.clone(),
        models: models.to_vec(),
        problem,
        hotkey,
    }
}

/// Start the tray on a background thread. A missing StatusNotifier host
/// (no AppIndicator extension) is logged and the daemon runs without it.
pub fn spawn(
    status: SharedStatus,
    cfg: Config,
    project_models: Option<PathBuf>,
    engine: Sender<Request>,
    hotkey_enabled: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
) {
    let hotkey_label = crate::hotkey::label(&cfg.trigger.key);
    let find = move || -> Vec<String> {
        discover(&search_paths(&cfg, project_models.clone())).into_iter().map(|m| m.name).collect()
    };
    let mut models = find();
    let snap = snapshot(&status, &models, hotkey_enabled.load(Ordering::SeqCst));
    let tray = SpeekTray { snap: snap.clone(), hotkey_label, engine, hotkey_enabled: hotkey_enabled.clone(), quit };
    let handle: Handle<SpeekTray> = match tray.spawn() {
        Ok(h) => h,
        Err(e) => {
            log::warn(&format!("tray unavailable ({e}); is the AppIndicator extension enabled?"));
            return;
        }
    };
    log::info("tray started");
    std::thread::spawn(move || {
        let (mut last, mut last_scan) = (snap, Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if last_scan.elapsed() > Duration::from_secs(3) {
                models = find();
                last_scan = Instant::now();
            }
            let now = snapshot(&status, &models, hotkey_enabled.load(Ordering::SeqCst));
            if now != last {
                let n = now.clone();
                if handle.update(move |t| t.snap = n).is_none() {
                    return; // tray service has shut down
                }
                last = now;
            }
        }
    });
}
