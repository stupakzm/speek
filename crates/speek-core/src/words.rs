/// Reduce a recognised word to what speek is allowed to type:
/// lowercase `a-z` and `'`. Everything else is dropped. Returns `None`
/// when nothing typeable is left, and for Vosk markers like `<unk>`.
pub fn clean_word(word: &str) -> Option<String> {
    if word.starts_with('<') || word.starts_with('[') {
        return None;
    }
    let out: String = word
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_lowercase() || *c == '\'')
        .collect();
    // A word made only of apostrophes is noise.
    out.chars().any(|c| c != '\'').then_some(out)
}

/// Recogniser text as the stabiliser should see it: only what `clean_word`
/// keeps, lower case, hyphens and slashes treated as spaces. Partial and final
/// results of one phrase then compare equal word for word ("Friday," vs
/// "friday"), which the stabiliser's alignment depends on.
pub fn normalise(text: &str) -> String {
    text.replace(['-', '/'], " ")
        .split_whitespace()
        .filter_map(clean_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The symbol a spoken name types: "comma" -> ','. Said anywhere, these
/// names always mean the symbol, so the words themselves cannot be typed.
pub fn spoken_symbol(word: &str) -> Option<char> {
    match word {
        "comma" => Some(','),
        "dot" | "period" => Some('.'),
        "dash" | "hyphen" => Some('-'),
        "apostrophe" => Some('\''),
        _ => None,
    }
}

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn number_words(n: u32) -> String {
    match n {
        0..=19 => ONES[n as usize].into(),
        20..=99 if n.is_multiple_of(10) => TENS[(n / 10) as usize].into(),
        20..=99 => format!("{} {}", TENS[(n / 10) as usize], ONES[(n % 10) as usize]),
        _ if n.is_multiple_of(100) => format!("{} hundred", ONES[(n / 100) as usize]),
        _ => format!("{} hundred {}", ONES[(n / 100) as usize], number_words(n % 100)),
    }
}

/// Spell out numbers below 1000 ("5 minutes" -> "five minutes"); speek cannot
/// type digits, and Whisper writes numbers as digits where other engines say
/// words. Larger numbers are left as digits, so `normalise` drops them.
pub fn spell_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut digits = String::new();
    for c in text.chars().chain(std::iter::once('\0')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            match digits.parse::<u32>() {
                Ok(n) if n < 1000 => out.push_str(&format!(" {} ", number_words(n))),
                _ => out.push_str(&digits),
            }
            digits.clear();
        }
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_spelled_out() {
        assert_eq!(normalise(&spell_numbers("Call in 5 minutes.")), "call in five minutes");
        assert_eq!(normalise(&spell_numbers("1. Go")), "one go");
        assert_eq!(normalise(&spell_numbers("17, 40 and 99")), "seventeen forty and ninety nine");
        assert_eq!(normalise(&spell_numbers("300 or 512")), "three hundred or five hundred twelve");
        assert_eq!(normalise(&spell_numbers("in 2026")), "in");
        assert_eq!(normalise(&spell_numbers("mp3")), "mp three");
    }

    #[test]
    fn symbol_names() {
        assert_eq!(spoken_symbol("comma"), Some(','));
        assert_eq!(spoken_symbol("dot"), Some('.'));
        assert_eq!(spoken_symbol("period"), Some('.'));
        assert_eq!(spoken_symbol("dash"), Some('-'));
        assert_eq!(spoken_symbol("hyphen"), Some('-'));
        assert_eq!(spoken_symbol("apostrophe"), Some('\''));
        assert_eq!(spoken_symbol("commas"), None);
    }

    #[test]
    fn filters() {
        assert_eq!(clean_word("don't").as_deref(), Some("don't"));
        assert_eq!(clean_word("Hello,").as_deref(), Some("hello"));
        assert_eq!(clean_word("four2").as_deref(), Some("four"));
        assert_eq!(clean_word("naïve").as_deref(), Some("nave"));
        assert_eq!(clean_word("42"), None);
        assert_eq!(clean_word("''"), None);
        assert_eq!(clean_word("<unk>"), None);
        assert_eq!(clean_word("[noise]"), None);
        assert_eq!(clean_word(""), None);
    }

    #[test]
    fn normalise_makes_partials_and_finals_comparable() {
        assert_eq!(normalise("Quick, brown-fox jumps over."), "quick brown fox jumps over");
        assert_eq!(normalise("one 500 two"), "one two");
        assert_eq!(normalise("  "), "");
    }
}
