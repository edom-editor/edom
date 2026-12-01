//! Characters by their Unicode names (decision 0087): `insert-char` (`C-x 8 RET`), the names
//! the input methods' popup shows beside their translations, and what marginalia's
//! annotator of characters is given. The names are the `unicode_names2` crate's, built into
//! edom (Unicode's current names; not the 1.0 names that `input_method::names` reads from
//! the system for the TeX method's rules).

use std::sync::OnceLock;

use edom_protocol::{Effect, TxnSource, Value, WireError};

use crate::command::Command;
use crate::editor::{Editor, GLOBAL_LAYER};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Category, Prompt, BAD_INPUT};

/// The Unicode name of `c` (`GREEK SMALL LETTER LAMDA`), if it has one.
pub fn char_name(c: char) -> Option<String> {
    unicode_names2::name(c).map(|name| name.to_string())
}

/// The character named `name`, as Unicode names it (any case).
pub fn char_named(name: &str) -> Option<char> {
    unicode_names2::character(name)
}

/// Every named character, by name, in code point order. Names made from the code point
/// itself (`CJK UNIFIED IDEOGRAPH-4E00`, `TANGUT IDEOGRAPH-17000`) are left out: there
/// are about a hundred thousand of them, and those characters are inserted by their code
/// (`C-x 8 RET 4e00`). Made once, the first time it is asked for.
pub fn named_chars() -> &'static [(String, char)] {
    static NAMES: OnceLock<Vec<(String, char)>> = OnceLock::new();
    NAMES.get_or_init(|| {
        (0..=0x10_FFFF_u32)
            .filter_map(char::from_u32)
            .filter_map(|c| {
                let name = char_name(c)?;
                let by_code = name.ends_with(&format!("-{:04X}", c as u32));
                (!by_code).then_some((name, c))
            })
            .collect()
    })
}

/// `s` without `prefix`, compared without case.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

/// What `insert-char` makes of its answer, as Emacs's `read-char-by-name` takes it: a
/// character's name (in any case), else its code in bare hex (`3bb`), else Lisp's read
/// syntax for a number (`#x3bb`, `#o1673`, `#b1110111011`, `#10r955`, the letters in any
/// case). edom also takes `U+03BB` and plain decimal after `#` (`#955`), which Emacs does
/// not; no name starts with `#` or `U+`, so the order does not matter.
pub fn read_char_by_name(answer: &str) -> Option<char> {
    let answer = answer.trim();
    let number = |digits: &str, radix: u32| u32::from_str_radix(digits, radix).ok();
    let code = if let Some(hex) =
        strip_prefix_ci(answer, "#x").or_else(|| strip_prefix_ci(answer, "u+"))
    {
        number(hex, 16)
    } else if let Some(octal) = strip_prefix_ci(answer, "#o") {
        number(octal, 8)
    } else if let Some(binary) = strip_prefix_ci(answer, "#b") {
        number(binary, 2)
    } else if let Some(rest) = answer.strip_prefix('#') {
        match rest.split_once(['r', 'R']) {
            // `#NNrDIGITS`: DIGITS in radix NN, 2 to 36.
            Some((radix, digits)) => radix
                .parse::<u32>()
                .ok()
                .filter(|radix| (2..=36).contains(radix))
                .and_then(|radix| number(digits, radix)),
            None => number(rest, 10),
        }
    } else {
        None
    };
    if let Some(code) = code {
        return char::from_u32(code);
    }
    char_named(answer).or_else(|| number(answer, 16).and_then(char::from_u32))
}

/// The most bytes a text made by repeating a character by a count may take: 64 MiB
/// (spec/core/text.md#R66). The count is untrusted (a prefix argument a guarded package or
/// remote control gives).
pub const MAX_REPEATED_BYTES: usize = 1 << 26;

/// `c` repeated `count` times, or `bad-input` `N characters are too many to insert`, before
/// anything is allocated, when that would take more than [`MAX_REPEATED_BYTES`].
pub(crate) fn repeated(c: char, count: usize) -> Result<String, WireError> {
    let fits = count
        .checked_mul(c.len_utf8())
        .is_some_and(|bytes| bytes <= MAX_REPEATED_BYTES);
    if !fits {
        return Err(too_many_to_insert(count));
    }
    Ok(std::iter::repeat_n(c, count).collect())
}

/// R66's error: `bad-input` `N characters are too many to insert`.
pub(crate) fn too_many_to_insert(count: usize) -> WireError {
    WireError::new(
        BAD_INPUT,
        format!("{count} characters are too many to insert"),
    )
}

