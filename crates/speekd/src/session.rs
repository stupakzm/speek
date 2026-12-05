use speek_core::stabiliser::Stabiliser;
use speek_core::typer::Typer;
use speek_core::words::{clean_word, normalise, spoken_symbol};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use crate::recogniser::{Recogniser, SpeechModel, Step};

pub struct Session {
    rec: Box<dyn Recogniser>,
    stab: Stabiliser,
    typer: Box<dyn Typer>,
    verbose: bool,
    /// False while typing is paused (wrong keyboard layout).
    allowed: Arc<AtomicBool>,
    min_lone_level: f32,
    /// Loudest 100 ms chunk (RMS, 0..1) since the utterance began.
    peak_level: f32,
    /// With `verbose`, each typed word is logged with the time since this,
    /// which eval/whisper/latency.py turns into typing lag.
    started: std::time::Instant,
    /// The next word needs a space before it. Spaces go before words, not
    /// after, so a spoken symbol can attach to the word before it.
    space_next: bool,
}

impl Session {
    pub fn new(
        model: &dyn SpeechModel,
        stable_partials: u32,
        min_lone_level: f32,
        live_partials: bool,
        typer: Box<dyn Typer>,
        allowed: Arc<AtomicBool>,
        verbose: bool,
    ) -> Result<Session, String> {
        let rec = model.recogniser(speek_core::audio::TARGET_RATE as f32, live_partials)?;
                Ok(Session { rec, stab: Stabiliser::new(stable_partials), typer, verbose, allowed, min_lone_level, peak_level: 0.0, started: std::time::Instant::now(), space_next: false })
    }

    fn emit(&mut self, words: Vec<String>) -> Result<(), String> {
        if !self.allowed.load(Ordering::SeqCst) {
            if self.verbose && !words.is_empty() {
                eprintln!("[paused]  dropped {words:?}");
            }
            return Ok(());
        }
        for w in words.iter().filter_map(|w| clean_word(w)) {
            if self.verbose {
                eprintln!("[typed]   {:.2}s {w}", self.started.elapsed().as_secs_f64());
            }
            let text = match spoken_symbol(&w) {
                // "hello, world" and "well. so", but "snake-case" and "don't".
                Some(c) => {
                    self.space_next = matches!(c, ',' | '.');
                    c.to_string()
                }
                None if std::mem::replace(&mut self.space_next, true) => format!(" {w}"),
                None => w,
            };
            self.typer.type_text(&text)?;
        }
        Ok(())
    }

    /// End of an utterance: drop it if it is a lone word that never got
    /// louder than `min_lone_level` (what Vosk invents on a quiet mic),
    /// otherwise flush the untyped rest. A word inside a sentence is
    /// already typed by then and is never affected.
    fn end_utterance(&mut self, text: &str) -> Result<(), String> {
        let text = &normalise(text);
        let level = std::mem::take(&mut self.peak_level);
        if self.verbose {
            eprintln!("[final]   {text}  level={level:.4}");
        }
        let lone = self.stab.typed_len() == 0 && text.split_whitespace().count() == 1;
        if lone && level < self.min_lone_level {
            if self.verbose {
                eprintln!("[dropped] lone word '{text}': level {level:.4} < {}", self.min_lone_level);
            }
            self.stab.finish("");
            return Ok(());
        }
        let words = self.stab.finish(text);
        self.emit(words)
    }

    pub fn feed(&mut self, chunk: &[i16]) -> Result<(), String> {
        let rms = (chunk.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / chunk.len().max(1) as f64)
            .sqrt()
            / i16::MAX as f64;
        self.peak_level = self.peak_level.max(rms as f32);
        match self.rec.accept(chunk)? {
            Step::Partial(text) => {
                if self.verbose {
                    eprintln!("[partial] {text}");
                }
                let words = self.stab.partial(&normalise(&text));
                self.emit(words)
            }
            // Only once a word got through the usual rule: Whisper turns noise
            // into short phrases ("Hello.") that also stop changing.
            Step::Settled(text) if self.stab.typed_len() > 0 => {
                if self.verbose {
                    eprintln!("[settled] {text}");
                }
                let words = self.stab.settle(&normalise(&text));
                self.emit(words)
            }
            Step::Settled(text) => {
                let words = self.stab.partial(&normalise(&text));
                self.emit(words)
            }
            Step::Final(text) => self.end_utterance(&text),
            Step::Nothing => Ok(()),
        }
    }

    /// Stop: flush whatever the recogniser still holds.
    pub fn finish(&mut self) -> Result<(), String> {
        let text = self.rec.finish();
        self.end_utterance(&text)?;
        // Leave the space the next word would have typed, so text dictated
        // after a restart does not run into this.
        if std::mem::take(&mut self.space_next) {
            self.typer.type_text(" ")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Replays a fixed list of steps, one per chunk.
    struct Script(Vec<Step>);

    impl Recogniser for Script {
        fn accept(&mut self, _chunk: &[i16]) -> Result<Step, String> {
            Ok(if self.0.is_empty() { Step::Nothing } else { self.0.remove(0) })
        }
        fn finish(&mut self) -> String {
            String::new()
        }
    }

    struct Model(Mutex<Option<Vec<Step>>>);

    impl SpeechModel for Model {
        fn recogniser(&self, _rate: f32, _live: bool) -> Result<Box<dyn Recogniser>, String> {
            Ok(Box::new(Script(self.0.lock().unwrap().take().unwrap())))
        }
    }

    struct Typed(Arc<Mutex<String>>);

    impl Typer for Typed {
        fn type_text(&mut self, text: &str) -> Result<(), String> {
            self.0.lock().unwrap().push_str(text);
            Ok(())
        }
    }

    fn run(steps: Vec<Step>) -> String {
        let out = Arc::new(Mutex::new(String::new()));
        let model = Model(Mutex::new(Some(steps)));
        let typer = Box::new(Typed(out.clone()));
        let mut s = Session::new(&model, 2, 0.0, true, typer, Arc::new(AtomicBool::new(true)), false).unwrap();
        for _ in 0..8 {
            s.feed(&[0; 160]).unwrap();
        }
        s.finish().unwrap();
        let typed = out.lock().unwrap().clone();
        typed
    }

    fn p(t: &str) -> Step {
        Step::Partial(t.into())
    }

    fn settled(t: &str) -> Step {
        Step::Settled(t.into())
    }

    #[test]
    fn spoken_symbols_attach_like_prose() {
        let said = "well comma snake dash case dot don apostrophe t";
        let typed = run(vec![p(said), p(said), Step::Final(said.into())]);
        assert_eq!(typed, "well, snake-case. don't ");
    }

    #[test]
    fn a_pause_types_the_last_word() {
        let typed = run(vec![p("we should"), p("we should move"), p("we should move"), settled("we should move")]);
        assert_eq!(typed, "we should move ");
    }

    #[test]
    fn a_pause_never_types_a_phrase_with_nothing_typed_yet() {
        // What Whisper makes of room noise: it stops changing too.
        assert_eq!(run(vec![p("hello"), p("hello"), settled("hello"), settled("hello")]), "");
    }
}
