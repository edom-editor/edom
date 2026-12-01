//! Unicode character names, read at run time from what the machine has, for the TeX input
//! method's computed rules (`latin-ltx.el` makes `\alpha`, `\'e` and `_1` from character
//! names; see AGDA-0013 in docs/design/decisions/agda.md).
//!
//! Emacs's `ucs-names` has each character's name and its Unicode 1.0 name (so `\lambda`
//! comes from the old name `GREEK SMALL LETTER LAMBDA`; today's is `LAMDA`), and no
//! aliases. The same two are read here from either source:
//!
//! - `UnicodeData.txt` (fields 1 and 10), where a system has one (`/usr/share/unicode`).
//! - The tables of the Perl that macOS ships (`/System/Library/Perl/*/unicore`): `Name.pl`
//!   has names and aliases, `To/NameAlia.pl` says which are aliases, `To/Na1.pl` has the
//!   Unicode 1.0 names. Perl calls their format internal; a reader that does not
//!   understand them finds no names, and the computed rules are left out.
//!
//! Nothing of these tables is in edom.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::fs::FileAccess;

/// The largest name table read.
const MAX_TABLE: u64 = 16 * 1024 * 1024;

/// Character names: each name and the character it names, in code point order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CharNames {
    names: Vec<(String, char)>,
    by_name: HashMap<String, char>,
}

impl CharNames {
    /// From `(name, character)` pairs; a name given twice keeps its first character.
    pub(crate) fn from_pairs(pairs: impl IntoIterator<Item = (String, char)>) -> CharNames {
        let mut names: Vec<(String, char)> = Vec::new();
        let mut by_name = HashMap::new();
        for (name, c) in pairs {
            if name.is_empty() || by_name.contains_key(&name) {
                continue;
            }
            by_name.insert(name.clone(), c);
            names.push((name, c));
        }
        names.sort_by_key(|(_, c)| *c);
        CharNames { names, by_name }
    }

    /// The names of a `UnicodeData.txt`: field 1, and field 10 (the Unicode 1.0 name).
    /// Names in angle brackets (`<control>`, ranges) are not names.
    pub(crate) fn from_unicode_data(text: &str) -> CharNames {
        let mut pairs = Vec::new();
        for line in text.lines() {
            let fields: Vec<&str> = line.split(';').collect();
            let Some(c) = fields.first().and_then(|code| parse_char(code)) else {
                continue;
            };
            for at in [1, 10] {
                if let Some(name) = fields.get(at).filter(|n| !n.starts_with('<')) {
                    pairs.push(((*name).to_owned(), c));
                }
            }
        }
        CharNames::from_pairs(pairs)
    }

    /// The names of Perl's tables: `name_pl` (`Name.pl`: blocks of a code point line and a
    /// name line), less the aliases of `aliases_pl` (`To/NameAlia.pl`: `CODE\t\tNAME: kind`),
    /// with the Unicode 1.0 names of `old_pl` (`To/Na1.pl`: `CODE\t\tNAME`).
    pub(crate) fn from_perl(name_pl: &str, aliases_pl: &str, old_pl: &str) -> CharNames {
        let mut aliases: HashSet<(char, &str)> = HashSet::new();
        for line in heredoc(aliases_pl).lines() {
            if let [code, "", name] = line.split('\t').collect::<Vec<_>>()[..] {
                let name = name.rsplit_once(':').map_or(name, |(name, _)| name);
                if let Some(c) = parse_char(code) {
                    aliases.insert((c, name));
                }
            }
        }
        let mut pairs = Vec::new();
        let mut lines = heredoc(name_pl).lines();
        while let Some(code) = lines.next() {
            if code.is_empty() {
                continue;
            }
            let Some(name) = lines.next() else {
                break;
            };
            // A named sequence has several code points: not a character.
            if let Some(c) = parse_char(code).filter(|_| !code.contains(' ')) {
                if !aliases.contains(&(c, name)) {
                    pairs.push((name.to_owned(), c));
                }
            }
        }
        for line in heredoc(old_pl).lines() {
            if let [code, "", name] = line.split('\t').collect::<Vec<_>>()[..] {
                if let Some(c) = parse_char(code) {
                    pairs.push((name.to_owned(), c));
                }
            }
        }
        CharNames::from_pairs(pairs)
    }

    /// The character named `name`.
    pub(crate) fn get(&self, name: &str) -> Option<char> {
        self.by_name.get(name).copied()
    }

    /// Every name and its character, in code point order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, char)> {
        self.names.iter().map(|(name, c)| (name.as_str(), *c))
    }

    pub(crate) fn len(&self) -> usize {
        self.names.len()
    }
}

fn parse_char(code: &str) -> Option<char> {
    u32::from_str_radix(code.trim(), 16)
        .ok()
        .and_then(char::from_u32)
}

