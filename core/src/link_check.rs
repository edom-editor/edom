//! Whether a link may be followed without a question (security review P-06, P-07,
//! `docs/design/decisions/security.md` SEC-0050).
//!
//! A link shows one thing and goes to another: an OSC 8 hyperlink in a terminal and a link
//! in a page the editor renders itself can say `https://github.com/...` and lead to
//! `http://evil.example` or to a file on this machine. Before following one, edom says the
//! full address in the echo area, and asks first when the address goes somewhere the text
//! does not say, or to a file from somewhere that is not this machine.

use url::Url;

/// Where a link was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkFrom<'a> {
    /// A terminal's output: the program printed it.
    Terminal,
    /// A page the editor renders itself, at this URL.
    Page(&'a Url),
}

/// Why following a link to `target` that shows `text` needs a yes, or `None` when it does
/// not.
pub(crate) fn doubt(text: &str, target: &Url, from: LinkFrom<'_>) -> Option<String> {
    if target.scheme() == "file" {
        // A local page's links to local files are what a local page is for; a page from
        // the network, or a program's output, has no business leading to them unasked.
        let local = matches!(from, LinkFrom::Page(page) if page.scheme() == "file");
        if !local {
            return Some("it opens a file on this machine".to_owned());
        }
    }
    let shown = shown_host(text)?;
    let actual = target.host_str().map(plain_host).unwrap_or_default();
    (shown != actual).then(|| {
        if actual.is_empty() {
            format!("the link shows {shown} but goes to no host")
        } else {
            format!("the link shows {shown} but goes to {actual}")
        }
    })
}

/// A host name as compared: lower case, no trailing dot, no leading `www.`.
fn plain_host(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match host.strip_prefix("www.") {
        Some(rest) if rest.contains('.') => rest.to_owned(),
        _ => host,
    }
}

/// The host the visible text of a link names, if it names one: a URL (`https://a.example/x`)
/// or something that reads as a host name (`a.example`, `a.example/x`), as one of its
/// words. Text such as "click here" or "v1.2" names none.
pub(crate) fn shown_host(text: &str) -> Option<String> {
    for word in text.split_whitespace() {
        let word = word.trim_matches(|c: char| "()[]<>\"'.,;:!?".contains(c));
        if let Ok(url) = Url::parse(word) {
            if let (true, Some(host)) = (
                matches!(url.scheme(), "http" | "https" | "ftp"),
                url.host_str(),
            ) {
                return Some(plain_host(host));
            }
            continue;
        }
        let host = word.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        let host = host.split(':').next().unwrap_or("");
        if looks_like_host(host) {
            return Some(plain_host(host));
        }
    }
    None
}

/// Whether `word` reads as a host name: labels of letters, digits and hyphens, at least
/// two, the last of two letters or more.
fn looks_like_host(word: &str) -> bool {
    let labels: Vec<&str> = word.trim_end_matches('.').split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn the_host_a_text_shows() {
        assert_eq!(
            shown_host("https://GitHub.com/x"),
            Some("github.com".into())
        );
        assert_eq!(
            shown_host("see www.github.com/x."),
            Some("github.com".into())
        );
        assert_eq!(
            shown_host("user@host.example:22"),
            Some("host.example".into())
        );
        assert_eq!(shown_host("click here"), None);
        assert_eq!(shown_host("v1.2"), None);
        assert_eq!(shown_host("README.md"), Some("readme.md".into()));
    }

    #[test]
    fn a_link_that_goes_elsewhere_or_to_a_file_is_doubted() {
        let page = url("https://docs.example/a");
        let to_evil = url("http://evil.example/");
        assert!(doubt("https://github.com/x", &to_evil, LinkFrom::Terminal)
            .unwrap()
            .contains("shows github.com but goes to evil.example"));
        assert_eq!(
            doubt(
                "github.com",
                &url("https://www.github.com/x"),
                LinkFrom::Terminal
            ),
            None
        );
        assert_eq!(doubt("the docs", &to_evil, LinkFrom::Page(&page)), None);
        let file = url("file:///Users/me/.ssh/config");
        assert!(doubt("notes", &file, LinkFrom::Page(&page)).is_some());
        assert!(doubt("notes", &file, LinkFrom::Terminal).is_some());
        let local = url("file:///Users/me/doc/index.html");
        assert_eq!(doubt("next", &file, LinkFrom::Page(&local)), None);
    }
}
