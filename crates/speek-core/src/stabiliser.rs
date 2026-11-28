use std::collections::VecDeque;

/// Turns Vosk's flickering partial results into words that are safe to type.
///
/// The next word of the utterance is committed when
/// * a later word exists (so the decoder has moved on from it), and
/// * it was the next-untyped word in each of the last `n` partials.
///
/// "Next untyped" is found by aligning the words already typed against each
/// partial by content, not by position, because Vosk sometimes drops or adds
/// a word at the front of an utterance, shifting every index.
///
/// Output is append-only: a typed word is never retracted, even if the final
/// result disagrees with it.
pub struct Stabiliser {
    n: usize,
    typed: Vec<String>,
    recent: VecDeque<Vec<String>>,
}

fn split(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// How many leading words of `words` are already covered by `typed`.
fn align(typed: &[String], words: &[String]) -> usize {
    if typed.is_empty() {
        return 0;
    }
    // Anchor on one of the last few typed words; the newest wins.
    for t in (typed.len().saturating_sub(3)..typed.len()).rev() {
        let mut best: Option<(usize, usize, usize)> = None; // (score, closeness, j)
        for (j, w) in words.iter().enumerate() {
            if *w != typed[t] {
                continue;
            }
            // Context match walking backwards disambiguates repeated words.
            let score = (0..=t.min(j)).take_while(|m| typed[t - m] == words[j - m]).count();
            let closeness = usize::MAX - j.abs_diff(t);
            if best.is_none_or(|(s, c, _)| (score, closeness) > (s, c)) {
                best = Some((score, closeness, j));
            }
        }
        if let Some((_, _, j)) = best {
            return j + 1;
        }
    }
    typed.len().min(words.len())
}

impl Stabiliser {
    pub fn new(stable_partials: u32) -> Self {
        Stabiliser { n: stable_partials.max(1) as usize, typed: Vec::new(), recent: VecDeque::new() }
    }

    /// Words already committed in the current utterance.
    pub fn typed_len(&self) -> usize {
        self.typed.len()
    }

    /// Feed the latest partial text; returns newly committed words.
    pub fn partial(&mut self, text: &str) -> Vec<String> {
        self.recent.push_back(split(text));
        while self.recent.len() > self.n {
            self.recent.pop_front();
        }
        let mut out = Vec::new();
        if self.recent.len() < self.n {
            return out;
        }
        loop {
            let latest = self.recent.back().unwrap();
            let b = align(&self.typed, latest);
            // A later word must exist after the candidate.
            let Some(w) = latest.get(b).filter(|_| b + 1 < latest.len()).cloned() else {
                break;
            };
            let stable = self.recent.iter().all(|p| p.get(align(&self.typed, p)) == Some(&w));
            if !stable {
                break;
            }
            self.typed.push(w.clone());
            out.push(w);
        }
        out
    }

    /// The recogniser says `text` has settled (it stopped changing while audio
    /// kept coming, i.e. the speaker paused) but the utterance goes on: type
    /// the rest, the last word included, without resetting.
    pub fn settle(&mut self, text: &str) -> Vec<String> {
        let words = split(text);
        let b = align(&self.typed, &words);
        let out: Vec<String> = words.into_iter().skip(b).collect();
        self.typed.extend(out.iter().cloned());
        self.recent.clear();
        out
    }

    /// The utterance ended (silence or stop). Flush what is left and reset.
    pub fn finish(&mut self, text: &str) -> Vec<String> {
        let words = split(text);
        let b = align(&self.typed, &words);
        let out = words.into_iter().skip(b).collect();
        self.typed.clear();
        self.recent.clear();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(s: &mut Stabiliser, parts: &[&str]) -> Vec<String> {
        parts.iter().flat_map(|p| s.partial(p)).collect()
    }

    #[test]
    fn waits_for_stability_and_a_following_word() {
        let mut s = Stabiliser::new(3);
        assert!(feed(&mut s, &["hello", "hello", "hello"]).is_empty());
        assert_eq!(s.partial("hello world"), ["hello"]);
        assert!(feed(&mut s, &["hello world", "hello world"]).is_empty());
        assert_eq!(s.finish("hello world"), ["world"]);
    }

    #[test]
    fn flip_flop_is_not_committed() {
        let mut s = Stabiliser::new(3);
        let got = feed(
            &mut s,
            &["two cats", "to cats", "two cats", "to cats", "to cats", "to cats"],
        );
        assert_eq!(got, ["to"]);
        assert_eq!(s.finish("to cats"), ["cats"]);
    }

    #[test]
    fn final_with_dropped_leading_word_loses_nothing() {
        // Real case: partials had "the next test ...", final dropped "the".
        let mut s = Stabiliser::new(2);
        let got = feed(&mut s, &["the next", "the next test", "the next test my", "the next test my"]);
        assert_eq!(got, ["the", "next", "test"]);
        assert_eq!(s.finish("next test my closer"), ["my", "closer"]);
    }

    #[test]
    fn final_with_added_leading_word() {
        let mut s = Stabiliser::new(2);
        feed(&mut s, &["a b", "a b c", "a b c"]);
        assert_eq!(s.finish("oh a b c d"), ["c", "d"]);
    }

    #[test]
    fn revised_word_is_not_retracted_but_tail_is_kept() {
        let mut s = Stabiliser::new(2);
        let got = feed(&mut s, &["mouse destin", "mouse destin wanted", "mouse destin wanted"]);
        assert_eq!(got, ["mouse", "destin"]);
        assert_eq!(s.finish("mouse testing one"), ["testing", "one"]);
    }

    #[test]
    fn repeated_words_use_context() {
        let mut s = Stabiliser::new(1);
        let got = feed(&mut s, &["one two one two"]);
        assert_eq!(got, ["one", "two", "one"]);
        assert_eq!(s.finish("one two one two three"), ["two", "three"]);
    }

    #[test]
    fn resets_between_utterances() {
        let mut s = Stabiliser::new(1);
        assert_eq!(feed(&mut s, &["one two"]), ["one"]);
        assert_eq!(s.finish("one two"), ["two"]);
        assert_eq!(feed(&mut s, &["three four"]), ["three"]);
        assert!(s.finish("").is_empty());
    }

    #[test]
    fn settle_types_the_last_word_and_the_utterance_goes_on() {
        let mut s = Stabiliser::new(2);
        assert_eq!(feed(&mut s, &["we should", "we should move", "we should move"]), ["we", "should"]);
        assert_eq!(s.settle("we should move"), ["move"]);
        assert!(s.settle("we should move").is_empty());
        assert!(feed(&mut s, &["we should move it", "we should move it"]).is_empty());
        assert_eq!(s.finish("we should move it now"), ["it", "now"]);
    }

    #[test]
    fn finish_with_nothing_typed() {
        let mut s = Stabiliser::new(3);
        assert_eq!(s.finish("hi there"), ["hi", "there"]);
    }

    /// Real Moonshine live log: the partials lose the first word and differ
    /// from the final in case and punctuation. Nothing may be typed twice.
    #[test]
    fn moonshine_partials_then_final_type_each_word_once() {
        use crate::words::normalise;
        let partials = [
            "Quick.",
            "week and proud and proud week and proud and proud week",
            "Quick, broad, focussed, general.",
            "Quick brown focuser jumps or a little bit of",
            "Quick, brown, fox jumps over the middle.",
            "Quick brown fuchsia jumps over the lace above.",
            "Quick brown fox jumps over the lace dog.",
            "Quick brown fox jumps over on the lace dog.",
        ];
        let final_text = "The quick brown fox jumps over the lace dog.";
        let mut s = Stabiliser::new(3);
        let mut typed: Vec<String> = partials.iter().flat_map(|p| s.partial(&normalise(p))).collect();
        typed.extend(s.finish(&normalise(final_text)));
        let mut seen = std::collections::HashMap::new();
        for w in &typed {
            *seen.entry(w.as_str()).or_insert(0) += 1;
        }
        assert_eq!(seen.get("quick"), Some(&1), "{typed:?}");
        assert_eq!(seen.get("brown"), Some(&1), "{typed:?}");
        assert_eq!(seen.get("dog"), Some(&1), "{typed:?}");
    }
}

