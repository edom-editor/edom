//! Searching a buffer's text, and scrolling by screenfuls.
//!
//! Search is literal and wraps around. It ignores case unless the pattern has an upper-case
//! letter. It runs on the buffer's text, which for a rendered page is the page's projection,
//! so the same commands search a page.
//!
//! A search reads the rope where it is, from the place it starts, and stops at the first
//! match; it copies nothing. It still looks at every byte between the start and the match,
//! so a search that fails or wraps reads the whole text once or twice.
//!
//! The scroll commands are for hosts without evil (evil has its own): they move the view by
//! a screenful and point with it. In a rendered page they only ask the host to scroll; the
//! host brings point back into view.

use edom_protocol::{BufferId, Effect, Value, WireError};
use ropey::Rope;

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::here;
use crate::minibuffer::{Prompt, PromptAction, BAD_INPUT};

/// Error kind for a search that finds nothing.
pub const SEARCH_FAILED: &str = "search-failed";

/// The last search: what was looked for and in which direction.
#[derive(Debug, Clone, Default)]
pub(crate) struct SearchState {
    last: Option<(String, bool)>,
    /// The principal the last search was made for (`None`: the owner): `@/` types only the
    /// owner's own (spec/input/kmacro.md#R122).
    last_by: Option<String>,
    /// Where the last search landed and which match that was, for the mode line.
    landed: Option<Landed>,
}

/// A search that found something: in which buffer, at which revision of its text, where.
#[derive(Debug, Clone)]
struct Landed {
    buffer: BufferId,
    rev: u64,
    at: usize,
    status: SearchStatus,
}

/// At most this many matches are counted for the mode line; more are shown as `1000+`.
pub const SEARCH_COUNT_MAX: usize = 1000;

/// Matches are counted for the mode line in a text of at most this many characters.
/// Counting reads the whole text, which a search that finds something near point does not;
/// in a larger text (a long page) the mode line shows the pattern alone.
pub const SEARCH_COUNT_TEXT_MAX: usize = 200_000;

/// Which match of the last search point is on, as the mode line shows it (`/query 3/11`),
/// in the manner of anzu.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchStatus {
    pub pattern: String,
    /// The match point is on, counting from 1.
    pub index: usize,
    /// How many matches the text has, up to [`SEARCH_COUNT_MAX`].
    pub total: usize,
    /// There are more than [`SEARCH_COUNT_MAX`].
    pub more: bool,
    /// The matches were counted: the text is at most [`SEARCH_COUNT_TEXT_MAX`] long.
    /// Otherwise `index` and `total` are 0.
    pub counted: bool,
}

/// Which of the matches of `needle` in `hay` starts at `at`, and how many there are, up to
/// [`SEARCH_COUNT_MAX`]. One read of the text, as a failed search costs.
fn count_matches(
    hay: &Rope,
    needle: &[char],
    at: usize,
    ignore_case: bool,
) -> (usize, usize, bool) {
    let (mut index, mut total, mut from) = (0, 0, 0);
    while let Some(found) = find(hay, needle, from, true, ignore_case) {
        if total == SEARCH_COUNT_MAX {
            return (index, total, true);
        }
        total += 1;
        if found <= at {
            index = total;
        }
        from = found + 1;
    }
    (index, total, false)
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Where `needle` occurs in `hay`, without wrapping: going `forward`, the first occurrence
/// that starts at or after character `from`; going backward, the last one that starts at
/// or before it. With `ignore_case` the text is compared folded and `needle` must be folded
/// already.
///
/// The text is read chunk by chunk as bytes. Only a byte that can begin a match (the
/// pattern's first character in either case, or the start of a character outside ASCII,
/// which may fold to anything) is looked at more closely.
fn find(
    hay: &Rope,
    needle: &[char],
    from: usize,
    forward: bool,
    ignore_case: bool,
) -> Option<usize> {
    let len = hay.len_chars();
    if needle.is_empty() || needle.len() > len {
        return None;
    }
    let last = len - needle.len();
    // The starts to try, first to last.
    let (low, high) = if forward {
        (from, last)
    } else {
        (0, from.min(last))
    };
    if low > high {
        return None;
    }
    let fold_if = |c: char| if ignore_case { fold(c) } else { c };

    // Which bytes can begin a match.
    let mut begins = [false; 256];
    let mut first = [0u8; 4];
    let first = needle[0].encode_utf8(&mut first).as_bytes()[0];
    begins[usize::from(first)] = true;
    if ignore_case {
        begins[usize::from(first.to_ascii_uppercase())] = true;
        for lead in &mut begins[0xC0..] {
            *lead = true;
        }
    }

    let (chunks, chunk_byte, _, _) = hay.chunks_at_char(low);
    // Where in the first chunk the character `low` starts.
    let mut skip = hay.char_to_byte(low) - chunk_byte;
    // The index of the character that starts at the byte looked at.
    let mut at = low;
    let mut found = None;
    let mut read = 0;
    'chunks: for chunk in chunks {
        let bytes = &chunk.as_bytes()[skip..];
        read += bytes.len();
        for (offset, byte) in bytes.iter().enumerate() {
            // A continuation byte is inside a character that has been counted.
            if byte & 0xC0 == 0x80 {
                continue;
            }
            if at > high {
                break 'chunks;
            }
            if begins[usize::from(*byte)] {
                // Compare in the chunk, and in the rope from where the chunk ends.
                let mut here = chunk[skip + offset..].chars();
                let mut matched = 0;
                let all = loop {
                    let Some(want) = needle.get(matched) else {
                        break true;
                    };
                    match here.next() {
                        Some(c) if fold_if(c) == *want => matched += 1,
                        Some(_) => break false,
                        None => {
                            break hay
                                .chars_at(at + matched)
                                .map(fold_if)
                                .take(needle.len() - matched)
                                .eq(needle[matched..].iter().copied());
                        }
                    }
                };
                if all {
                    found = Some(at);
                    if forward {
                        break 'chunks;
                    }
                }
            }
            at += 1;
        }
        skip = 0;
    }
    crate::work::count(|work| work.chars_searched += read as u64);
    found
}

