//! The speech-to-text engine behind a small interface, so `Session` does not
//! care whether Vosk or something else is listening.

/// What the engine made of one chunk of audio.
pub enum Step {
    /// The utterance so far; may still change.
    Partial(String),
    /// The utterance is over (the speaker paused); this is its final text.
    Final(String),
    /// The utterance so far stopped changing (the speaker paused) but goes
    /// on: all of it may be typed, the last word too.
    Settled(String),
    /// Nothing new; keeps the stabiliser from counting a repeat as a vote.
    Nothing,
}

/// One running recognition stream.
pub trait Recogniser {
    fn accept(&mut self, chunk: &[i16]) -> Result<Step, String>;
    /// Stop: the text of whatever the engine still holds.
    fn finish(&mut self) -> String;
}

/// A loaded model, able to start streams.
pub trait SpeechModel {
    fn recogniser(&self, sample_rate: f32, live: bool) -> Result<Box<dyn Recogniser>, String>;
}

/// Load whichever engine the model directory is for.
pub fn load(path: &std::path::Path) -> Result<Box<dyn SpeechModel>, String> {
    match speek_core::models::kind_of(path) {
        Some(speek_core::models::Kind::Vosk) => Ok(Box::new(VoskModel::load(path)?)),
        Some(speek_core::models::Kind::Sherpa) => Ok(Box::new(SherpaModel::load(path)?)),
        Some(speek_core::models::Kind::Moonshine) => Ok(Box::new(MoonshineModel::load(path)?)),
        Some(speek_core::models::Kind::Whisper) => Ok(Box::new(WhisperModel::load(path)?)),
        None => Err(format!("{}: not a recognised model directory", path.display())),
    }
}

pub struct VoskModel(vosk::Model);

impl VoskModel {
    pub fn load(path: &std::path::Path) -> Result<VoskModel, String> {
        vosk::set_log_level(vosk::LogLevel::Error);
        vosk::Model::new(path.to_string_lossy().into_owned())
            .map(VoskModel)
            .ok_or_else(|| format!("could not load model {}", path.display()))
    }
}

impl SpeechModel for VoskModel {
    fn recogniser(&self, sample_rate: f32, _live: bool) -> Result<Box<dyn Recogniser>, String> {
        let rec = vosk::Recognizer::new(&self.0, sample_rate).ok_or("could not create recogniser")?;
        Ok(Box::new(VoskRecogniser(rec)))
    }
}

struct VoskRecogniser(vosk::Recognizer);

fn take_text(r: vosk::CompleteResult) -> String {
    r.single().map(|r| r.text.to_owned()).unwrap_or_default()
}

impl Recogniser for VoskRecogniser {
    fn accept(&mut self, chunk: &[i16]) -> Result<Step, String> {
        match self.0.accept_waveform(chunk).map_err(|e| e.to_string())? {
            vosk::DecodingState::Running => Ok(Step::Partial(self.0.partial_result().partial.to_owned())),
            vosk::DecodingState::Finalized => Ok(Step::Final(take_text(self.0.result()))),
            vosk::DecodingState::Failed => Err("recogniser failed".into()),
        }
    }

    fn finish(&mut self) -> String {
        take_text(self.0.final_result())
    }
}

pub struct SherpaModel(std::sync::Arc<sherpa_onnx::OnlineRecognizer>);

impl SherpaModel {
    pub fn load(dir: &std::path::Path) -> Result<SherpaModel, String> {
        use speek_core::models::onnx_part;
        let part = |p: &str| {
            onnx_part(dir, p)
                .map(|f| f.to_string_lossy().into_owned())
                .ok_or_else(|| format!("{}: no {p}*.onnx file", dir.display()))
        };
        let mut cfg = sherpa_onnx::OnlineRecognizerConfig::default();
        cfg.model_config.transducer.encoder = Some(part("encoder")?);
        cfg.model_config.transducer.decoder = Some(part("decoder")?);
        cfg.model_config.transducer.joiner = Some(part("joiner")?);
        cfg.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
        cfg.model_config.num_threads = 2;
        cfg.model_config.provider = Some("cpu".into());
        cfg.decoding_method = Some("greedy_search".into());
        // Same idea as Vosk's utterance end: a pause after speech finalises it.
        cfg.enable_endpoint = true;
        cfg.rule1_min_trailing_silence = 1.2;
        cfg.rule2_min_trailing_silence = 0.7;
        cfg.rule3_min_utterance_length = 20.0;
        sherpa_onnx::OnlineRecognizer::create(&cfg)
            .map(|r| SherpaModel(std::sync::Arc::new(r)))
            .ok_or_else(|| format!("could not load model {}", dir.display()))
    }
}

