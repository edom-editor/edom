//! Matching candidates against what is typed, and ranking the matches (decision 0049).
//!
//! The input is split at spaces into components, and every component must match a
//! candidate, in any order, ignoring case (orderless). A component matches
//!
//! - as a substring, as word prefixes (`sw-b`) or as an initialism (`eec`): the
//!   *orderless* ways, which edom had before;
//! - or *flex*: its characters in order anywhere (`fndfl` in `find-file`), as fzf, flx and
//!   hotfuzz do.
//!
//! A match has a [`Tier`]: the candidate is the input, starts with it, matches every
//! component in an orderless way, or needs flex for one. Within a tier a [`Scored::score`]
//! says how good the match is, in the manner of fzf's: each matched character scores, more
//! at the start of the candidate and of a word, more again in a run of consecutive
//! characters, and every gap costs. The lists sort by tier, then by how recently the owner
//! picked the candidate ([`crate::picks`]), then by score, then shorter first; a list whose
//! order means something sorts by tier, then recency, then its own order (decision 0200).
//!
//! Candidates are matched folded to lower case; [`fold`] makes that form once per
//! candidate, not per key.

use std::cmp::Ordering;

/// How a candidate matches the input, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// The candidate is the input.
    Exact,
    /// The candidate starts with the input.
    Prefix,
    /// Every component matches as a substring, word prefixes or an initialism.
    Orderless,
    /// Some component matches only with its characters spread out.
    Flex,
}

/// How a candidate matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scored {
    pub tier: Tier,
    /// Higher is better; only comparable within one input.
    pub score: i32,
}

/// A candidate's text as it is matched: lower case, in NFC, so that `café` typed matches a
/// file name macOS stored as `cafe` and U+0301 (spec/input/minibuffer.md#R98). The input is
/// folded the same way.
pub fn fold(text: &str) -> String {
    let lower = text.to_lowercase();
    match crate::unicode::nfc(&lower) {
        std::borrow::Cow::Borrowed(_) => lower,
        std::borrow::Cow::Owned(composed) => composed,
    }
}

// ----- the orderless ways -----------------------------------------------------------------------

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// Whether byte offset `at` of `text` is at the start or end of a word, or of the text.
fn at_boundary(text: &str, at: usize) -> bool {
    let before = text[..at].chars().next_back().map(is_word);
    let after = text[at..].chars().next().map(is_word);
    before.is_none() || after.is_none() || before != after
}