impl Editor {
    /// Find the next occurrence of `pattern` after point in `buffer` (the previous one
    /// before point if `forward` is false), wrapping around, and move point to its start.
    /// Returns where it is, or `None` if the text does not contain the pattern. The pattern
    /// is remembered for [`Editor::search_again`].
    pub fn search(
        &mut self,
        buffer: BufferId,
        pattern: &str,
        forward: bool,
    ) -> Result<Option<usize>, WireError> {
        if pattern.is_empty() {
            return Err(WireError::new(BAD_INPUT, "Nothing to search for"));
        }
        // A pattern a password manager's item was put into is not kept for `n`
        // (spec/input/minibuffer.md#R99).
        if !self.minibuffer.accepted_pasted_secret {
            self.search.last = Some((pattern.to_owned(), forward));
            self.search.last_by = self.principal().guarded_name();
        }
        let leaf = self.buf(buffer)?;
        let point = leaf.point();
        let ignore_case = !pattern.chars().any(char::is_uppercase);
        let fold_if = |c: char| if ignore_case { fold(c) } else { c };
        let hay = leaf.rope();
        let needle: Vec<char> = pattern.chars().map(fold_if).collect();
        let find = |from: usize, forward: bool| find(hay, &needle, from, forward, ignore_case);
        let (found, wrapped) = if forward {
            match find(point + 1, true) {
                Some(at) => (Some(at), false),
                None => (find(0, true), true),
            }
        } else {
            match point.checked_sub(1).and_then(|from| find(from, false)) {
                Some(at) => (Some(at), false),
                None => (find(hay.len_chars(), false), true),
            }
        };
        let landed = found.map(|at| {
            let counted = hay.len_chars() <= SEARCH_COUNT_TEXT_MAX;
            let (index, total, more) = match counted {
                true => count_matches(hay, &needle, at, ignore_case),
                false => (0, 0, false),
            };
            Landed {
                buffer,
                rev: leaf.rev(),
                at,
                status: SearchStatus {
                    pattern: pattern.to_owned(),
                    index,
                    total,
                    more,
                    counted,
                },
            }
        });
        if let Some(at) = found {
            // A search is a jump (`C-o` comes back).
            if at != point && buffer == self.current_buffer() {
                self.evil_push_jump();
            }
            self.set_point(buffer, at)?;
            if wrapped {
                self.set_message(if forward {
                    "Search wrapped to the beginning"
                } else {
                    "Search wrapped to the end"
                });
            }
        }
        // The revision after point moved: moving point may be a step of its own.
        self.search.landed = landed.map(|landed| Landed {
            rev: self.buffer(buffer).map_or(landed.rev, crate::Buffer::rev),
            ..landed
        });
        Ok(found)
    }

    /// Repeat the last search in its direction, or against it with `reverse`.
    pub fn search_again(
        &mut self,
        buffer: BufferId,
        reverse: bool,
    ) -> Result<Option<usize>, WireError> {
        let Some((pattern, forward)) = self.search.last.clone() else {
            return Err(WireError::new(SEARCH_FAILED, "No previous search"));
        };
        let found = self.search(buffer, &pattern, forward != reverse)?;
        // The direction of the search that was repeated stays the direction.
        self.search.last = Some((pattern, forward));
        Ok(found)
    }