impl SpeechModel for SherpaModel {
    fn recogniser(&self, _sample_rate: f32, _live: bool) -> Result<Box<dyn Recogniser>, String> {
        let stream = self.0.create_stream();
        Ok(Box::new(SherpaRecogniser { rec: self.0.clone(), stream }))
    }
}

struct SherpaRecogniser {
    rec: std::sync::Arc<sherpa_onnx::OnlineRecognizer>,
    stream: sherpa_onnx::OnlineStream,
}

impl SherpaRecogniser {
    fn decode_ready(&self) {
        while self.rec.is_ready(&self.stream) {
            self.rec.decode(&self.stream);
        }
    }

    /// These models emit upper case; the keymap only knows lower case keys.
    fn text(&self) -> String {
        self.rec.get_result(&self.stream).map(|r| r.text.trim().to_lowercase()).unwrap_or_default()
    }
}

impl Recogniser for SherpaRecogniser {
    fn accept(&mut self, chunk: &[i16]) -> Result<Step, String> {
        let samples: Vec<f32> = chunk.iter().map(|&x| f32::from(x) / 32768.0).collect();
        self.stream.accept_waveform(speek_core::audio::TARGET_RATE as i32, &samples);
        self.decode_ready();
        let text = self.text();
        if self.rec.is_endpoint(&self.stream) {
            self.rec.reset(&self.stream);
            Ok(Step::Final(text))
        } else {
            Ok(Step::Partial(text))
        }
    }

    fn finish(&mut self) -> String {
        self.stream.input_finished();
        self.decode_ready();
        let text = self.text();
        self.rec.reset(&self.stream);
        text
    }
}

/// Moonshine through sherpa-onnx's offline recogniser. It is not streaming,
/// so a Silero VAD cuts the audio into phrases and each phrase is decoded
/// once, when the speaker pauses: text arrives per phrase, never as partials.
pub struct MoonshineModel {
    rec: std::sync::Arc<sherpa_onnx::OfflineRecognizer>,
    vad: std::path::PathBuf,
}

impl MoonshineModel {
    pub fn load(dir: &std::path::Path) -> Result<MoonshineModel, String> {
        use speek_core::models::{find_vad, moonshine_part};
        let part = |name: &str| {
            moonshine_part(dir, name)
                .map(|f| f.to_string_lossy().into_owned())
                .ok_or_else(|| format!("{}: no {name}.ort/.onnx", dir.display()))
        };
        let vad = find_vad(dir).ok_or_else(|| {
            format!("{}: Moonshine needs silero_vad.onnx next to the model or in its folder", dir.display())
        })?;
        let mut cfg = sherpa_onnx::OfflineRecognizerConfig::default();
        cfg.model_config.moonshine.encoder = Some(part("encoder_model")?);
        cfg.model_config.moonshine.merged_decoder = Some(part("decoder_model_merged")?);
        cfg.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
        cfg.model_config.num_threads = 2;
        let rec = sherpa_onnx::OfflineRecognizer::create(&cfg)
            .ok_or_else(|| format!("could not load model {}", dir.display()))?;
        Ok(MoonshineModel { rec: std::sync::Arc::new(rec), vad })
    }
}

impl SpeechModel for MoonshineModel {
    fn recogniser(&self, _sample_rate: f32, live: bool) -> Result<Box<dyn Recogniser>, String> {
        let mut cfg = sherpa_onnx::VadModelConfig::default();
        cfg.silero_vad.model = Some(self.vad.to_string_lossy().into_owned());
        cfg.silero_vad.threshold = 0.5;
        // How long a pause ends a phrase: the delay before text is typed.
        cfg.silero_vad.min_silence_duration = 0.7;
        cfg.silero_vad.min_speech_duration = 0.25;
        cfg.silero_vad.window_size = 512;
        // Moonshine v2 fails on phrases of ~9 s and more (empty result): cut earlier.
        cfg.silero_vad.max_speech_duration = 8.0;
        cfg.sample_rate = speek_core::audio::TARGET_RATE as i32;
        cfg.num_threads = 1;
        let vad = sherpa_onnx::VoiceActivityDetector::create(&cfg, 30.0).ok_or("could not create VAD")?;
        Ok(Box::new(MoonshineRecogniser { rec: self.rec.clone(), vad, history: Vec::new(), hist_start: 0, live, phrase_start: None, last_preview: 0 }))
    }
}