/// The first occurrence of `piece` in `text` at or after byte `from` that starts at a word
/// boundary. Returns the byte offset after it.
fn find_at_boundary(text: &str, piece: &str, from: usize) -> Option<usize> {
    let mut start = from;
    while let Some(found) = text.get(start..)?.find(piece) {
        let at = start + found;
        if at_boundary(text, at) {
            return Some(at + piece.len());
        }
        start = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// orderless-prefixes: the component is split where words end (`sw-b` is `sw`, `-b`) and the
/// pieces must occur in order, each starting at a word boundary.
fn matches_prefixes(candidate: &str, component: &str) -> bool {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut previous_is_word = false;
    for (at, c) in component.char_indices() {
        if previous_is_word && !is_word(c) {
            pieces.push(&component[start..at]);
            start = at;
        }
        previous_is_word = is_word(c);
    }
    pieces.push(&component[start..]);
    if pieces.len() < 2 {
        return false;
    }
    let mut from = 0;
    pieces
        .iter()
        .all(|piece| match find_at_boundary(candidate, piece, from) {
            Some(end) => {
                from = end;
                true
            }
            None => false,
        })
}

/// orderless-initialism: the characters of the component occur in order, each at a word
/// boundary (`eec` matches `execute-extended-command`).
fn matches_initialism(candidate: &str, component: &str) -> bool {
    if component.chars().count() < 2 {
        return false;
    }
    let mut from = 0;
    component.chars().all(|c| {
        let mut buffer = [0; 4];
        match find_at_boundary(candidate, c.encode_utf8(&mut buffer), from) {
            Some(end) => {
                from = end;
                true
            }
            None => false,
        }
    })
}

/// Whether a (folded) component matches a (folded) candidate in one of the orderless ways.
pub fn component_matches(candidate: &str, component: &str) -> bool {
    candidate.contains(component)
        || matches_prefixes(candidate, component)
        || matches_initialism(candidate, component)
}

/// Whether the characters of `component` occur in `candidate` in order.
fn is_subsequence(candidate: &str, component: &str) -> bool {
    if candidate.is_ascii() && component.is_ascii() {
        let mut rest = candidate.as_bytes();
        for b in component.bytes() {
            match rest.iter().position(|c| *c == b) {
                Some(at) => rest = &rest[at + 1..],
                None => return false,
            }
        }
        return true;
    }
    let mut rest = candidate.chars();
    component.chars().all(|c| rest.any(|d| d == c))
}

// ----- scoring ---------------------------------------------------------------------------------

// fzf's constants (algo.go).
const SCORE_MATCH: i32 = 16;
const GAP_START: i32 = -3;
const GAP_EXTENSION: i32 = -1;
const BONUS_BOUNDARY: i32 = SCORE_MATCH / 2;
const BONUS_BOUNDARY_WHITE: i32 = BONUS_BOUNDARY + 2;
const BONUS_BOUNDARY_DELIMITER: i32 = BONUS_BOUNDARY + 1;
const BONUS_NON_WORD: i32 = SCORE_MATCH / 2;
const BONUS_NUMBER: i32 = BONUS_BOUNDARY + GAP_EXTENSION;
const BONUS_CONSECUTIVE: i32 = -(GAP_START + GAP_EXTENSION);
const BONUS_FIRST_CHAR_MULTIPLIER: i32 = 2;
/// Text beyond this many characters is not scored (it still matches).
const SCORED_CHARS: usize = 1024;
const NONE: i32 = i32::MIN / 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    White,
    Delimiter,
    NonWord,
    Letter,
    Number,
}

fn class(c: char) -> Class {
    if c.is_alphabetic() {
        Class::Letter
    } else if c.is_numeric() {
        Class::Number
    } else if c.is_whitespace() {
        Class::White
    } else if matches!(c, '/' | ',' | ':' | ';' | '|' | '.' | '-' | '_') {
        Class::Delimiter
    } else {
        Class::NonWord
    }
}

/// The bonus of matching a character of class `now` after one of class `before`.
fn bonus(before: Class, now: Class) -> i32 {
    match now {
        Class::Letter | Class::Number => match before {
            Class::White => BONUS_BOUNDARY_WHITE,
            Class::Delimiter => BONUS_BOUNDARY_DELIMITER,
            Class::NonWord => BONUS_BOUNDARY,
            Class::Letter if now == Class::Number => BONUS_NUMBER,
            _ => 0,
        },
        Class::White => BONUS_BOUNDARY_WHITE,
        Class::Delimiter | Class::NonWord => BONUS_NON_WORD,
    }
}

fn class_of_byte(b: u8) -> Class {
    match b {
        b'a'..=b'z' | b'A'..=b'Z' => Class::Letter,
        b'0'..=b'9' => Class::Number,
        b' ' | b'\t' | b'\n' | b'\r' => Class::White,
        b'/' | b',' | b':' | b';' | b'|' | b'.' | b'-' | b'_' => Class::Delimiter,
        _ => Class::NonWord,
    }
}

/// Buffers kept between the candidates of one list, so that scoring allocates nothing per
/// candidate.
#[derive(Default)]
struct Scratch {
    text: Vec<char>,
    pattern: Vec<char>,
    bonus: Vec<i32>,
    best: Vec<i32>,
    run: Vec<i32>,
    next_best: Vec<i32>,
    next_run: Vec<i32>,
}

impl Scratch {
    /// The best alignment of `pattern` in `text` (both folded), as fzf's second algorithm
    /// finds it: every pattern character at a place, each scoring [`SCORE_MATCH`] plus the
    /// bonus of its place (doubled for the first), a run of consecutive characters keeping
    /// at least the bonus its first had, a gap costing [`GAP_START`] and
    /// [`GAP_EXTENSION`] per further character. `None` if `pattern` is not a subsequence.
    fn score(&mut self, text: &str, pattern: &str) -> Option<i32> {
        if pattern.is_empty() {
            return Some(0);
        }
        if text.is_ascii() && pattern.is_ascii() {
            let text = &text.as_bytes()[..text.len().min(SCORED_CHARS)];
            return self.align(text, pattern.as_bytes(), class_of_byte);
        }
        let mut chars = std::mem::take(&mut self.text);
        let mut pat = std::mem::take(&mut self.pattern);
        chars.clear();
        chars.extend(text.chars().take(SCORED_CHARS));
        pat.clear();
        pat.extend(pattern.chars());
        let score = self.align(&chars, &pat, class);
        self.text = chars;
        self.pattern = pat;
        score.or_else(|| (text.chars().count() > SCORED_CHARS).then_some(0))
    }

    #[allow(clippy::needless_range_loop)] // Rows above and below are read at `j - 1`, `j - 2`.
    fn align<T: Copy + PartialEq>(
        &mut self,
        text: &[T],
        pattern: &[T],
        class: fn(T) -> Class,
    ) -> Option<i32> {
        let m = pattern.len();
        // Only the part from the first place of the first character to the last of the
        // last can hold the match.
        let first = text.iter().position(|c| *c == pattern[0])?;
        let last = text.iter().rposition(|c| *c == pattern[m - 1])?;
        if last < first || last - first + 1 < m {
            return None;
        }
        let window = &text[first..=last];
        let n = window.len();
        let mut before = match first {
            0 => Class::White,
            at => class(text[at - 1]),
        };
        if m == 1 {
            let mut best = NONE;
            for c in window {
                let now = class(*c);
                if *c == pattern[0] {
                    best = best.max(bonus(before, now));
                }
                before = now;
            }
            return Some(SCORE_MATCH + best * BONUS_FIRST_CHAR_MULTIPLIER);
        }
        self.bonus.clear();
        for c in window {
            let now = class(*c);
            self.bonus.push(bonus(before, now));
            before = now;
        }
        for row in [
            &mut self.best,
            &mut self.run,
            &mut self.next_best,
            &mut self.next_run,
        ] {
            row.clear();
            row.resize(n, NONE);
        }
        // Row 0: the first character.
        for j in 0..=(n - m) {
            if window[j] == pattern[0] {
                let b = self.bonus[j];
                self.best[j] = SCORE_MATCH + b * BONUS_FIRST_CHAR_MULTIPLIER;
                self.run[j] = b;
            }
        }
        for (i, p) in pattern.iter().enumerate().skip(1) {
            let mut any = false;
            // The best of the row above ending two or more places back, less the gap.
            let mut gapped = NONE;
            let (from, to) = (i, n - m + i);
            self.next_best[from - 1] = NONE;
            for j in from..=to {
                if j >= 2 && self.best[j - 2] > NONE {
                    gapped = gapped.max(self.best[j - 2] + GAP_START);
                }
                let mut score = NONE;
                let mut run = 0;
                if window[j] == *p {
                    let b = self.bonus[j];
                    run = b;
                    if gapped > NONE {
                        score = gapped + SCORE_MATCH + b;
                    }
                    let previous = self.best[j - 1];
                    if previous > NONE {
                        let first = self.run[j - 1];
                        let (kept, run_bonus) = if b >= BONUS_BOUNDARY && b > first {
                            (b, b)
                        } else {
                            (b.max(first).max(BONUS_CONSECUTIVE), first)
                        };
                        let consecutive = previous + SCORE_MATCH + kept;
                        if consecutive >= score {
                            score = consecutive;
                            run = run_bonus;
                        }
                    }
                    any |= score > NONE;
                }
                self.next_best[j] = score;
                self.next_run[j] = run;
                if gapped > NONE {
                    gapped += GAP_EXTENSION;
                }
            }
            if !any {
                return None;
            }
            std::mem::swap(&mut self.best, &mut self.next_best);
            std::mem::swap(&mut self.run, &mut self.next_run);
        }
        let best = self.best[(m - 1)..n].iter().copied().max().unwrap_or(NONE);
        (best > NONE).then_some(best)
    }
}

struct Component {
    text: String,
}

/// The input of a list, ready to match candidates against.
pub struct Matcher {
    input: String,
    components: Vec<Component>,
    flex: bool,
    scratch: Scratch,
}

impl Matcher {
    /// A matcher for `input`, with flex matching.
    pub fn new(input: &str) -> Matcher {
        let input = fold(input.trim());
        let components = input
            .split_whitespace()
            .map(|c| Component { text: c.to_owned() })
            .collect();
        Matcher {
            input,
            components,
            flex: true,
            scratch: Scratch::default(),
        }
    }

    /// Without flex: only the orderless ways match.
    pub fn without_flex(mut self) -> Matcher {
        self.flex = false;
        self
    }

    /// Whether the input has nothing to match: every candidate does.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// How `folded` (a candidate in lower case) matches, if it does.
    pub fn matches(&mut self, folded: &str) -> Option<Scored> {
        if self.components.is_empty() {
            return Some(Scored {
                tier: Tier::Orderless,
                score: 0,
            });
        }
        let mut tier = if folded == self.input {
            Tier::Exact
        } else if folded.starts_with(&self.input) {
            Tier::Prefix
        } else {
            Tier::Orderless
        };
        let mut total = 0;
        for component in &self.components {
            // Every way of matching needs the characters in order: most candidates stop here.
            if !is_subsequence(folded, &component.text) {
                return None;
            }
            if tier == Tier::Orderless && !component_matches(folded, &component.text) {
                if !self.flex {
                    return None;
                }
                tier = Tier::Flex;
            }
            total += self.scratch.score(folded, &component.text).unwrap_or(0);
        }
        Some(Scored { tier, score: total })
    }
}

/// How the matches of a list are ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// By tier, then use, then score, then length, then the source's order.
    #[default]
    Best,
    /// By tier, then use, then the source's order: a list whose order means something.
    /// Only a prompt that has a list of picks (decision 0200) is given places to sort by.
    Source,
}

