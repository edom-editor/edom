//! The translation table of an input method, as a prefix trie, and how it is read.
//!
//! The tables are not in edom: they are read at run time from the Lisp files of what is
//! installed (the Emacs's `latin-ltx.el` here; a package reads its own, as Agda's reads
//! `agda-input.el`). What is needed of them is data and a few list functions, so the core's
//! reader of Lisp data stands in for an evaluator ([`crate::elisp_data`], `edom_api::elisp`
//! for the packages):
//!
//! - `latin-ltx.el`: the literal rules of its `latin-ltx--define-rules` form (`("\\to" ?→)`),
//!   and the computed ones made from character names ([`ComputedRule`]).
//!
//! What the reader does not understand it skips, entry by entry.

use std::collections::HashMap;

use super::names::CharNames;
use crate::elisp_data::{read_forms, unquote, Sexp};

/// A prefix trie from key sequences to translations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputTable {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Node {
    /// Sorted by character.
    children: Vec<(char, usize)>,
    translations: Vec<String>,
}

/// What a table says about a key sequence typed so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lookup<'a> {
    /// What the keys translate to, in order of preference (possibly none).
    pub translations: &'a [String],
    /// Whether longer key sequences start with these keys.
    pub continues: bool,
}

impl InputTable {
    pub fn new() -> InputTable {
        InputTable {
            nodes: vec![Node::default()],
        }
    }

    /// A table of these pairs, each key's translations in the order given.
    pub fn from_pairs<K, T, I>(pairs: I) -> InputTable
    where
        K: AsRef<str>,
        T: AsRef<str>,
        I: IntoIterator<Item = (K, Vec<T>)>,
    {
        let mut table = InputTable::new();
        for (key, translations) in pairs {
            for t in translations {
                table.add(key.as_ref(), t.as_ref());
            }
        }
        table
    }

    /// Add `translation` to the translations of `key` (after those it has), unless it is
    /// one of them or either is empty.
    pub fn add(&mut self, key: &str, translation: &str) {
        if key.is_empty() || translation.is_empty() {
            return;
        }
        if self.nodes.is_empty() {
            self.nodes.push(Node::default());
        }
        let mut at = 0;
        for c in key.chars() {
            at = match self.nodes[at]
                .children
                .binary_search_by_key(&c, |(k, _)| *k)
            {
                Ok(i) => self.nodes[at].children[i].1,
                Err(i) => {
                    let new = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.nodes[at].children.insert(i, (c, new));
                    new
                }
            };
        }
        let node = &mut self.nodes[at];
        if !node.translations.iter().any(|t| t == translation) {
            node.translations.push(translation.to_owned());
        }
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.nodes.first()?;
        let mut at = 0;
        for c in key.chars() {
            let node = &self.nodes[at];
            let i = node.children.binary_search_by_key(&c, |(k, _)| *k).ok()?;
            at = node.children[i].1;
        }
        Some(at)
    }

    /// What the table says about `key`, or `None` if no key sequence starts with it.
    pub fn lookup(&self, key: &str) -> Option<Lookup<'_>> {
        let node = &self.nodes[self.find(key)?];
        Some(Lookup {
            translations: &node.translations,
            continues: !node.children.is_empty(),
        })
    }

    /// The characters that can follow `key`, in order.
    pub fn next_chars(&self, key: &str) -> Vec<char> {
        self.find(key).map_or_else(Vec::new, |at| {
            self.nodes[at].children.iter().map(|(c, _)| *c).collect()
        })
    }

    /// How many key sequences have translations.
    pub fn len(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| !n.translations.is_empty())
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every key sequence with its translations, sorted by key.
    pub fn pairs(&self) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        let mut stack: Vec<(usize, String)> = vec![(0, String::new())];
        while let Some((at, key)) = stack.pop() {
            let Some(node) = self.nodes.get(at) else {
                continue;
            };
            if !node.translations.is_empty() {
                out.push((key.clone(), node.translations.clone()));
            }
            for (c, child) in node.children.iter().rev() {
                let mut longer = key.clone();
                longer.push(*c);
                stack.push((*child, longer));
            }
        }
        out
    }
}

// ----- evaluating the translation lists --------------------------------------------------------