/// Audio kept from before a phrase: the VAD reports a phrase once speech is
/// confident, which clips a soft first syllable.
const PRE_ROLL: usize = speek_core::audio::TARGET_RATE as usize * 3 / 10;
/// How much recent audio to keep for that (the VAD buffer holds 30 s).
const HISTORY: usize = speek_core::audio::TARGET_RATE as usize * 30;

struct MoonshineRecogniser {
    rec: std::sync::Arc<sherpa_onnx::OfflineRecognizer>,
    vad: sherpa_onnx::VoiceActivityDetector,
    /// The most recent input and the stream index of its first sample.
    history: Vec<f32>,
    hist_start: usize,
    /// Decode the phrase so far while it is being spoken.
    live: bool,
    /// Stream index where the open phrase began, once speech is detected.
    phrase_start: Option<usize>,
    /// Stream length at the last preview decode.
    last_preview: usize,
}

/// Lead-in for live previews: the VAD fires late, and a preview that starts
/// after a soft first word ("the", "I") makes that word untypeable, because
/// typing is append-only.
const PREVIEW_LEAD: usize = speek_core::audio::TARGET_RATE as usize;
/// How often the open phrase is re-decoded for live partials (0.4 s).
const PREVIEW_EVERY: usize = speek_core::audio::TARGET_RATE as usize * 2 / 5;
/// Moonshine fails on long input; never preview more than this much audio.
const PREVIEW_MAX: usize = speek_core::audio::TARGET_RATE as usize * 8;

impl MoonshineRecogniser {
    /// Decode every finished phrase the VAD holds.
    /// Decode `samples` once and return the text.
    fn decode(&self, samples: &[f32]) -> String {
        let stream = self.rec.create_stream();
        stream.accept_waveform(speek_core::audio::TARGET_RATE as i32, samples);
        self.rec.decode(&stream);
        stream.get_result().map(|r| r.text.trim().to_string()).unwrap_or_default()
    }

