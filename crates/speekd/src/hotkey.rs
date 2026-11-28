//! Global shortcut through the xdg-desktop-portal `GlobalShortcuts`
//! interface (GNOME on Wayland has no other way for an ordinary app).
//! The portal reports both key press (`Activated`) and key release
//! (`Deactivated`), which is what hold mode needs.

use crate::engine::Request;
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, GlobalShortcuts, ListShortcutsOptions, NewShortcut,
};
use ashpd::desktop::CreateSessionOptions;
use futures_util::StreamExt;
use speek_core::config::Mode;
use speek_core::ipc::Command;
use speek_core::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Duration;

pub const APP_ID: &str = "dev.speek.Speek";
const SHORTCUT_ID: &str = "toggle-listening";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Pressed,
    Released,
}

/// A trigger as people write it: `ALT+slash` -> `Alt+/`.
pub fn label(trigger: &str) -> String {
    trigger
        .split('+')
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "alt" => "Alt".into(),
            "ctrl" | "control" => "Ctrl".into(),
            "shift" => "Shift".into(),
            "logo" | "super" => "Super".into(),
            "slash" => "/".into(),
            "space" => "Space".into(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            _ => part.to_owned(),
        })
        .collect::<Vec<String>>()
        .join("+")
}

/// GNOME resolves the portal app id through a desktop file, so one must
/// exist or registration fails with "App info not found". Written to the
/// user's applications dir, hidden from the app grid, and kept in sync with
/// the binary's current location.
pub fn ensure_desktop_file() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exec = exe.with_file_name("speek");
    let dir = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
        .ok_or("cannot find the user data directory")?
        .join("applications");
    let path = dir.join(format!("{APP_ID}.desktop"));
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=speek\nComment=Offline speech to text\n\
         Exec={}\nIcon=audio-input-microphone\nNoDisplay=true\nTerminal=false\n",
        exec.display()
    );
    if std::fs::read_to_string(&path).is_ok_and(|c| c == content) {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
    log::info(&format!("wrote {}", path.display()));
    Ok(())
}

/// GNOME repeats `Activated` every ~30 ms while the key is held (key
/// auto-repeat), and delivers press and release on two separate streams, so
/// a repeat queued before the release can be read after it. Only the first
/// press of a hold counts, and a press stamped earlier than the last release
/// is a stale repeat.
#[derive(Default)]
pub struct Debounce {
    down: bool,
    last_release: Option<Duration>,
}

impl Debounce {
    pub fn filter(&mut self, ev: Event, ts: Duration) -> Option<Event> {
        match (ev, self.down) {
            (Event::Pressed, false) if self.last_release.is_none_or(|r| ts > r) => {
                self.down = true;
                Some(ev)
            }
            (Event::Released, true) => {
                self.down = false;
                self.last_release = Some(ts);
                Some(ev)
            }
            _ => None,
        }
    }
}

/// Bind the shortcut and call `on_event` for every press and release until
/// the portal session ends. Returns an error string if the portal refuses.
pub async fn listen(trigger: &str, mut on_event: impl FnMut(Event, Duration)) -> Result<(), String> {
    let e = |what: &str, err: ashpd::Error| format!("{what}: {err}");
    ensure_desktop_file()?;
    ashpd::register_host_app(APP_ID.parse().map_err(|_| "bad app id".to_string())?)
        .await
        .map_err(|err| e("registering with the portal", err))?;
    let proxy = GlobalShortcuts::new().await.map_err(|err| e("global shortcuts portal", err))?;
    let session = proxy
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(|err| e("creating the shortcut session", err))?;
    let mut activated = proxy.receive_activated().await.map_err(|err| e("activated signal", err))?;
    let mut deactivated =
        proxy.receive_deactivated().await.map_err(|err| e("deactivated signal", err))?;

    let new = NewShortcut::new(SHORTCUT_ID, "Start or stop speech to text").preferred_trigger(trigger);
    // GNOME 48's backend answers BindShortcuts with response code 2 even when
    // the shortcut was bound (the payload is correct), which ashpd reports as
    // an error. Do not trust that code: ask the portal what is bound instead.
    match proxy.bind_shortcuts(&session, &[new], None, BindShortcutsOptions::default()).await {
        Ok(req) => {
            if let Err(err) = req.response() {
                log::info(&format!("bind response: {err} (checking with ListShortcuts)"));
            }
        }
        Err(err) => return Err(e("binding the shortcut", err)),
    }
    let listed = proxy
        .list_shortcuts(&session, ListShortcutsOptions::default())
        .await
        .map_err(|err| e("listing shortcuts", err))?
        .response()
        .map_err(|err| e("listing shortcuts", err))?;
    let ours: Vec<_> = listed.shortcuts().iter().filter(|s| s.id() == SHORTCUT_ID).collect();
    for s in &ours {
        log::info(&format!("hotkey bound: {} = {}", s.id(), s.trigger_description()));
    }
    if ours.is_empty() {
        return Err("the portal did not bind the shortcut (dialog dismissed?)".into());
    }

    // Events from the two streams can arrive out of order. Hold them back
    // for a moment, then process in the order the portal stamped them.
    const SETTLE: Duration = Duration::from_millis(20);
    let mut debounce = Debounce::default();
    let mut pending: Vec<(Duration, Event)> = Vec::new();
    loop {
        let next = async {
            tokio::select! {
                Some(a) = activated.next() => Some((a.shortcut_id() == SHORTCUT_ID).then(|| (a.timestamp(), Event::Pressed))),
                Some(d) = deactivated.next() => Some((d.shortcut_id() == SHORTCUT_ID).then(|| (d.timestamp(), Event::Released))),
                else => None,
            }
        };
        let got = if pending.is_empty() {
            Some(next.await)
        } else {
            tokio::time::timeout(SETTLE, next).await.ok()
        };
        match got {
            Some(None) => return Err("shortcut session ended".into()),
            Some(Some(Some(ev))) => pending.push(ev),
            Some(Some(None)) => {} // another shortcut's event
            None => {
                // Quiet for SETTLE: flush in timestamp order.
                pending.sort_by_key(|(ts, ev)| (*ts, *ev == Event::Pressed));
                for (ts, ev) in pending.drain(..) {
                    if let Some(ev) = debounce.filter(ev, ts) {
                        on_event(ev, ts);
                    }
                }
            }
        }
    }
}