/// A match, with what it is sorted by.
#[derive(Debug, Clone, Copy)]
pub struct Ranked {
    pub index: usize,
    pub tier: Tier,
    /// Place among the owner's picks; `u32::MAX` for one never picked.
    pub used: u32,
    pub score: i32,
    /// The candidate's length in characters: the shorter wins a tie.
    pub len: usize,
}

impl Ranked {
    /// The order of [`Order::Best`].
    pub fn best_first(&self, other: &Ranked) -> Ordering {
        self.tier
            .cmp(&other.tier)
            .then(self.used.cmp(&other.used))
            .then(other.score.cmp(&self.score))
            .then(self.len.cmp(&other.len))
            .then(self.index.cmp(&other.index))
    }

    /// A key that sorts as [`Ranked::best_first`] (or as [`Ranked::in_order`]) does.
    pub fn key(&self, order: Order) -> u128 {
        let index = u128::from(u32::try_from(self.index).unwrap_or(u32::MAX));
        let tier = (self.tier as u128) << 120;
        let used = u128::from(self.used) << 88;
        if order == Order::Source {
            return tier | used | index;
        }
        let score = u128::from((i64::from(i32::MAX) - i64::from(self.score)) as u32) << 56;
        let len = (self.len.min(0xff_ffff) as u128) << 32;
        tier | used | score | len | index
    }

