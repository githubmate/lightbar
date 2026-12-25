//! Fuzzy matching for the Command Center. Pure functions on lower-case text.
//!
//! Scores are tiers with a small adjustment inside each tier, so that a better
//! kind of match always wins over a tidier match of a worse kind.

pub const EXACT: u32 = 1000;
const PREFIX: u32 = 900;
const WORD: u32 = 800;
const ACRONYM: u32 = 700;
const INSIDE: u32 = 600;
const WORDS: u32 = 550;
const SCATTERED: u32 = 400;
const TYPO: u32 = 300;

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// How well `hay` matches `needle` (both lower case); `None` = not at all.
/// An empty needle matches nothing: callers decide what to list then.
pub fn score(hay: &str, needle: &str) -> Option<u32> {
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }
    if hay == needle {
        return Some(EXACT);
    }
    // Shorter names first among equal matches ("Word" before "WordPad").
    let extra = (hay.chars().count().saturating_sub(needle.chars().count())).min(60) as u32;
    if hay.starts_with(needle) {
        return Some(PREFIX - extra);
    }
    if hay.match_indices(needle).any(|(i, _)| hay[..i].chars().next_back().is_some_and(|c| !c.is_alphanumeric())) {
        return Some(WORD - extra);
    }
    let n = needle.chars().count();
    if n >= 2 && acronym(hay, needle) {
        return Some(ACRONYM - extra);
    }
    if n >= 2 && hay.contains(needle) {
        return Some(INSIDE - extra);
    }
    // Several words in any order: each must start a word or occur inside.
    let parts: Vec<&str> = needle.split_whitespace().collect();
    if parts.len() > 1 {
        return parts.iter().all(|p| hay.contains(p) || typo(hay, p)).then_some(WORDS - extra);
    }
    if n >= 3 {
        if let Some(gaps) = scattered(hay, needle) {
            return Some(SCATTERED - gaps.min(90) as u32);
        }
    }
    typo(hay, needle).then_some(TYPO - extra)
}

/// Best score over several texts of the same thing.
pub fn best<'a>(hays: impl IntoIterator<Item = &'a str>, needle: &str) -> Option<u32> {
    hays.into_iter().filter_map(|h| score(h, needle)).max()
}

/// "vsc" matches "visual studio code".
fn acronym(hay: &str, needle: &str) -> bool {
    let mut initials = words(hay).filter_map(|w| w.chars().next());
    needle.chars().all(|c| initials.next() == Some(c))
}

/// The letters in order, starting at a word start and not spread too far.
/// Returns the number of skipped characters.
fn scattered(hay: &str, needle: &str) -> Option<usize> {
    let h: Vec<char> = hay.chars().collect();
    let mut want = needle.chars();
    let first = want.next()?;
    let rest: Vec<char> = want.collect();
    let mut best: Option<usize> = None;
    for start in (0..h.len()).filter(|&i| h[i] == first && (i == 0 || !h[i - 1].is_alphanumeric())) {
        let mut at = start;
        let ok = rest.iter().all(|c| match h[at + 1..].iter().position(|x| x == c) {
            Some(p) => {
                at += p + 1;
                true
            }
            None => false,
        });
        let gaps = at - start - rest.len().min(at - start);
        if ok && gaps <= rest.len() * 2 + 2 && best.is_none_or(|b| gaps < b) {
            best = Some(gaps);
        }
    }
    best
}

/// One typing mistake (wrong, missing, extra or swapped letter) against the
/// beginning of a word. Only from four letters on, otherwise all matches.
fn typo(hay: &str, needle: &str) -> bool {
    let n: Vec<char> = needle.chars().collect();
    if n.len() < 4 {
        return false;
    }
    words(hay).any(|w| {
        let w: Vec<char> = w.chars().collect();
        // Same first letter: keeps the number of accidental matches down.
        w[0] == n[0] && (n.len() - 1..=n.len() + 1).any(|l| w.len() >= l && one_edit(&w[..l], &n))
    })
}

fn one_edit(a: &[char], b: &[char]) -> bool {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[same..], &b[same..]);
    match (a.len(), b.len()) {
        (x, y) if x == y => a.len() <= 1 || a[1..] == b[1..] || (a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]),
        (x, y) if x == y + 1 => a[1..] == *b,
        (x, y) if x + 1 == y => *a == b[1..],
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn better_kinds_of_match_win() {
        let order = [
            score("code", "code"),
            score("code insiders", "code"),
            score("visual studio code", "code"),
            score("barcode reader", "code"),
        ];
        assert!(order.windows(2).all(|w| w[0].unwrap() > w[1].unwrap()), "{order:?}");
        assert!(score("word", "wor") > score("wordpad", "wor"));
    }

    #[test]
    fn acronyms_words_and_scattered_letters() {
        assert!(score("visual studio code", "vsc").unwrap() >= ACRONYM - 60);
        assert!(score("google chrome", "chrome google").is_some());
        assert!(score("google chrome", "chrome mozilla").is_none());
        assert!(score("notepad", "ntpd").is_some());
        // Not from the middle of a word, and not across half the title.
        assert!(score("notepad", "tpd").is_none());
        assert!(score("a very long title with bits everywhere", "awe").is_none());
    }

    #[test]
    fn one_typing_mistake_is_forgiven() {
        for q in ["chorme", "chrme", "chroome", "chrime"] {
            assert!(score("google chrome", q).is_some(), "{q}");
        }
        assert!(score("google chrome", "xhrome").is_none());
        assert!(score("google chrome", "chaise").is_none());
        // Short input stays exact.
        assert!(score("paint", "pzi").is_none());
    }

    #[test]
    fn handles_umlauts_and_empty_input() {
        assert!(score("geräte-manager", "gerät").is_some());
        assert!(score("überblick", "übreblick").is_some());
        assert_eq!(score("x", ""), None);
        assert_eq!(score("", "x"), None);
        assert_eq!(score("x", "   "), None);
    }

    #[test]
    fn one_edit_covers_all_kinds() {
        let v = |s: &str| s.chars().collect::<Vec<_>>();
        for (a, b, ok) in [("abcd", "abcd", true), ("abcd", "abxd", true), ("abcd", "acbd", true), ("abcd", "abd", true), ("abd", "abcd", true), ("abcd", "axyd", false), ("abcd", "ab", false)] {
            assert_eq!(one_edit(&v(a), &v(b)), ok, "{a} {b}");
        }
    }
}