/// The body of the here-document a Perl table returns (`return <<'END'; ... END`), or the
/// whole text when it has none.
fn heredoc(text: &str) -> &str {
    let Some(start) = text.find("<<'END';\n") else {
        return text;
    };
    let body = &text[start + "<<'END';\n".len()..];
    body.find("\nEND\n")
        .or_else(|| body.rfind("\nEND"))
        .map_or(body, |end| &body[..end])
}

/// Where names were found: the files, for the cache's stamp.
pub(crate) type Source = Vec<PathBuf>;

/// The `UnicodeData.txt` files looked for, in order.
const UNICODE_DATA: [&str; 4] = [
    "/usr/share/unicode/UnicodeData.txt",
    "/usr/share/unicode/ucd/UnicodeData.txt",
    "/usr/share/unicode-data/UnicodeData.txt",
    "/usr/share/unicodedata/UnicodeData.txt",
];

/// The directory of Perl's Unicode tables on macOS, under its newest Perl.
fn perl_unicore(files: &FileAccess) -> Option<PathBuf> {
    let root = Path::new("/System/Library/Perl");
    let mut versions: Vec<String> = files
        .list(root, 256)
        .ok()?
        .into_iter()
        .map(|entry| entry.name)
        .filter(|name| name.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .collect();
    versions.sort_by_key(|v| {
        v.split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect::<Vec<_>>()
    });
    versions
        .into_iter()
        .rev()
        .map(|v| root.join(v).join("unicore"))
        .find(|dir| files.metadata(&dir.join("Name.pl")).is_ok())
}

/// The files names would be read from, without reading them.
pub(crate) fn locate(files: &FileAccess) -> Option<Source> {
    if let Some(data) = UNICODE_DATA
        .iter()
        .map(PathBuf::from)
        .find(|path| files.metadata(path).is_ok())
    {
        return Some(vec![data]);
    }
    let dir = perl_unicore(files)?;
    Some(vec![
        dir.join("Name.pl"),
        dir.join("To/NameAlia.pl"),
        dir.join("To/Na1.pl"),
    ])
}

/// Read the names from `source` (as [`locate`] gave it).
pub(crate) fn read(files: &FileAccess, source: &Source) -> Option<CharNames> {
    let text = |path: &Path| {
        files
            .read(path, MAX_TABLE)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    let names = match source.as_slice() {
        [data] => CharNames::from_unicode_data(&text(data)?),
        [name, aliases, old] => CharNames::from_perl(
            &text(name)?,
            &text(aliases).unwrap_or_default(),
            &text(old).unwrap_or_default(),
        ),
        _ => return None,
    };
    (names.len() > 0).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_data_gives_names_and_old_names() {
        let names = CharNames::from_unicode_data(
            "0007;<control>;Cc;0;BN;;;;;N;BELL;;;;\n\
             03BB;GREEK SMALL LETTER LAMDA;Ll;0;L;;;;;N;GREEK SMALL LETTER LAMBDA;;039B;;039B\n\
             2081;SUBSCRIPT ONE;No;0;EN;<sub> 0031;;1;1;N;SUBSCRIPT DIGIT ONE;;;;\n",
        );
        assert_eq!(names.get("GREEK SMALL LETTER LAMDA"), Some('λ'));
        assert_eq!(names.get("GREEK SMALL LETTER LAMBDA"), Some('λ'));
        assert_eq!(names.get("SUBSCRIPT DIGIT ONE"), Some('₁'));
        assert_eq!(names.get("BELL"), Some('\u{7}'));
        assert_eq!(names.get("<control>"), None);
        let order: Vec<char> = names.iter().map(|(_, c)| c).collect();
        assert_eq!(order, ['\u{7}', 'λ', 'λ', '₁', '₁']);
    }

    /// In the shape of Perl's tables; written for this test.
    #[test]
    fn perl_tables_give_names_without_aliases_and_with_old_names() {
        let name_pl =
            "# header\n\nreturn <<'END';\n00000\nNULL\n\n001A2\nLATIN CAPITAL LETTER OI\n\n\
                       001A2\nLATIN CAPITAL LETTER GHA\n\n03BB\nGREEK SMALL LETTER LAMDA\n\n\
                       0041 0300\nA WITH A NAMED SEQUENCE\n\nEND\n";
        let aliases = "return <<'END';\n0\t\tNULL: control\n1A2\t\tLATIN CAPITAL LETTER GHA: correction\nEND\n";
        let old = "return <<'END';\n0\t\tNULL\n3BB\t\tGREEK SMALL LETTER LAMBDA\nEND\n";
        let names = CharNames::from_perl(name_pl, aliases, old);
        assert_eq!(names.get("LATIN CAPITAL LETTER OI"), Some('Ƣ'));
        assert_eq!(names.get("LATIN CAPITAL LETTER GHA"), None);
        assert_eq!(names.get("GREEK SMALL LETTER LAMBDA"), Some('λ'));
        assert_eq!(names.get("A WITH A NAMED SEQUENCE"), None);
        // NULL is an alias in Name.pl and the old name in Na1.pl.
        assert_eq!(names.get("NULL"), Some('\0'));
    }
}