/// A pair of a key sequence and its translations.
pub type Pair = (String, Vec<String>);

/// The rules of `latin-ltx.el` (the TeX input method) in the order of its
/// `latin-ltx--define-rules` form: the literal ones, `(KEY CHAR)` and `(KEY STRING)`, and,
/// when `names` is given, the computed ones made from character names (see
/// [`ComputedRule`]). A key given more than once takes its last translation, as quail's
/// rules do; translations that are ASCII are then left out, as the Agda input method
/// leaves them out.
pub(crate) fn read_latin_ltx(text: &str, names: Option<&CharNames>) -> Vec<Pair> {
    let forms = read_forms(text);
    let marks = mark_map(&forms);
    let mut rules: Vec<(String, String)> = Vec::new();
    for form in &forms {
        let Some([head, body @ ..]) = form.items() else {
            continue;
        };
        if head.sym() != Some("latin-ltx--define-rules") {
            continue;
        }
        for rule in body {
            match rule.items() {
                Some([Sexp::Str(key), value]) => {
                    let translation = match value {
                        Sexp::Char(c) => c.to_string(),
                        Sexp::Str(s) => s.clone(),
                        _ => continue,
                    };
                    rules.push((key.clone(), translation));
                }
                Some([Sexp::List(..), pattern]) => {
                    let (Some(names), Some(computed)) =
                        (names, ComputedRule::recognise(&concatenated(pattern)))
                    else {
                        continue;
                    };
                    for (name, c) in names.iter() {
                        for key in computed.keys(name, c, names, &marks) {
                            rules.push((key, c.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // The last translation of a key wins; keys stay in the order they first came.
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, translation) in rules {
        match at.get(&key) {
            Some(&i) => out[i].1 = translation,
            None => {
                at.insert(key.clone(), out.len());
                out.push((key, translation));
            }
        }
    }
    out.into_iter()
        .filter(|(_, t)| !t.is_ascii())
        .map(|(key, t)| (key, vec![t]))
        .collect()
}

/// The strings of `form`, joined: the regular expression a computed rule's `concat` builds,
/// without what its variables add.
fn concatenated(form: &Sexp) -> String {
    match form {
        Sexp::Str(s) => s.clone(),
        Sexp::List(items, _) | Sexp::Vector(items) => items.iter().map(concatenated).collect(),
        _ => String::new(),
    }
}

/// `latin-ltx--mark-map`: the names of accents and the TeX command of each
/// (`("ACUTE" . "'")`), wherever the file defines it.
fn mark_map(forms: &[Sexp]) -> Vec<(String, String)> {
    fn pair(form: &Sexp) -> Option<(String, String)> {
        match form {
            Sexp::List(head, Some(tail)) => match (head.as_slice(), &**tail) {
                ([Sexp::Str(name)], Sexp::Str(command)) => Some((name.clone(), command.clone())),
                _ => None,
            },
            _ => None,
        }
    }
    fn find(form: &Sexp) -> Option<Vec<(String, String)>> {
        let Sexp::List(items, None) = form else {
            return None;
        };
        if let [head, name, value, ..] = items.as_slice() {
            if head.sym() == Some("defconst") && name.sym() == Some("latin-ltx--mark-map") {
                return Some(unquote(value).items()?.iter().filter_map(pair).collect());
            }
        }
        items.iter().find_map(find)
    }
    forms.iter().find_map(find).unwrap_or_default()
}

/// The computed rules of `latin-ltx.el`: a function of a character's name, applied to every
/// name its regular expression matches. Each is recognised by the words of character names
/// its regular expression mentions (not by the expression's exact text), and its keys are
/// made as the TeX method's table shows them, input name to output key (AGDA-0013 compares
/// them with Emacs's own table); a rule that is not recognised is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComputedRule {
    /// `LATIN SMALL LETTER E WITH ACUTE`: `\'{e}` and `\'e` (not the second when the last
    /// mark is a dot below, `d`).
    Accented,
    /// `COMBINING ACUTE ACCENT`: `\'`.
    Combining,
    /// `ACUTE ACCENT`, `SPACING ...`: `\'{}`, for characters that are not ASCII.
    Spacing,
    /// `SUBSCRIPT ONE` (old name `SUBSCRIPT DIGIT ONE`): `_1`, when the name without the
    /// word names an ASCII character.
    Script,
    /// `MODIFIER LETTER SMALL H`: `^h`; `^\Name` for a longer name.
    Modifier,
    /// `YEN SIGN`: `\yen`, but not for ASCII characters or `NOT SIGN`.
    Sign,
    /// `GREEK SMALL LETTER ALPHA`: `\alpha`, `\Alpha`; not the small epsilon and phi,
    /// which the file gives by hand.
    GreekLetter,
    /// `GREEK THETA SYMBOL`: `\vartheta`; not phi.
    GreekSymbol,
}

/// `capitalize`: each word's first letter in upper case, the rest in lower case (a word is
/// letters and digits).
fn capitalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_word = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if in_word {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            in_word = true;
        } else {
            out.push(c);
            in_word = false;
        }
    }
    out
}

/// What `[^- ]+` matches.
fn is_one_word(text: &str) -> bool {
    !text.is_empty() && !text.contains([' ', '-'])
}

/// `SMALL rest` or `CAPITAL rest`: whether it is capital, and the rest.
fn letter_case(text: &str) -> Option<(bool, &str)> {
    match (text.strip_prefix("SMALL "), text.strip_prefix("CAPITAL ")) {
        (Some(rest), _) => Some((false, rest)),
        (None, Some(rest)) => Some((true, rest)),
        _ => None,
    }
}

/// The words of character names in a rule's regular expression: its runs of two or more
/// capital letters, in order (`GREEK`, `LETTER`, ...), whatever syntax is around them.
fn name_words(pattern: &str) -> Vec<&str> {
    pattern
        .split(|c: char| !c.is_ascii_uppercase())
        .filter(|word| word.len() > 1)
        .collect()
}

impl ComputedRule {
    /// The rule whose regular expression is `pattern`, told by the name words it mentions:
    /// `COMBINING`, `MODIFIER`, `LATIN` with `WITH`, `GREEK` with `SYMBOL` or `LETTER`,
    /// `SPACING` or `ACCENT`, a word ending in `SCRIPT`, or `SIGN` alone.
    pub(crate) fn recognise(pattern: &str) -> Option<ComputedRule> {
        let words = name_words(pattern);
        let has = |word: &str| words.contains(&word);
        let rule = if has("COMBINING") {
            ComputedRule::Combining
        } else if has("MODIFIER") {
            ComputedRule::Modifier
        } else if has("LATIN") && has("WITH") {
            ComputedRule::Accented
        } else if has("GREEK") && has("SYMBOL") {
            ComputedRule::GreekSymbol
        } else if has("GREEK") && has("LETTER") {
            ComputedRule::GreekLetter
        } else if has("SPACING") || has("ACCENT") {
            ComputedRule::Spacing
        } else if words.iter().any(|word| word.ends_with("SCRIPT")) {
            ComputedRule::Script
        } else if words == ["SIGN"] {
            ComputedRule::Sign
        } else {
            return None;
        };
        Some(rule)
    }

    /// The keys this rule gives the character `c` named `name`.
    pub(crate) fn keys(
        self,
        name: &str,
        c: char,
        names: &CharNames,
        marks: &[(String, String)],
    ) -> Vec<String> {
        let mark = |text: &str| {
            marks
                .iter()
                .find(|(mark, _)| mark == text)
                .map(|(_, command)| command.as_str())
        };
        // A mark, with " ACCENT" after it or not.
        let accent =
            |text: &str| mark(text).or_else(|| text.strip_suffix(" ACCENT").and_then(mark));
        match self {
            ComputedRule::Accented => {
                let Some((capital, rest)) = name.strip_prefix("LATIN ").and_then(letter_case)
                else {
                    return Vec::new();
                };
                let Some(rest) = rest.strip_prefix("LETTER ") else {
                    return Vec::new();
                };
                let mut chars = rest.chars();
                let (Some(letter), Some(rest)) =
                    (chars.next(), chars.as_str().strip_prefix(" WITH "))
                else {
                    return Vec::new();
                };
                let (first, second) = match mark(rest) {
                    Some(first) => (first, None),
                    None => match rest.split_once(" AND ") {
                        Some((a, b)) => match (mark(a), mark(b)) {
                            (Some(a), Some(b)) => (a, Some(b)),
                            _ => return Vec::new(),
                        },
                        None => return Vec::new(),
                    },
                };
                let letter: String = if capital {
                    letter.to_string()
                } else {
                    letter.to_lowercase().collect()
                };
                let marks = match second {
                    Some(second) => format!("{first}\\{second}"),
                    None => first.to_owned(),
                };
                let mut keys = vec![format!("\\{marks}{{{letter}}}")];
                if second.unwrap_or(first) != "d" {
                    keys.push(format!("\\{marks}{letter}"));
                }
                keys
            }
            ComputedRule::Combining => name
                .strip_prefix("COMBINING ")
                .and_then(accent)
                .map(|m| vec![format!("\\{m}")])
                .unwrap_or_default(),
            ComputedRule::Spacing => {
                if c.is_ascii() {
                    return Vec::new();
                }
                name.strip_prefix("SPACING ")
                    .and_then(accent)
                    .or_else(|| accent(name))
                    .map(|m| vec![format!("\\{m}{{}}")])
                    .unwrap_or_default()
            }
            ComputedRule::Script => {
                // `\(.*\)SU\(?:B\|\(PER\)\)SCRIPT \(.*\)`, not anchored: the greedy first
                // group ends at the last occurrence.
                let found = [("SUBSCRIPT ", '_'), ("SUPERSCRIPT ", '^')]
                    .into_iter()
                    .filter_map(|(word, sign)| name.rfind(word).map(|at| (at, word.len(), sign)))
                    .max_by_key(|(at, _, _)| *at);
                let Some((at, len, sign)) = found else {
                    return Vec::new();
                };
                let base = format!("{}{}", &name[..at], &name[at + len..]);
                match names.get(&base).filter(char::is_ascii) {
                    Some(base) => vec![format!("{sign}{base}")],
                    None => Vec::new(),
                }
            }
            ComputedRule::Modifier => {
                let Some((capital, rest)) =
                    name.strip_prefix("MODIFIER LETTER ").and_then(letter_case)
                else {
                    return Vec::new();
                };
                if rest.is_empty() || !rest.is_ascii() {
                    return Vec::new();
                }
                let word = if capital {
                    capitalize(rest)
                } else {
                    rest.to_lowercase()
                };
                let slash = if word.len() > 1 { "\\" } else { "" };
                vec![format!("^{slash}{word}")]
            }
            ComputedRule::Sign => match name.strip_suffix(" SIGN") {
                Some(word) if is_one_word(word) && !c.is_ascii() && name != "NOT SIGN" => {
                    vec![format!("\\{}", word.to_lowercase())]
                }
                _ => Vec::new(),
            },
            ComputedRule::GreekLetter => {
                let Some((capital, word)) = name.strip_prefix("GREEK ").and_then(letter_case)
                else {
                    return Vec::new();
                };
                let Some(word) = word.strip_prefix("LETTER ") else {
                    return Vec::new();
                };
                if !is_one_word(word) || (!capital && matches!(word, "EPSILON" | "PHI")) {
                    return Vec::new();
                }
                let word = if capital {
                    capitalize(word)
                } else {
                    word.to_lowercase()
                };
                vec![format!("\\{word}")]
            }
            ComputedRule::GreekSymbol => match name
                .strip_prefix("GREEK ")
                .and_then(|rest| rest.strip_suffix(" SYMBOL"))
            {
                Some(word) if is_one_word(word) && word != "PHI" => {
                    vec![format!("\\var{}", word.to_lowercase())]
                }
                _ => Vec::new(),
            },
        }
    }
}

// ----- the cache ---------------------------------------------------------------------------------

const CACHE_HEADER: &str = "edom input-method cache 1";

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `table` written for the cache, marked with `stamp` (what it was built from).
pub fn write_cache(stamp: &str, table: &InputTable) -> String {
    let mut out = format!("{CACHE_HEADER}\n{}\n", escape(stamp));
    for (key, translations) in table.pairs() {
        out.push_str(&escape(&key));
        for t in translations {
            out.push('\t');
            out.push_str(&escape(&t));
        }
        out.push('\n');
    }
    out
}

/// The table of a cache written by [`write_cache`], if it is one and was built from what
/// `stamp` names.
pub fn read_cache(text: &str, stamp: &str) -> Option<InputTable> {
    let mut lines = text.lines();
    if lines.next()? != CACHE_HEADER || unescape(lines.next()?) != stamp {
        return None;
    }
    let mut table = InputTable::new();
    for line in lines {
        let mut fields = line.split('\t');
        let key = unescape(fields.next()?);
        for t in fields {
            table.add(&key, &unescape(t));
        }
    }
    (!table.is_empty()).then_some(table)
}

/// A short fingerprint of `bytes` (FNV-1a), to tell whether a source changed.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_tex_rules_are_read_and_computed_ones_skipped() {
        let text = r#"
(latin-ltx--define-rules
 ("!`" ?¡)
 ("\\to" ?→) ("\\neq" ?≠)
 ("\\textbackslash" ?\\)
 ("\\word" "‹w›")
 ((lambda (name char) (format "\\%s" name)) "\\`GREEK SMALL LETTER")
 )
"#;
        let pairs = read_latin_ltx(text, None);
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["!`", "\\to", "\\neq", "\\word"]);
        assert_eq!(pairs[1].1, ["→"]);
    }

    /// Written for this test in the shape of `latin-ltx.el` (a mark map, then one rule list
    /// of literal and computed rules), with stand-in functions and stand-in regular
    /// expressions of edom's own that name the same words as the file's, and a few names.
    const LTX: &str = r#"
(eval-when-compile
  (defconst latin-ltx--mark-map
    '(("DOT BELOW" . "d") ("DIAERESIS" . "\"") ("ACUTE" . "'") ("MACRON" . "=")))
  (defconst latin-ltx--mark-re "any mark"))
(latin-ltx--define-rules
 ("\\to" ?→)
 ((lambda (name char) 1)
  (concat "^LATIN [SMALL|CAPITAL] LETTER x WITH " latin-ltx--mark-re " [AND mark]$"))
 ((lambda (name char) 2) (concat "^COMBINING " latin-ltx--mark-re " [ACCENT]$"))
 ((lambda (name char) 3) (concat "^[SPACING] " latin-ltx--mark-re " [ACCENT]$"))
 ((lambda (name char) 4) "anything SUBSCRIPT or SUPERSCRIPT anything")
 ((lambda (name _char) 5) "^MODIFIER LETTER [SMALL|CAPITAL] word$")
 ((lambda (name char) 6) "^word SIGN$")
 ((lambda (name char) 7) "^GREEK [SMALL|CAPITAL] LETTER word$")
 ("\\epsilon" ?ϵ)
 ((lambda (name char) 8) "^GREEK word SYMBOL$")
 ((lambda (name char) 9) "^SOMETHING NEW word$")
 ("\\lambda" ?Λ)
 ("\\yen" ?Y)
 )
"#;

    #[test]
    fn computed_tex_rules_are_made_from_character_names() {
        let names = CharNames::from_unicode_data(
            "0031;DIGIT ONE;Nd;0;EN;;1;1;1;N;;;;;\n\
             0041;LATIN CAPITAL LETTER A;Lu;0;L;;;;;N;;;;0061;\n\
             0061;LATIN SMALL LETTER A;Ll;0;L;;;;;N;;;0041;;0041\n\
             00A5;YEN SIGN;Sc;0;ET;;;;;N;;;;;\n\
             00AC;NOT SIGN;Sm;0;ON;;;;;N;;;;;\n\
             00B4;ACUTE ACCENT;Sk;0;ON;<compat> 0020 0301;;;;N;SPACING ACUTE;;;;\n\
             00C4;LATIN CAPITAL LETTER A WITH DIAERESIS;Lu;0;L;0041 0308;;;;N;;;;00E4;\n\
             00E9;LATIN SMALL LETTER E WITH ACUTE;Ll;0;L;0065 0301;;;;N;;;00C9;;00C9\n\
             01DF;LATIN SMALL LETTER A WITH DIAERESIS AND MACRON;Ll;0;L;00E4 0304;;;;N;;;01DE;;01DE\n\
             0301;COMBINING ACUTE ACCENT;Mn;230;NSM;;;;;N;NON-SPACING ACUTE;;;;\n\
             0391;GREEK CAPITAL LETTER ALPHA;Lu;0;L;;;;;N;;;;03B1;\n\
             03B1;GREEK SMALL LETTER ALPHA;Ll;0;L;;;;;N;;;0391;;0391\n\
             03B5;GREEK SMALL LETTER EPSILON;Ll;0;L;;;;;N;;;0395;;0395\n\
             03BB;GREEK SMALL LETTER LAMDA;Ll;0;L;;;;;N;GREEK SMALL LETTER LAMBDA;;039B;;039B\n\
             03D1;GREEK THETA SYMBOL;Ll;0;L;<compat> 03B8;;;;N;GREEK SMALL LETTER SCRIPT THETA;;0398;;0398\n\
             1EA1;LATIN SMALL LETTER A WITH DOT BELOW;Ll;0;L;0061 0323;;;;N;;;1EA0;;1EA0\n\
             1D43;MODIFIER LETTER SMALL A;Lm;0;L;<super> 0061;;;;N;;;;;\n\
             1D2D;MODIFIER LETTER CAPITAL AE;Lm;0;L;<super> 00C6;;;;N;;;;;\n\
             2081;SUBSCRIPT ONE;No;0;EN;<sub> 0031;;1;1;N;SUBSCRIPT DIGIT ONE;;;;\n\
             2090;LATIN SUBSCRIPT SMALL LETTER A;Lm;0;L;<sub> 0061;;;;N;;;;;\n\
             2192;RIGHTWARDS ARROW;Sm;0;ON;;;;;N;RIGHT ARROW;;;;\n",
        );
        let pairs = read_latin_ltx(LTX, Some(&names));
        let get = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, t)| t[0].as_str())
        };
        assert_eq!(get("\\to"), Some("→"));
        assert_eq!(get("\\'{e}"), Some("é"));
        assert_eq!(get("\\'e"), Some("é"));
        assert_eq!(get("\\\"{A}"), Some("Ä"));
        assert_eq!(get("\\\"\\={a}"), Some("ǟ"));
        assert_eq!(get("\\d{a}"), Some("ạ"));
        assert_eq!(get("\\da"), None, "no short form for a dot below");
        assert_eq!(get("\\'"), Some("\u{301}"));
        assert_eq!(get("\\'{}"), Some("´"));
        assert_eq!(
            get("_1"),
            Some("₁"),
            "from the old name SUBSCRIPT DIGIT ONE"
        );
        assert_eq!(get("_a"), Some("ₐ"));
        assert_eq!(get("^a"), Some("ᵃ"));
        assert_eq!(get("^\\Ae"), Some("ᴭ"));
        assert_eq!(
            get("\\yen"),
            None,
            "a later ASCII rule wins and is left out"
        );
        assert_eq!(get("\\not"), None);
        assert_eq!(get("\\alpha"), Some("α"));
        assert_eq!(get("\\Alpha"), Some("Α"));
        assert_eq!(
            get("\\epsilon"),
            Some("ϵ"),
            "the small epsilon is given by hand"
        );
        assert_eq!(get("\\lamda"), Some("λ"));
        assert_eq!(get("\\lambda"), Some("Λ"), "the later literal rule wins");
        assert_eq!(get("\\vartheta"), Some("ϑ"));
        // Without names, only the literal rules.
        let literal: Vec<String> = read_latin_ltx(LTX, None)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(literal, ["\\to", "\\epsilon", "\\lambda"]);
    }

    // spec: core/session#R29
    #[test]
    fn the_cache_round_trips_and_knows_its_source() {
        let table = InputTable::from_pairs([
            ("\\to", vec!["→"]),
            ("\\r", vec!["→", "⇒"]),
            ("\\t\\", vec!["\t"]),
        ]);
        let text = write_cache("agda-input.el 123", &table);
        assert_eq!(
            read_cache(&text, "agda-input.el 123").map(|t| t.pairs()),
            Some(table.pairs())
        );
        assert_eq!(read_cache(&text, "agda-input.el 124"), None);
        assert_eq!(read_cache("nonsense", "x"), None);
    }
}