    fn drain(&mut self) -> String {
        let mut out = Vec::new();
        while !self.vad.is_empty() {
            if let Some(seg) = self.vad.front() {
                let start = usize::try_from(seg.start()).unwrap_or(0);
                let from = start.saturating_sub(PRE_ROLL).max(self.hist_start);
                let to = (start + seg.samples().len()).min(self.hist_start + self.history.len());
                let samples = if from < to {
                    &self.history[from - self.hist_start..to - self.hist_start]
                } else {
                    seg.samples()
                };
                let stream = self.rec.create_stream();
                stream.accept_waveform(speek_core::audio::TARGET_RATE as i32, samples);
                self.rec.decode(&stream);
                if let Some(r) = stream.get_result() {
                    let t = r.text.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
            self.vad.pop();
        }
        out.join(" ")
    }
}

impl Recogniser for MoonshineRecogniser {
    fn accept(&mut self, chunk: &[i16]) -> Result<Step, String> {
        let samples: Vec<f32> = chunk.iter().map(|&x| f32::from(x) / 32768.0).collect();
        self.vad.accept_waveform(&samples);
        self.history.extend_from_slice(&samples);
        if self.history.len() > HISTORY {
            let drop = self.history.len() - HISTORY;
            self.history.drain(..drop);
            self.hist_start += drop;
        }
        let text = self.drain();
        let total = self.hist_start + self.history.len();
        if !text.is_empty() {
            self.phrase_start = None;
            self.last_preview = total;
            return Ok(Step::Final(text));
        }
        if !self.live || !self.vad.detected() {
            return Ok(Step::Nothing);
        }
        let begin = *self.phrase_start.get_or_insert(total.saturating_sub(PREVIEW_LEAD + chunk.len()));
        if total - self.last_preview < PREVIEW_EVERY {
            return Ok(Step::Nothing);
        }
        self.last_preview = total;
        let from = begin.max(total.saturating_sub(PREVIEW_MAX)).max(self.hist_start);
        let text = self.decode(&self.history[from - self.hist_start..]);
        Ok(if text.is_empty() { Step::Nothing } else { Step::Partial(text) })
    }

    fn finish(&mut self) -> String {
        self.vad.flush();
        self.drain()
    }
}

/// OpenAI Whisper through whisper.cpp on the GPU. Not streaming, and no VAD:
/// Silero drops whispered speech entirely, so the phrase is the whole time
/// speek listens. Live partials come from re-decoding the audio so far.
pub struct WhisperModel(whisper_rs::WhisperContext);

impl WhisperModel {
    pub fn load(dir: &std::path::Path) -> Result<WhisperModel, String> {
        let file = speek_core::models::whisper_file(dir)
            .ok_or_else(|| format!("{}: no ggml-*.bin file", dir.display()))?;
        // whisper.cpp logs every load step to stderr; this silences it.
        whisper_rs::install_logging_hooks();
        let mut params = whisper_rs::WhisperContextParameters::default();
        // ~40% faster decodes on the GPU, same text. (A shorter audio_ctx is
        // faster still but misheard more, and broke down with flash attention.)
        params.flash_attn(true);
        whisper_rs::WhisperContext::new_with_params(&file, params)
            .map(WhisperModel)
            .map_err(|e| format!("could not load model {}: {e}", file.display()))
    }
}

impl SpeechModel for WhisperModel {
    fn recogniser(&self, _sample_rate: f32, live: bool) -> Result<Box<dyn Recogniser>, String> {
        let state = self.0.create_state().map_err(|e| format!("whisper state: {e}"))?;
        Ok(Box::new(WhisperRecogniser {
            state,
            audio: Vec::new(),
            live,
            decoded_len: 0,
            gap: WHISPER_GAP_MIN,
            words: 0,
            words_since: 0,
            previous: String::new(),
        }))
    }
}

const RATE: usize = speek_core::audio::TARGET_RATE as usize;
/// Shortest audio worth a preview; less mostly makes Whisper invent words.
const WHISPER_MIN_AUDIO: usize = RATE;
/// Fewest new samples between previews.
const WHISPER_GAP_MIN: usize = RATE / 2;
/// Words unchanged over this much new audio mean a pause. The stabiliser
/// holds a phrase's last word until a later one comes; at a pause it is typed.
const WHISPER_PAUSE: usize = RATE * 4 / 5;
/// Past this much audio a pause ends the phrase, so decodes stay short.
/// Only then: ending phrases at every pause lost context and clipped first
/// words (held-out WER 14% -> 22%), and the audio after the cut is often
/// noise, which Whisper turns into words ("Hello."). Only a fresh pause cuts:
/// a phrase that grows past this during a long silence is not cut when the
/// speaker may just be starting again (that clipped the next word).
const WHISPER_CUT_AT: usize = RATE * 10;
/// Audio with no word in it is dropped once it is this long, so silence is
/// not re-decoded over and over.
const WHISPER_SILENCE: usize = RATE * 2;
/// Kept from the end of a finished phrase, in case the next word has begun.
/// It is shorter than the pause, so it holds no word already typed.
const WHISPER_KEEP: usize = RATE / 2;
/// Hard limit when no pause comes up; the audio is dropped whole.
const WHISPER_MAX: usize = RATE * 25;

struct WhisperRecogniser {
    state: whisper_rs::WhisperState,
    /// The open phrase.
    audio: Vec<f32>,
    live: bool,
    /// `audio.len()` at the last preview.
    decoded_len: usize,
    /// New audio needed before the next preview: at least the last decode's
    /// duration, so audio never queues up faster than it is decoded.
    gap: usize,
    /// The most words any preview of this phrase had, and `audio.len()` when
    /// that count last grew: no new word while audio keeps coming means a
    /// pause. Counted, not compared: in silence Whisper flips between
    /// "...Friday." and "...Friday afternoon.", which is not new speech.
    words: usize,
    words_since: usize,
    /// The previous preview, normalised: a pause types the last word only when
    /// two previews in a row agree on it (count alone let a word that was
    /// still being said through: "golden" then "gold").
    previous: String,
}

impl WhisperRecogniser {
    fn decode(&mut self) -> Result<String, String> {
        let mut p = whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some("en"));
        // Each decode stands alone; conditioning on earlier text made Whisper
        // repeat and renumber sentences on long recordings.
        p.set_no_context(true);
        p.set_suppress_blank(true);
        p.set_suppress_nst(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        self.state.full(p, &self.audio).map_err(|e| format!("whisper: {e}"))?;
        let text: Vec<String> = self
            .state
            .as_iter()
            .map(|seg| seg.to_str_lossy().map(|t| t.trim().to_owned()).unwrap_or_default())
            .filter(|t| !t.is_empty())
            .collect();
        Ok(speek_core::words::spell_numbers(&text.join(" ")))
    }
}

/// What the latest decode says about the open phrase.
#[derive(Debug, PartialEq)]
enum Verdict {
    /// Still being spoken.
    Open,
    /// The speaker paused: type everything, keep listening to the phrase.
    Settled,
    /// Fresh pause in a long phrase: type everything, keep only the last
    /// `WHISPER_KEEP` of audio.
    Paused,
    /// At the hard limit: type everything, drop all the audio (keeping a tail
    /// that holds a word already typed would type it twice).
    TooLong,
    /// No words at all: drop the audio but the last `WHISPER_KEEP`.
    Silent,
}

/// `words`: how many the latest preview has. `still`: how much audio has
/// come in since the phrase last gained a word. `agreed`: the latest preview
/// is the same as the one before. `len`: the whole phrase.
fn verdict(words: usize, still: usize, agreed: bool, len: usize) -> Verdict {
    if words == 0 {
        return if len >= WHISPER_SILENCE { Verdict::Silent } else { Verdict::Open };
    }
    // Whisper stretches its timestamps to the end of the audio, so a pause
    // shows only as words that stop changing.
    let pause = still >= WHISPER_PAUSE && agreed;
    if len >= WHISPER_MAX {
        Verdict::TooLong
    } else if pause && len >= WHISPER_CUT_AT && still < 2 * WHISPER_PAUSE {
        Verdict::Paused
    } else if pause {
        Verdict::Settled
    } else {
        Verdict::Open
    }
}

impl Recogniser for WhisperRecogniser {
    fn accept(&mut self, chunk: &[i16]) -> Result<Step, String> {
        self.audio.extend(chunk.iter().map(|&x| f32::from(x) / 32768.0));
        let len = self.audio.len();
        if !self.live || len < WHISPER_MIN_AUDIO || len - self.decoded_len < self.gap {
            return Ok(Step::Nothing);
        }
        let started = std::time::Instant::now();
        let text = self.decode()?;
        let took = (started.elapsed().as_secs_f32() * RATE as f32) as usize;
        self.gap = took.max(WHISPER_GAP_MIN);
        self.decoded_len = len;
        let norm = speek_core::words::normalise(&text);
        let words = norm.split_whitespace().count();
        if words > self.words {
            self.words = words;
            self.words_since = len;
        }
        let agreed = norm == std::mem::replace(&mut self.previous, norm.clone());
        let keep = match verdict(words, len - self.words_since, agreed, len) {
            Verdict::Open => return Ok(Step::Partial(text)),
            Verdict::Settled => return Ok(Step::Settled(text)),
            Verdict::Paused | Verdict::Silent => WHISPER_KEEP,
            Verdict::TooLong => 0,
        };
        self.audio.drain(..len - keep);
        self.decoded_len = 0;
        self.words = 0;
        self.words_since = 0;
        self.previous.clear();
        Ok(Step::Final(text))
    }

    fn finish(&mut self) -> String {
        let text = if self.audio.len() < WHISPER_MIN_AUDIO {
            String::new()
        } else {
            self.decode().unwrap_or_else(|e| {
                speek_core::log::warn(&e);
                String::new()
            })
        };
        self.audio.clear();
        self.decoded_len = 0;
        self.gap = WHISPER_GAP_MIN;
        self.words = 0;
        self.words_since = 0;
        self.previous.clear();
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_is_words_that_stop_changing() {
        let pause = WHISPER_PAUSE;
        assert_eq!(verdict(2, 0, true, RATE * 2), Verdict::Open);
        assert_eq!(verdict(2, pause - 1, true, RATE * 3), Verdict::Open);
        assert_eq!(verdict(2, pause, true, RATE * 3), Verdict::Settled);
        // Previews that still disagree: the last word may still be forming.
        assert_eq!(verdict(2, pause, false, RATE * 3), Verdict::Open);
        // A short phrase is never cut, however long the pause.
        assert_eq!(verdict(2, 3 * pause, true, RATE * 4), Verdict::Settled);
        // A long phrase is cut at a fresh pause...
        assert_eq!(verdict(2, pause, true, WHISPER_CUT_AT), Verdict::Paused);
        assert_eq!(verdict(2, pause, false, WHISPER_CUT_AT), Verdict::Open);
        // ...but not once the silence is old: speech may be starting again.
        assert_eq!(verdict(2, 2 * pause, true, WHISPER_CUT_AT), Verdict::Settled);
    }

    #[test]
    fn silence_is_dropped_and_endless_speech_is_cut() {
        assert_eq!(verdict(0, RATE, true, RATE), Verdict::Open);
        assert_eq!(verdict(0, WHISPER_SILENCE, true, WHISPER_SILENCE), Verdict::Silent);
        assert_eq!(verdict(3, 0, true, WHISPER_MAX), Verdict::TooLong);
        assert_eq!(verdict(2, RATE * 15, true, WHISPER_MAX), Verdict::TooLong);
    }
}