impl Editor {
    /// Insert `c` at `buffer`'s point `count` times, one undo step.
    fn insert_char_times(
        &mut self,
        buffer: edom_protocol::BufferId,
        c: char,
        count: usize,
    ) -> Result<(), WireError> {
        let text = repeated(c, count)?;
        self.edit(buffer, TxnSource::User, None, |rec| {
            rec.insert(rec.buffer().point(), &text)
        })?;
        Ok(())
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "insert-char",
            Effect::Reversible,
            "Read a character's Unicode name in the minibuffer, with completion, and insert \
             the character at point; with a prefix argument N, N of them. A character's code \
             in hex (3bb, #x3bb, U+03BB), octal (#o1673), binary (#b...), any radix (#10r955) \
             or decimal (#955) is taken too. Given \
             a name or code as an argument, does not read one.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-x 8 RET")])
        .run(|ed, inv| {
            let count = inv
                .prefix_arg
                .map_or(1, |n| usize::try_from(n.max(0)).unwrap_or(0));
            match inv.args.first() {
                Some(Value::Str(answer)) => {
                    let c = read_char_by_name(answer).ok_or_else(|| {
                        WireError::new(BAD_INPUT, format!("Invalid character: {answer}"))
                    })?;
                    ed.insert_char_times(inv.buffer, c, count)
                }
                Some(other) => Err(WireError::new(
                    BAD_INPUT,
                    format!("insert-char takes a name, not {other:?}"),
                )),
                None => {
                    let candidates = named_chars()
                        .iter()
                        .map(|(name, _)| Candidate::new(name.as_str()))
                        .collect();
                    let buffer = inv.buffer;
                    let prompt = Prompt::call(
                        "Insert character (Unicode name or hex): ",
                        move |ed, answer| {
                            let c = read_char_by_name(answer).ok_or_else(|| {
                                WireError::new(BAD_INPUT, format!("Invalid character: {answer}"))
                            })?;
                            ed.insert_char_times(buffer, c, count)?;
                            Ok(AfterPrompt::Done)
                        },
                    );
                    ed.prompt(prompt.candidates(candidates).category(Category::Characters))
                }
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // spec: core/text#R42, core/text#R60
    fn characters_are_read_by_name_or_code_as_emacs_reads_them() {
        assert_eq!(char_name('λ').as_deref(), Some("GREEK SMALL LETTER LAMDA"));
        for answer in [
            "GREEK SMALL LETTER LAMDA",
            "greek small letter lamda",
            "3bb",
            "#x3bb",
            "U+03BB",
            "#o1673",
            "#955",
            "#X3BB",
            "#b1110111011",
            "#10r955",
            "#16R3bb",
        ] {
            assert_eq!(read_char_by_name(answer), Some('λ'), "{answer}");
        }
        assert_eq!(read_char_by_name("#40r1"), None, "no radix past 36");
        assert_eq!(read_char_by_name("no such character"), None);
        let names = named_chars();
        assert!(names
            .iter()
            .any(|(n, c)| n == "RIGHTWARDS ARROW" && *c == '→'));
        assert!(!names
            .iter()
            .any(|(n, _)| n.starts_with("CJK UNIFIED IDEOGRAPH-")));
        assert!(names.len() > 30_000, "{}", names.len());
    }
}

/// Whether `c` is a format character that changes how the text around it is shown
/// without being seen itself: the bidirectional controls (U+061C, U+200E, U+200F,
/// U+202A to U+202E, U+2066 to U+2069) and the other characters of Unicode's general
/// category Cf in common use (soft hyphen, zero widths, word joiner, invisible operators,
/// the byte order mark, interlinear annotations, tags). SEC-0087, SEC-0101.
/// One set, kept in the syntax crate, which the breadcrumbs' labels need too.
pub fn hides_text(c: char) -> bool {
    edom_syntax::hides_text(c)
}

/// `text` as a name edom shows for something else (a page's title, a terminal's): without
/// format characters, control characters as spaces, at most `max` characters
/// (SEC-0101). A title is the page's, not a way to make the mode line or a buffer list
/// say something else.
pub fn shown_name(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (n, c) in text
        .chars()
        .filter(|c| !hides_text(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .enumerate()
    {
        if n == max {
            out.push('\u{2026}');
            break;
        }
        out.push(c);
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod shown_name_tests {
    use super::*;

    // spec: engine/faces-themes#R81, web/browser#R145
    #[test]
    fn a_title_loses_what_disguises_it_and_is_cut() {
        assert_eq!(shown_name("invoice\u{202E}fdp.exe", 100), "invoicefdp.exe");
        assert_eq!(shown_name("a\nb\tc", 100), "a b c");
        assert_eq!(shown_name(&"x".repeat(300), 200).chars().count(), 201);
        assert!(hides_text('\u{2067}') && !hides_text('a'));
    }
}

/// Letters of other scripts that draw as a Latin letter in the editor's fonts: Cyrillic
/// `а е о р с у х і ј ѕ һ ԁ ԛ ԝ ӏ` and their capitals that look Latin, and Greek capitals
/// and `ο ν ι`. A command name mixing one of these with Latin letters is a look-alike
/// (spec/input/commands.md#R92).
fn looks_latin(c: char) -> bool {
    matches!(
        c,
        '\u{0430}'
            | '\u{0435}'
            | '\u{043E}'
            | '\u{0440}'
            | '\u{0441}'
            | '\u{0443}'
            | '\u{0445}'
            | '\u{0455}'
            | '\u{0456}'
            | '\u{0458}'
            | '\u{04BB}'
            | '\u{04CF}'
            | '\u{0501}'
            | '\u{051B}'
            | '\u{051D}'
            | '\u{0405}'
            | '\u{0406}'
            | '\u{0408}'
            | '\u{0410}'
            | '\u{0412}'
            | '\u{0415}'
            | '\u{041A}'
            | '\u{041C}'
            | '\u{041D}'
            | '\u{041E}'
            | '\u{0420}'
            | '\u{0421}'
            | '\u{0422}'
            | '\u{0423}'
            | '\u{0425}'
            | '\u{0391}'
            | '\u{0392}'
            | '\u{0395}'
            | '\u{0396}'
            | '\u{0397}'
            | '\u{0399}'
            | '\u{039A}'
            | '\u{039C}'
            | '\u{039D}'
            | '\u{039F}'
            | '\u{03A1}'
            | '\u{03A4}'
            | '\u{03A5}'
            | '\u{03A7}'
            | '\u{03BF}'
            | '\u{03BD}'
            | '\u{03B9}'
    )
}

/// Letters that are Latin letters drawn in another style: fullwidth forms and the
/// mathematical alphanumeric symbols (`ｓave`, `𝐬ave`).
fn styled_latin(c: char) -> bool {
    matches!(c, '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}' | '\u{1D400}'..='\u{1D7FF}')
}

/// Whether `name` can pass for another name: it mixes Latin letters with a letter of
/// another script that draws as a Latin one, or holds a styled Latin letter
/// (spec/input/commands.md#R92). `λ-cmd` and `сохранить` are not; `sаve-buffer` with a
/// Cyrillic `а` is.
pub fn confusable_name(name: &str) -> bool {
    let latin = name.chars().any(|c| c.is_ascii_alphabetic());
    name.chars()
        .any(|c| styled_latin(c) || (latin && looks_latin(c)))
}

#[cfg(test)]
mod confusable_tests {
    use super::*;

    // spec: input/commands#R92
    #[test]
    fn a_name_that_draws_as_another_is_confusable() {
        assert!(confusable_name("s\u{0430}ve-buffer"));
        assert!(confusable_name("save-buff\u{0435}r"));
        assert!(confusable_name("\u{FF53}ave-buffer"));
        assert!(confusable_name("\u{1D42C}ave"));
        assert!(!confusable_name("save-buffer"));
        assert!(!confusable_name("\u{03BB}-cmd"));
        assert!(!confusable_name(
            "\u{0441}\u{043E}\u{0445}\u{0440}\u{0430}\u{043D}\u{0438}\u{0442}\u{044C}"
        ));
        assert!(!confusable_name("caf\u{00E9}-mode"));
    }
}

/// `text` in Unicode's composed form (NFC): what `é` typed and `e` with a combining accent
/// (a name macOS stored decomposed, text pasted from elsewhere) both become, so that they
/// compare equal (spec/input/minibuffer.md#R96, spec/packages/jinx.md#R41). Borrowed when
/// `text` is NFC already, as most text is.
pub fn nfc(text: &str) -> std::borrow::Cow<'_, str> {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(text)
}

#[cfg(test)]
mod nfc_tests {
    use super::*;

    #[test]
    fn composed_and_decomposed_forms_become_one() {
        assert_eq!(nfc("cafe\u{301}"), "caf\u{e9}");
        assert!(matches!(nfc("caf\u{e9}"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(nfc("plain"), "plain");
    }
}
