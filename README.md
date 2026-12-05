# speek

Offline, real-time speech to text for GNOME on Wayland. It listens to the
microphone and types the words it is confident about into whatever window has
focus, as you speak. English only. Engines: [Vosk](https://alphacephei.com/vosk/),
[sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (zipformer, Moonshine) and
[whisper.cpp](https://github.com/ggerganov/whisper.cpp) (Whisper, which also
works on whispered speech).

> **Status:** all milestones are implemented, including typing through
> [`uictl`](#typing-through-uictl), a separate input-injection daemon that is
> not part of this repo. Typing is off by default (`typer = "stub"` prints words on the
> daemon's stdout); set `typer = "uictl"` once uictl is set up (see
> "Typing through uictl"). Still open: see "Known limits".

## Install

```
./install.sh              # fetches vendor/, builds release, installs to /usr/local (sudo)
./install.sh uninstall
```

`./fetch-vendor.sh` downloads the two native libraries the build links
against (Vosk 0.3.45, sherpa-onnx 1.13.6; 47 MB, checksums pinned) into
`vendor/`. `install.sh` runs it; run it yourself before a plain `cargo build`.

This puts `speek` and `speekd` in `/usr/local/bin` and `libvosk.so` in
`/usr/local/lib/speek`, owned by root; the build runs as you and only the
copy uses sudo. Root-owned because uictld accepts the name `speek` only from
a root-owned speekd running no code you could write (see "Typing through
uictl"). Set `PREFIX=...` to install elsewhere.

Needs: Linux x86-64, Rust, the CUDA toolkit (`nvcc`) and an NVIDIA GPU (the
Whisper engine is always built), a PipeWire/ALSA microphone, a model (see
below), and for the tray the GNOME *AppIndicator* extension (`ubuntu-appindicators` on
Ubuntu/Debian). Without it speek still works, just with no tray icon.

## Models

Download an English model of one of the kinds below (e.g. from the Vosk site,
or `ggml-large-v3-turbo.bin` for Whisper) and put it in its own folder. speek
looks for model folders in:

1. `<checkout>/models/` (only when running from a checkout),
2. every path in `model_paths` in the config (default `~/vosk-models`).

A path can be a model folder itself or a folder of models. Four kinds of
model folder are recognised:

| kind | the folder contains | notes |
|---|---|---|
| Vosk | `am/`, `conf/` | streaming |
| sherpa-onnx streaming transducer (e.g. zipformer) | `tokens.txt`, `encoder-*.onnx`, `decoder-*.onnx`, `joiner-*.onnx` | streaming; int8 files preferred |
| Moonshine (via sherpa-onnx) | `encoder_model.{ort,onnx}`, `decoder_model_merged.{ort,onnx}` | decodes whole phrases; needs `silero_vad.onnx` in the model folder or its parent |
| Whisper (via whisper.cpp, CUDA) | `ggml-*.bin` (e.g. `ggml-large-v3.bin` from huggingface.co/ggerganov/whisper.cpp) | best on whispered speech; re-decodes the phrase for live words; needs an NVIDIA GPU |

sherpa-onnx is linked statically from the archive in `vendor/sherpa/`, so
after `fetch-vendor.sh` the build needs no network. whisper.cpp is built with
CUDA; `.cargo/config.toml` builds its kernels only for compute capability 8.6
(RTX 30xx) to keep the build short. For another GPU set your own, e.g.
`CUDAARCHS=89 ./install.sh` (a variable in the environment wins over the
config). `default_model`
is loaded first; if it is missing speek uses the next model it finds and
shows a warning.

## Use

```
speek                    # start the daemon (foreground)
speek start | stop | toggle
speek status             # state, model, layout, last error
speek model              # list models;  speek model NAME  to switch
speek config get KEY | set KEY VALUE
speek autostart on | off | status
speek words add WORD...  # note words speek got wrong;  speek words list
speek quit
```

Default hotkey: **Alt + /** (toggle). Set `trigger.mode = "hold"` to listen
only while the key is held. The tray menu has a **Global hotkey** checkmark
to switch the hotkey off, e.g. when it clashes with Emacs' `Alt+/`.
**Add misheard word…** opens a box: type a word speek got wrong and press
Enter. Words go to `~/.config/speek/misheard.txt`, one per line, as material
for fine-tuning; nothing reads the list yet.

### Tray colours

| colour | meaning |
|---|---|
| gray | idle |
| green | listening |
| cyan | busy: loading a model, or finishing the last words |
| yellow | warning, still running (wrong layout, model fell back, audio hiccup) |
| red | failed (no usable model, microphone cannot open, bad keymap) |
| no icon | the daemon is not running (or it crashed: see the log) |

Warnings and errors are written to `~/.local/state/speek/speek.log` and
shown by `speek status`.

## Config

`~/.config/speek/config.toml` (edit by hand or `speek config set`; restart
the daemon to apply):

```toml
default_model   = "vosk-model-en-us-0.22"
model_paths     = ["~/vosk-models"]
layout          = "us"        # GNOME source id, e.g. "us" or "us+dvorak"
stable_partials = 3           # higher = fewer wrong words, more lag
min_phrase_level = 0.0        # 0 = off, see "Known limits"
live_partials   = true        # Moonshine, Whisper: type words before the phrase ends
typer           = "stub"      # "stub" prints, "uictl" types

[trigger]
enabled = true
key     = "ALT+slash"
mode    = "toggle"            # or "hold"
```

Autostart is not in this file: it is a desktop entry managed only by
`speek autostart`.

## How it types

* It only ever produces `a-z`, the apostrophe and space. Capitals, digits,
  punctuation and anything else are dropped. Nothing is pasted.
* Words are typed as you speak: a word is committed once it has stayed the
  same across `stable_partials` recogniser updates **and** a later word has
  started. The last words of a phrase are typed when the recogniser
  finalises them.
* Say a symbol by name and it is typed in its place: "comma" `,`, "dot" or
  "period" `.`, "dash" or "hyphen" `-`, "apostrophe" `'`. Comma and dot attach
  to the word before ("hello, world"); dash and apostrophe join both words
  ("snake-case", "don't"). Those names can therefore not be typed as words.
* Typing is append-only. If the recogniser changes its mind about a word it
  already typed, that word stays and the correction follows it.
* Keys are sent as raw keycodes, so the **active keyboard layout must match
  `layout`**. If you switch to another layout (e.g. `ua`), speek pauses
  typing, turns yellow, and resumes by itself when you switch back.

### Typing through uictl

With `typer = "uictl"`, speekd connects to uictld's socket
(`$XDG_RUNTIME_DIR/uictld.sock`) as the client `speek` and sends one key tap
per key. uictld (uictl's boundary install, `/etc/uictl`) must allow it:

1. `/etc/uictl/clients`: `speek interactive keys=speek exe=/usr/local/bin/speekd`.
   The `exe=` binding is what stops any other process of yours from typing
   as speek; uictld also refuses it if speekd is traced or has code mapped
   that you could write (uictl WIRE.md §3.5), hence the root-owned install.
2. `/etc/uictl/policy.d/speek`: `+letters +40 +57 +51 +52 +12` (a–z, apostrophe,
   space, comma, dot, minus)
3. `/etc/uictl/policy`: the same keycodes in the allowlist
4. restart uictld (`sudo systemctl restart uictld@$(id -u).service`; it
   reads its config once at startup).

A key that fails is reported and not retried: if the connection broke,
whether it reached the screen is unknown, and typing it twice is worse. The
exception is a rate-limited key, which uictld says was never pressed: speek
sends it again for up to two seconds.

Class `interactive` allows 100 keys/s. `standard` (20/s) also works, but a
long phrase then appears at that speed.

## Known limits

* **Not checked end to end yet:** typing into a real window through uictl,
  the tray colours by eye, autostart after a re-login.
* **Wrong words stay typed** (append-only), e.g. "destin" before "testing".
* **Noise becomes words.** If the microphone input is very loud or clipping,
  Vosk invents short words ("the") from noise. Lower the input volume
  first. Whisper turns room noise into "thank you". `min_phrase_level` drops
  a phrase whose loudest moment stays below it: set it between your room
  noise and your quietest speech (`speekd -v` prints each phrase's
  `level=`). Off by default, since that gap differs per microphone.
* GNOME only: the layout watcher uses `gsettings`, the hotkey uses the
  GlobalShortcuts portal (GNOME 48 reports bind responses with a non-zero
  code that speek works around), the tray needs StatusNotifier support.
* The portal cannot tell Left Alt from Right Alt.
* **Whisper** has no voice detector (Silero drops whispered speech). A pause
  is when the decoded words stop changing: after 0.8 s the phrase's last word
  is typed, and a phrase over 10 s ends there (25 s at most). A word is typed
  ~1.5 s after it is said with `whisper-large-v3-turbo` (~2.4 s with
  `whisper-large-v3`), measured by `eval/whisper/latency.py`. Typing from
  partials costs accuracy: on the whispered test set large-v3 types ~12% of
  words wrong live and turbo ~14%, vs ~9% when faster-whisper decodes the
  same audio once. `stable_partials = 2` types sooner (~1.0 s with turbo) but
  more than doubles the errors. Whisper also turns some room noise (clicks,
  breaths) into words such as "hello"; a pause never types a phrase that has
  no word typed yet, but repeated noise words can still get through.
  With `live_partials = false` the phrase is decoded once at the end, but
  whisper.cpp can loop on phrases over 30 s. See `eval/whisper/`.

## Development

```
./fetch-vendor.sh                   # once, before the first build
cargo test                          # unit + integration tests, no microphone
cargo test -- --ignored             # also loads the real default model
speekd --wav FILE.wav -v            # transcribe a 16 kHz mono WAV
speekd --hotkey-test ALT+slash      # print hotkey press/release events
```

Integration tests start the real `speekd` with `SPEEK_DISABLE=tray,hotkey,layout`
and private config/runtime directories, so they never touch your session.

Layout: `crates/speek-core` (config, models, stabiliser, IPC, state),
`crates/speekd` (daemon: audio, Vosk, tray, hotkey, layout, control socket),
`crates/speek` (CLI). `vendor/libvosk.so` is linked with an rpath so
binaries run without `LD_LIBRARY_PATH`.

`eval/whisper/` scores engines on whispered recordings: `sentences.txt` is
the script to read, `score.py` reports word error rate, `latency.py` how long
after a word is said it gets typed, `setup.sh` makes the faster-whisper venv
for comparison runs. The recordings themselves are not in the repo.

## License

MIT, see `LICENSE`. Linked libraries keep their own licenses: Vosk and
sherpa-onnx (downloaded by `fetch-vendor.sh`) are Apache-2.0, whisper.cpp is MIT.