    /// The order of [`Order::Source`].
    pub fn in_order(&self, other: &Ranked) -> Ordering {
        self.tier
            .cmp(&other.tier)
            .then(self.used.cmp(&other.used))
            .then(self.index.cmp(&other.index))
    }
}

/// The candidates (`folded`, in lower case) that match `input`, as indices, best first.
/// `used` gives each candidate's place among the owner's picks (`u32::MAX` if never picked),
/// or is empty when the list remembers none. With an empty input every candidate is
/// returned, those picked first, in either order.
pub fn rank(folded: &[String], input: &str, used: &[u32], order: Order) -> Vec<usize> {
    let used_of = |i: usize| used.get(i).copied().unwrap_or(u32::MAX);
    let matcher = Matcher::new(input);
    if matcher.is_empty() {
        let mut all: Vec<usize> = (0..folded.len()).collect();
        if !used.is_empty() {
            all.sort_by_key(|i| used_of(*i));
        }
        return all;
    }
    crate::work::count(|work| work.candidates_matched += folded.len() as u64);
    let input = matcher.input.clone();
    let flex = matcher.flex;
    let match_part = |from: usize, part: &[String]| -> Vec<u128> {
        let mut matcher = Matcher::new(&input);
        matcher.flex = flex;
        part.iter()
            .enumerate()
            .filter_map(|(at, text)| {
                let index = from + at;
                let scored = matcher.matches(text)?;
                let ranked = Ranked {
                    index,
                    tier: scored.tier,
                    used: used_of(index),
                    score: scored.score,
                    len: text.chars().count(),
                };
                Some(ranked.key(order))
            })
            .collect()
    };
    // A long list is matched in parts on a few threads.
    let threads = match folded.len() / PART {
        0 | 1 => 1,
        parts => parts.min(
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(MAX_THREADS),
        ),
    };
    let mut keys: Vec<u128> = if threads == 1 {
        match_part(0, folded)
    } else {
        let size = folded.len().div_ceil(threads);
        std::thread::scope(|scope| {
            let parts: Vec<_> = folded
                .chunks(size)
                .enumerate()
                .map(|(i, part)| {
                    let match_part = &match_part;
                    scope.spawn(move || match_part(i * size, part))
                })
                .collect();
            parts
                .into_iter()
                .flat_map(|part| part.join().unwrap_or_default())
                .collect()
        })
    };
    keys.sort_unstable();
    keys.into_iter().map(|key| key as u32 as usize).collect()
}

