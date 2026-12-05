# speek — plan (v1; current state in the milestone table and README)

Real-time English speech-to-text for GNOME/Wayland. Offline (Vosk), Rust.
Types recognised words into the focused window through `uictld`.

## Scope
- English only. Output alphabet: `a-z`, `'` (apostrophe), space. Every other
  character is dropped silently. No capitals, no punctuation, no digits,
  no spoken symbols, no clipboard paste, no Backspace.
- Output goes through `uictld` (keycode injection). The key set is
  restricted twice: by speek's own whitelist, and by uictl's per-client
  profile (uictl M11, default `none`).

## Workspace
```
speek/
  Cargo.toml            workspace
  crates/
    speek-core/         config, model discovery, recogniser, word
                        stabiliser, keymap, typer trait, IPC protocol
    speekd/             daemon: audio, recogniser, tray, socket, shortcut
    speek/              CLI client
```
One daemon process, tray as a thread inside it.

## Components
1. **Audio** — `cpal`, system default input, 16 kHz mono i16 (resample if
   the device cannot), own thread, channel to the recogniser.
2. **Recogniser** — `vosk` crate. One model loaded at a time. Partial
   results feed the stabiliser; final results flush it.
3. **Word stabiliser** (type-as-you-speak)
   - A word is committed when it is identical in `stable_partials`
     (default 3) consecutive partials AND at least one later word exists.
   - The last word of an utterance is committed from the final result.
   - Append-only: if Vosk later changes an already-typed word, nothing is
     corrected.
   - Committed word -> filter to `[a-z']` -> type word + space. Words that
     filter to empty are skipped.
4. **Keymap** — resolve char -> evdev keycode with `xkbcommon` for the
   configured layout (`us`). Active layout read from GNOME
   (`org.gnome.desktop.input-sources` `mru-sources[0]`) and watched. If the
   active layout is not English: typing pauses, state = yellow, logged;
   resumes automatically when it switches back.
5. **Typer** — trait `Typer { fn type_key(code) }`.
   - `StubTyper` (prints) while developing.
   - `UictlTyper` last: Option A, `uictl key-tap` per key. Done only after
     uictl M11 exists. Needs a `speek` entry in `~/.config/uictl/clients`
     with `keys=` profile allowing `a-z`, `'`, space.
6. **Control socket** — `$XDG_RUNTIME_DIR/speek.sock`, used by CLI and tray.
7. **Trigger**
   - Tray menu item Start/Stop (always available).
   - `speek toggle` from terminal.
   - Global key through the `GlobalShortcuts` portal (`ashpd`), default
     `Alt + /`. Mode `toggle` or `hold` in config. The tray has a checkmark
   item "Global hotkey" that enables/disables it (saved to config as
   `trigger.enabled`, default true) so it can be switched off when it
   clashes with another app, e.g. Emacs `Alt+/`. Hold: key down ->
     start; key up -> finish the Vosk utterance (cyan), then idle.
   - Fallback if the portal does not deliver key release: GNOME custom
     shortcut running `speek toggle` (toggle only).
8. **Tray** — StatusNotifierItem (`ksni`); GNOME needs the
   `ubuntu-appindicators` extension (installed). Menu: Start/Stop,
   [x] Global hotkey, Model > (radio list of discovered models), Quit.
9. **Logging** — `~/.local/state/speek/speek.log`; every yellow and red
   transition is logged with the reason. A panic hook logs and the process
   exits, so the tray icon disappears.

## State / indicator
| colour | state |
|---|---|
| gray | idle |
| green | recording |
| cyan-blue | processing (model loading, finishing an utterance) |
| yellow | recoverable problem, still running (layout not English, default model missing and fell back, mic hiccup) |
| red | failed: no model found, cannot open mic, cannot reach uictld |
| (none) | process crashed: icon disappears, error in log |

## Models
- Config `model_paths = [...]`: each path is either a model directory
  (contains `am/` and `conf/`) or a folder holding model directories.
- Default list: `<project root>/models`, `~/vosk-models`.
- `default_model = "vosk-model-en-us-0.22"` (folder name). Loaded first.
- Default not found -> use the next discovered model, yellow, log
  "default X not found, using Y". No models at all -> red, log.
- Tray submenu and `speek model <name>` switch models (cyan while loading).

## Config — `~/.config/speek/config.toml`
```toml
default_model   = "vosk-model-en-us-0.22"
model_paths     = ["~/vosk-models"]
layout          = "us"
stable_partials = 3

[trigger]
enabled = true
key     = "ALT+slash"
mode    = "toggle"       # or "hold"
```
Editable by hand or `speek config get|set KEY [VALUE]`.

Autostart is NOT in the config (its state is a separate file). It is off
by default and managed only from the CLI: `speek autostart on|off|status`
creates/removes `~/.config/autostart/speek.desktop`.

## CLI
`speek` (no args: start the daemon in the foreground), `toggle`, `start`,
`stop`, `status` (state + last error), `model [NAME]` (list or switch),
`config get|set`, `autostart on|off|status`, `quit`, `-h` / `--help`.

## Milestones
| | | status |
|---|---|---|
| M1 | workspace, config, model discovery, CLI help | done |
| M2 | cpal -> Vosk -> stabiliser -> stub typer | done |
| M3 | control socket, CLI commands, state, logging | done |
| M4 | tray, indicator colours, model submenu | done |
| M5 | layout watcher + xkbcommon keymap | done |
| M6 | portal global shortcut (toggle + hold) | done; verified by hand on GNOME 48 |
| M7 | autostart, install script, README, tests | done |
| M8 | `UictlSink` (after uictl M11) | done (code + config); uictl M11 merged; end-to-end typing not yet checked |
| M9 | extra engines: sherpa-onnx streaming transducer, Moonshine + Silero VAD | done (added after v1 of this plan) |

Open: the noise filter (`min_phrase_level`, once lone-word only as
`min_lone_word_level`) is off by default; each microphone needs its own value.

## Libvosk
`vendor/libvosk.so` (Vosk 0.3.45 release, downloaded by
`fetch-vendor.sh`; not in git). Linked via the `vosk` crate with a
`build.rs` / `.cargo/config.toml` pointing at `vendor/` and an rpath so
the binaries run from `target/` without `LD_LIBRARY_PATH`. For
installing elsewhere, the lib is shipped next to the binary.

## Open items
- Portal shortcuts have no left/right modifier distinction, which no
  longer matters now that the default is plain `Alt + /`.
- Verify in M6 that GNOME 48's `GlobalShortcuts` delivers key release
  (needed for hold mode).