/// Spike: print events with timestamps so key release delivery can be seen.
pub fn test(trigger: &str) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    eprintln!("binding '{trigger}' ... (approve the dialog if GNOME shows one, then press the keys)");
    rt.block_on(listen(trigger, |ev, ts| {
        println!("{:>8.3}s  portal_ts={:>12}ms  {ev:?}", start.elapsed().as_secs_f64(), ts.as_millis());
    }))
}

/// Run the listener for the life of the daemon. `enabled` is the tray
/// checkmark; presses are ignored while it is off.
pub fn spawn(trigger: String, mode: Mode, enabled: Arc<AtomicBool>, engine: Sender<Request>) {
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return log::warn(&format!("hotkey disabled: {e}")),
        };
        let send = move |cmd: Command| {
            let (reply, _) = channel();
            let _ = engine.send(Request { cmd, reply });
        };
        // Hold mode: remember that this press started listening, so the
        // release stops it even if the checkmark was cleared meanwhile.
        let mut holding = false;
        let result = rt.block_on(listen(&trigger, |ev, _| match (mode, ev) {
            (Mode::Toggle, Event::Pressed) if enabled.load(Ordering::SeqCst) => send(Command::Toggle),
            (Mode::Hold, Event::Pressed) if enabled.load(Ordering::SeqCst) => {
                holding = true;
                send(Command::Start)
            }
            (Mode::Hold, Event::Released) if holding => {
                holding = false;
                send(Command::Stop)
            }
            _ => {}
        }));
        if let Err(e) = result {
            log::warn(&format!("global hotkey unavailable: {e}"));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn run(events: &[(Event, u64)]) -> Vec<Event> {
        let mut d = Debounce::default();
        events.iter().filter_map(|(e, t)| d.filter(*e, ms(*t))).collect()
    }

    #[test]
    fn labels_read_like_shortcuts() {
        assert_eq!(label("ALT+slash"), "Alt+/");
        assert_eq!(label("CTRL+SHIFT+s"), "Ctrl+Shift+S");
        assert_eq!(label("LOGO+F9"), "Super+F9");
    }

    #[test]
    fn repeats_while_held_collapse_to_one_press() {
        use Event::*;
        let got = run(&[(Pressed, 0), (Pressed, 30), (Pressed, 60), (Released, 90), (Pressed, 500), (Released, 520)]);
        assert_eq!(got, [Pressed, Released, Pressed, Released]);
    }

    #[test]
    fn stale_repeat_after_release_is_ignored() {
        use Event::*;
        // The bug: a repeat stamped 60 ms is read after the 90 ms release.
        let got = run(&[(Pressed, 0), (Released, 90), (Pressed, 60)]);
        assert_eq!(got, [Pressed, Released]);
    }

    #[test]
    fn next_real_press_after_release_still_works() {
        use Event::*;
        let got = run(&[(Pressed, 0), (Released, 90), (Pressed, 60), (Pressed, 400), (Released, 450)]);
        assert_eq!(got, [Pressed, Released, Pressed, Released]);
    }

    #[test]
    fn sorting_fixes_swapped_press_and_release() {
        // Same timestamps, delivered release-first: the sort key puts the
        // release before a press at an equal stamp, and by stamp otherwise.
        let mut ev = vec![(ms(90), Event::Released), (ms(60), Event::Pressed), (ms(0), Event::Pressed)];
        ev.sort_by_key(|(ts, e)| (*ts, *e == Event::Pressed));
        let mut d = Debounce::default();
        let got: Vec<_> = ev.into_iter().filter_map(|(t, e)| d.filter(e, t)).collect();
        assert_eq!(got, [Event::Pressed, Event::Released]);
    }
}