/// A list longer than this is matched on more than one thread.
const PART: usize = 8192;
/// At most this many threads match one list.
const MAX_THREADS: usize = 4;

/// [`rank`] for texts not yet folded, such as a completion popup's labels.
pub fn rank_texts<S: AsRef<str>>(
    texts: &[S],
    input: &str,
    used: &[u32],
    order: Order,
) -> Vec<usize> {
    let folded: Vec<String> = texts.iter().map(|t| fold(t.as_ref())).collect();
    rank(&folded, input, used, order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(candidates: &[&str], input: &str) -> Vec<String> {
        rank_texts(candidates, input, &[], Order::Best)
            .into_iter()
            .map(|i| candidates[i].to_owned())
            .collect()
    }

    fn tier(candidate: &str, input: &str) -> Option<Tier> {
        Matcher::new(input)
            .matches(&fold(candidate))
            .map(|s| s.tier)
    }

    // spec: input/minibuffer#R98
    #[test]
    fn a_composed_input_matches_a_decomposed_name() {
        // A file name macOS stored decomposed, typed composed, and the other way round.
        assert_eq!(tier("cafe\u{301}.txt", "caf\u{e9}.txt"), Some(Tier::Exact));
        assert_eq!(tier("caf\u{e9}-notes", "cafe\u{301}"), Some(Tier::Prefix));
        assert_eq!(tier("Cafe\u{301}", "caf\u{e9}"), Some(Tier::Exact));
    }

    // spec: input/minibuffer#R11
    #[test]
    fn flex_matches_characters_in_order_anywhere() {
        assert_eq!(tier("find-file", "fndfl"), Some(Tier::Flex));
        assert_eq!(tier("helia-notes-new", "hlnn"), Some(Tier::Flex));
        assert_eq!(tier("find-file", "fnfe"), Some(Tier::Flex));
        assert_eq!(tier("find-file", "lff"), None, "out of order");
        assert_eq!(tier("find-file", "ff"), Some(Tier::Orderless), "initialism");
        assert_eq!(tier("find-file", "find"), Some(Tier::Prefix));
        assert_eq!(tier("Find-File", "find-file"), Some(Tier::Exact));
        assert_eq!(tier("find-file", "file"), Some(Tier::Orderless));
        assert_eq!(tier("naïve café", "nvcf"), Some(Tier::Flex));
        let mut strict = Matcher::new("fndfl").without_flex();
        assert_eq!(strict.matches("find-file"), None);
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn exact_prefix_and_orderless_matches_rank_above_flex_ones() {
        let list = [
            "fix-indentation-of-a-long-line",
            "find-file",
            "fill",
            "file-find",
        ];
        // `fil`: prefix `fill`, then `file-find` (prefix too), then the substring ones,
        // then flex.
        assert_eq!(
            ranked(&list, "fil"),
            [
                "fill",
                "file-find",
                "find-file",
                "fix-indentation-of-a-long-line"
            ]
        );
        assert_eq!(
            ranked(&list, "fill"),
            ["fill", "fix-indentation-of-a-long-line"],
            "a flex match comes last"
        );
        assert_eq!(
            ranked(&list, "fndfl"),
            ["find-file", "fix-indentation-of-a-long-line"],
            "the better flex match first"
        );
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn runs_and_word_starts_score_higher_and_gaps_cost() {
        let score = |text: &str, input: &str| Matcher::new(input).matches(text).unwrap().score;
        // At the start of a word beats inside one.
        assert!(score("foo-bar", "bar") > score("foobar", "bar"));
        // A run beats the same characters spread out.
        assert!(score("xabcx", "abc") > score("xaxbxcx", "abc"));
        // A small gap costs less than a large one.
        assert!(score("a-b", "ab") > score("a----b", "ab"));
        // The start of the candidate scores more than a later word start.
        assert!(score("file-x", "file") > score("x-file", "file"));
        // Word starts beat letters inside words for a flex match.
        assert!(score("find-file", "ff") > score("offer", "ff"));
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn shorter_candidates_win_ties() {
        assert_eq!(
            ranked(&["xx-undo-tree", "xx-undo", "xx-undo-it"], "undo"),
            ["xx-undo", "xx-undo-it", "xx-undo-tree"]
        );
    }

    // spec: input/minibuffer#R13
    // spec: input/minibuffer#R12
    #[test]
    fn ties_go_to_the_candidate_with_fewer_characters_not_bytes() {
        // Equal scores: `ééundo` has 6 characters in 8 bytes, `abcundo` 7 in 7.
        assert_eq!(
            ranked(&["abcundo", "ééundo"], "undo"),
            ["ééundo", "abcundo"]
        );
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn use_comes_after_the_tier_and_before_the_score() {
        let list = ["undo", "undo-tree", "redo", "xundox"];
        // `undo-tree` was picked most recently, then `xundox`.
        let used = [u32::MAX, 0, u32::MAX, 1];
        let order = |input: &str| -> Vec<&str> {
            rank_texts(&list, input, &used, Order::Best)
                .into_iter()
                .map(|i| list[i])
                .collect()
        };
        assert_eq!(order(""), ["undo-tree", "xundox", "undo", "redo"]);
        // `undo` is exact, `undo-tree` a prefix; then the picked `xundox` before nothing.
        assert_eq!(order("undo"), ["undo", "undo-tree", "xundox"]);
        assert_eq!(order("do"), ["undo-tree", "xundox", "undo", "redo"]);
    }

    // spec: input/minibuffer#R12, input/minibuffer#R13
    #[test]
    fn a_list_in_source_order_keeps_it_within_a_tier() {
        let list = ["b-undo-x", "undo-a", "a-undo"];
        let order = |input: &str| -> Vec<&str> {
            rank_texts(&list, input, &[0, 1, 2], Order::Source)
                .into_iter()
                .map(|i| list[i])
                .collect()
        };
        assert_eq!(order(""), list);
        assert_eq!(order("undo"), ["undo-a", "b-undo-x", "a-undo"]);
        assert_eq!(order("bdx"), ["b-undo-x"], "flex still matches");
    }

    // spec: input/minibuffer#R13
    #[test]
    fn a_list_in_source_order_puts_its_picks_first_then_keeps_its_order() {
        let list = ["b-undo-x", "undo-a", "a-undo", "c-undo"];
        let never = u32::MAX;
        let order = |input: &str| -> Vec<&str> {
            rank_texts(&list, input, &[never, never, 0, never], Order::Source)
                .into_iter()
                .map(|i| list[i])
                .collect()
        };
        assert_eq!(order(""), ["a-undo", "b-undo-x", "undo-a", "c-undo"]);
        // The tier first, then the pick, then the list's order (not the score).
        assert_eq!(order("undo"), ["undo-a", "a-undo", "b-undo-x", "c-undo"]);
    }

    /// Not a test of behaviour: how long ranking takes, printed (`just test-timing`, or
    /// `cargo test -p edom-core --lib -- --ignored --nocapture filtering_fifty`).
    #[test]
    #[ignore = "a measurement, not a check: run by just test-timing"]
    fn filtering_fifty_thousand_file_names_is_quick() {
        let names = file_names(50_000);
        let folded: Vec<String> = names.iter().map(|n| fold(n)).collect();
        for input in ["fndfl", "src", "main.rs", "e", "core mini", "zzzq"] {
            let mut times = Vec::new();
            let mut found = 0;
            for _ in 0..7 {
                let start = std::time::Instant::now();
                found = rank(&folded, input, &[], Order::Best).len();
                times.push(start.elapsed());
            }
            times.sort();
            println!(
                "{input:>10}: {found} matches, median {:?}, fastest {:?}",
                times[3], times[0]
            );
        }
    }

    /// `n` made-up paths that look like a project's.
    pub(crate) fn file_names(n: usize) -> Vec<String> {
        let dirs = [
            "core/src",
            "engine/src/view",
            "packages/helia/src",
            "lisp/elisp-lite",
            "third_party/dash",
            "docs/design/decisions",
            "tests/integration/tests",
        ];
        let words = [
            "minibuffer",
            "find",
            "file",
            "popup",
            "rank",
            "history",
            "window",
            "layout",
            "parse",
            "render",
            "theme",
            "notes",
            "index",
            "keymap",
            "undo",
            "tree",
        ];
        let exts = ["rs", "rkt", "md", "el", "toml"];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        (0..n)
            .map(|i| {
                let dir = dirs[next() as usize % dirs.len()];
                let a = words[next() as usize % words.len()];
                let b = words[next() as usize % words.len()];
                let ext = exts[next() as usize % exts.len()];
                format!("{dir}/{a}_{b}_{i}.{ext}")
            })
            .collect()
    }
}