    /// Which match of the last search `point` is on in `buffer`: while point stays where
    /// the search left it and the text is as it was. Kept when the search ran, so asking
    /// costs a comparison.
    pub fn search_status(&self, buffer: BufferId, point: usize) -> Option<&SearchStatus> {
        let landed = self.search.landed.as_ref()?;
        let rev = self.buffer(buffer)?.rev();
        (landed.buffer == buffer && landed.at == point && landed.rev == rev)
            .then_some(&landed.status)
    }

    /// Stop showing which match of the last search point is on (`:nohlsearch`).
    pub(crate) fn search_forget_landed(&mut self) {
        self.search.landed = None;
    }

    /// Whom the last search was made for: `None` for the owner.
    pub(crate) fn last_search_by(&self) -> Option<&str> {
        self.search.last_by.as_deref()
    }

    /// The pattern of the last search.
    pub fn last_search(&self) -> Option<&str> {
        self.search
            .last
            .as_ref()
            .map(|(pattern, _)| pattern.as_str())
    }
}

fn found_or_error(pattern: &str, found: Option<usize>) -> Result<(), WireError> {
    match found {
        Some(_) => Ok(()),
        None => Err(WireError::new(
            SEARCH_FAILED,
            format!("Search failed: {pattern}"),
        )),
    }
}

fn run_search(ed: &mut Editor, inv: &Invocation, forward: bool) -> Result<(), WireError> {
    match inv.args.first() {
        Some(Value::Str(pattern)) => {
            let found = ed.search(inv.buffer, pattern, forward)?;
            found_or_error(pattern, found)
        }
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
        None => ed.prompt(Prompt::new(
            if forward {
                "Search: "
            } else {
                "Search backward: "
            },
            PromptAction::Command(inv.command.clone()),
        )),
    }
}

fn repeat_search(ed: &mut Editor, inv: &Invocation, reverse: bool) -> Result<(), WireError> {
    let times = inv.prefix_arg.unwrap_or(1).max(1);
    for _ in 0..times {
        let found = ed.search_again(inv.buffer, reverse)?;
        let pattern = ed.last_search().unwrap_or("").to_owned();
        found_or_error(&pattern, found)?;
    }
    Ok(())
}

/// Move the view by `lines` (down if positive) and point with it. A rendered page only has
/// its view moved: its lines are not the buffer's lines.
pub(crate) fn scroll_by(ed: &mut Editor, buffer: BufferId, lines: i64) -> Result<(), WireError> {
    ed.request_scroll(lines);
    if ed.is_rendered(buffer) {
        return Ok(());
    }
    if let Some(width) = ed.wrap_width(buffer) {
        // In visual-line-mode the view moved by rows; point moves as many.
        let leaf = ed.buf(buffer)?;
        let moved = crate::wrap::screen_vertical(leaf, width, leaf.point(), lines, None);
        return match moved {
            Some((pos, _)) => ed.set_point(buffer, pos),
            None => Ok(()),
        };
    }
    let leaf = ed.buf(buffer)?;
    let line = leaf.line_of(leaf.point());
    let column = leaf.point() - leaf.line_start(line);
    let target = (line as i64)
        .saturating_add(lines)
        .clamp(0, leaf.len_lines() as i64 - 1) as usize;
    let pos = (leaf.line_start(target) + column).min(leaf.line_end(target));
    ed.set_point(buffer, pos)
}

fn screenful(ed: &Editor, inv: &Invocation) -> i64 {
    match inv.prefix_arg {
        Some(lines) => lines,
        None => (ed.selected_window_lines() as i64 - 2).max(1),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::Local;
    ed.define_command(
        Command::new(
            "search-forward",
            Local,
            "Read a string in the minibuffer and move to its next occurrence after point, \
             wrapping around. Case is ignored unless the string has an upper-case letter. In a \
             page it searches the page's text.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-s")])
        .run(|ed, inv| run_search(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "search-backward",
            Local,
            "Read a string in the minibuffer and move to its previous occurrence before point, \
             wrapping around.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-r")])
        .run(|ed, inv| run_search(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "search-next",
            Local,
            "Repeat the last search in its direction. With a count, that many times.",
            here!(),
        )
        .run(|ed, inv| repeat_search(ed, inv, false)),
    );
    ed.define_command(
        Command::new(
            "search-previous",
            Local,
            "Repeat the last search in the opposite direction. With a count, that many times.",
            here!(),
        )
        .run(|ed, inv| repeat_search(ed, inv, true)),
    );
    ed.define_command(
        Command::new(
            "scroll-up-command",
            Local,
            "Scroll the view forward by a screenful, or by the prefix argument in lines.",
            here!(),
        )
        .keys(&[
            (GLOBAL_LAYER, "C-v"),
            (GLOBAL_LAYER, "<next>"),
            (crate::focus::PAGE_EMACS_LAYER, "SPC"),
        ])
        .run(|ed, inv| {
            let lines = screenful(ed, inv);
            scroll_by(ed, inv.buffer, lines)
        }),
    );
    ed.define_command(
        Command::new(
            "scroll-down-command",
            Local,
            "Scroll the view backward by a screenful, or by the prefix argument in lines.",
            here!(),
        )
        .keys(&[
            (GLOBAL_LAYER, "M-v"),
            (GLOBAL_LAYER, "<prior>"),
            (crate::focus::PAGE_EMACS_LAYER, "DEL"),
            (crate::focus::PAGE_EMACS_LAYER, "S-SPC"),
        ])
        .run(|ed, inv| {
            let lines = screenful(ed, inv);
            scroll_by(ed, inv.buffer, -lines)
        }),
    );
}

