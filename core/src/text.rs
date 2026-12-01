//! Small text helpers the core and the packages share: outside text on one line, text
//! escaped for HTML and XML, and a name made unique by `<N>`.

/// `text` on one line: every control character (C0, DEL, C1) and the line and paragraph
/// separators U+2028 and U+2029 a space, one character for one, so that a row of a list
/// or the mode line stays one line and keeps its width.
pub fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// `text` as HTML text or the value of a double-quoted attribute: `&`, `<`, `>` and `"`
/// as entities.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped_html(text, &mut out);
    out
}

/// [`escape_html`], written onto `out`.
pub fn push_escaped_html(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// `text` for XML 1.0: the five special characters as entities, and the characters XML
/// cannot hold (the C0 controls but tab, line feed and return; U+FFFE, U+FFFF) left out.
pub fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

/// `base`, or else `base<2>`, `base<3>`, ...: the first that `taken` does not hold.
pub fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    (2u64..)
        .map(|n| format!("{base}<{n}>"))
        .find(|name| !taken(name))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_keeps_the_count_of_characters() {
        let text = "a\nb\r\tc\u{7f}d\u{85}e\u{2028}f";
        assert_eq!(one_line(text), "a b  c d e f");
        assert_eq!(one_line(text).chars().count(), text.chars().count());
    }

    #[test]
    fn escapes_for_html_and_xml() {
        assert_eq!(
            escape_html("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;'"
        );
        assert_eq!(escape_xml("a'\u{1}\tb\u{fffe}"), "a&apos;\tb");
    }

    #[test]
    fn unique_names_count_from_two() {
        let taken = ["a", "a<2>"];
        assert_eq!(unique_name("b", |n| taken.contains(&n)), "b");
        assert_eq!(unique_name("a", |n| taken.contains(&n)), "a<3>");
    }
}