/// Evil's keys for search: `/`, `?`, `n`, `N` in every state that takes motions. (`SPC s s`
/// is `search-lines`, as `consult-line` is in doom.)
pub(crate) fn bind_evil(ed: &mut Editor) {
    for (layer, key, command) in [
        (crate::evil::EVIL_MOTION_LAYER, "/", "search-forward"),
        (crate::evil::EVIL_MOTION_LAYER, "?", "search-backward"),
        (crate::evil::EVIL_MOTION_LAYER, "n", "search-next"),
        (crate::evil::EVIL_MOTION_LAYER, "N", "search-previous"),
    ] {
        ed.bind_key_str(layer, key, command)
            .expect("the evil layers are defined");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn find_goes_both_ways_without_wrapping() {
        let hay = Rope::from_str("abcabc");
        let needle = chars("bc");
        let find = |from, forward| find(&hay, &needle, from, forward, false);
        assert_eq!(find(0, true), Some(1));
        assert_eq!(find(1, true), Some(1));
        assert_eq!(find(2, true), Some(4));
        assert_eq!(find(5, true), None);
        assert_eq!(find(9, true), None);
        assert_eq!(find(6, false), Some(4));
        assert_eq!(find(4, false), Some(4));
        assert_eq!(find(3, false), Some(1));
        assert_eq!(find(0, false), None);
        assert_eq!(super::find(&hay, &[], 0, true, false), None);
        let short = Rope::from_str("bc");
        assert_eq!(super::find(&short, &chars("abcabc"), 0, true, false), None);
        assert_eq!(super::find(&short, &needle, 0, true, false), Some(0));
    }

    /// The reference: every start tried in turn on the folded characters.
    fn slow(hay: &str, needle: &[char], from: usize, forward: bool, ignore: bool) -> Option<usize> {
        let fold_if = |c: char| if ignore { fold(c) } else { c };
        let hay: Vec<char> = hay.chars().map(fold_if).collect();
        if needle.is_empty() || needle.len() > hay.len() {
            return None;
        }
        let last = hay.len() - needle.len();
        let matches = |at: usize| hay[at..at + needle.len()] == *needle;
        if forward {
            (from..=last).find(|at| matches(*at))
        } else {
            (0..=from.min(last)).rev().find(|at| matches(*at))
        }
    }

    #[test]
    fn find_agrees_with_trying_every_start() {
        // Long enough for several chunks of the rope, with characters of one to four
        // bytes, some that fold to ASCII (the Kelvin sign, the dotted capital I), and
        // matches that straddle chunks.
        let unit = "Alpha beta \u{212a}elvin \u{130}stanbul na\u{ef}ve \u{65e5}\u{672c}\u{8a9e} \
                    \u{1f600} aab aaab Beta\n";
        let text = unit.repeat(120);
        let hay = Rope::from_str(&text);
        assert!(hay.chunks().count() > 3);
        let len = hay.len_chars();
        let mut checked = 0;
        for pattern in [
            "beta",
            "Beta",
            "kelvin",
            "istanbul",
            "\u{ef}ve",
            "\u{672c}",
            "\u{1f600} a",
            "aab",
            "a",
            "\n",
            "ta\nal",
            "missing",
            "\u{212a}",
            "Alpha",
        ] {
            let ignore = !pattern.chars().any(char::is_uppercase);
            let needle: Vec<char> = pattern
                .chars()
                .map(|c| if ignore { fold(c) } else { c })
                .collect();
            for from in (0..len + 2).step_by(37).chain([len - 1, len, len + 1]) {
                for forward in [true, false] {
                    assert_eq!(
                        find(&hay, &needle, from, forward, ignore),
                        slow(&text, &needle, from, forward, ignore),
                        "{pattern:?} from {from}, forward {forward}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 4000, "{checked}");
    }
}
