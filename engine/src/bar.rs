//! The browser bar: what the mode line of a window that shows a page says, in the manner of
//! Zen Browser's compact mode (WV-0028, `docs/design/decisions/webview.md`). No toolbar: the mode
//! line carries a padlock (or "not secure", "mixed"), the host with its registrable domain
//! in bold and its subdomain and path dimmed, the title where there is room, and a thin
//! line along its top edge while the page loads. On the right, with the zoom and the
//! blocker, `‹` and `›` say whether the history goes back and forward.
//!
//! ```text
//! modeline                        (crate::modeline)
//!   progress                      absolute, along the top edge; hidden when nothing loads
//!   state  span.workspace  span.place
//!   bar                           hidden for a buffer that is not a page
//!     lock > shackle, case        the padlock, drawn as two boxes in the text colour
//!     span.security               "not secure" or "mixed", in the warning colour
//!     span.subdomain  span.domain  span.path
//!     span.title
//!   ...  span.position  right
//! ```

use edom_core::{BufferId, Editor, NodeId, PageSecurity, Tree, Url};

use crate::chrome::{element, span, Span};

/// What the bar of a page says. Part of [`crate::view::ModeLineText`], so a change of any
/// of it (a progress step, the certificate arriving) draws a frame.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PageBar {
    pub security: PageSecurity,
    /// The host up to its registrable domain, with the dot: `en.` of `en.wikipedia.org`.
    pub subdomain: String,
    /// The registrable domain (`wikipedia.org`), or the whole host for an address or a
    /// single label; for a file, its name.
    pub domain: String,
    /// The port and the path, shortened (`/wiki/…/WebKit`); empty for `/`.
    pub path: String,
    pub title: String,
    /// How long the progress line is, in thousandths of the mode line, while the page
    /// loads.
    pub progress: Option<u16>,
}

/// The longest path the bar shows whole, in characters.
const PATH_MAX: usize = 32;

/// The longest host the bar shows, in characters: a longer one loses its subdomain from
/// the left, never its registrable domain (spec/web/browser-security.md#R11).
const HOST_MAX: usize = 64;

/// `subdomain` cut from its left with `…` so that it and `domain` take at most
/// [`HOST_MAX`] characters; the registrable domain is never cut.
pub(crate) fn fit_subdomain(subdomain: &str, domain: &str) -> String {
    let (sub, dom) = (subdomain.chars().count(), domain.chars().count());
    if sub + dom <= HOST_MAX {
        return subdomain.to_owned();
    }
    let room = HOST_MAX.saturating_sub(dom + 1);
    let kept: String = subdomain.chars().skip(sub - room.min(sub)).collect();
    format!("\u{2026}{kept}")
}

/// How much of the line a load with no estimate (a page the editor fetches itself) shows.
const NO_ESTIMATE: u16 = 333;

/// The shortest line shown while a page loads, so that a load that has just started shows.
const LEAST_PROGRESS: u16 = 30;

/// Second-level labels under which a two-letter country domain registers names
/// (`example.co.uk`). The registrable domain is otherwise the last two labels: the public
/// suffix list would be exact, and is a large dependency for one emphasis.
const SECOND_LEVELS: [&str; 11] = [
    "co", "com", "net", "org", "gov", "ac", "edu", "ne", "or", "go", "gv",
];

/// `host` split into what comes before its registrable domain (with the dot) and the
/// domain.
pub(crate) fn split_host(host: &str) -> (&str, &str) {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return ("", host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return ("", host);
    }
    let take = if labels[n - 1].len() == 2 && SECOND_LEVELS.contains(&labels[n - 2]) {
        3
    } else {
        2
    };
    if n <= take {
        return ("", host);
    }
    let kept: usize = labels[n - take..]
        .iter()
        .map(|l| l.len() + 1)
        .sum::<usize>()
        - 1;
    host.split_at(host.len() - kept)
}

/// The port and path of `url` as the bar shows them: nothing for the root, the whole path
/// when short, else its first and last segments around `…`, cut to [`PATH_MAX`].
pub(crate) fn short_path(url: &Url) -> String {
    let mut out = String::new();
    if let Some(port) = url.port() {
        out.push_str(&format!(":{port}"));
    }
    let path = url.path();
    if path == "/" || path.is_empty() {
        return out;
    }
    let shown = if path.chars().count() <= PATH_MAX {
        path.to_owned()
    } else {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let mut short = match segments.as_slice() {
            [first, .., last] if segments.len() > 2 => format!("/{first}/\u{2026}/{last}"),
            _ => path.to_owned(),
        };
        if short.chars().count() > PATH_MAX {
            short = short.chars().take(PATH_MAX - 1).collect();
            short.push('\u{2026}');
        }
        short
    };
    out.push_str(&shown);
    out
}

/// The bar of `buffer`, if it shows a page.
pub(crate) fn page_bar(editor: &Editor, buffer: BufferId) -> Option<PageBar> {
    let page = editor.page(buffer)?;
    let security = editor.page_security(buffer)?;
    // A `blob:` or opened `about:` document shows the origin it belongs to (R13).
    let url = editor.page_shown_url(buffer)?;
    let (subdomain, domain, path) = match url.host_str() {
        Some(host) => {
            let (sub, domain) = split_host(host);
            let sub = fit_subdomain(sub, domain);
            let path = if page.url().starts_with("about:") {
                // A window a page opened, writing into itself: its own address is shown.
                format!(" {}", page.url())
            } else {
                short_path(&url)
            };
            (sub, domain.to_owned(), path)
        }
        // A file: its name, and no path.
        None => {
            let name = url
                .path_segments()
                .and_then(|mut s| s.next_back().map(str::to_owned))
                .unwrap_or_default();
            (String::new(), name, String::new())
        }
    };
    let title = page
        .title()
        .map(|title| crate::leaf::one_line(title).into_owned())
        .unwrap_or_default();
    let progress = editor
        .page_progress(buffer)
        .map(|estimate| estimate.unwrap_or(NO_ESTIMATE).clamp(LEAST_PROGRESS, 1000));
    Some(PageBar {
        security,
        subdomain,
        domain,
        path,
        title,
        progress,
    })
}

/// The elements of one mode line's bar.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BarElements {
    bar: NodeId,
    lock: NodeId,
    security: Span,
    subdomain: Span,
    domain: Span,
    path: Span,
    title: Span,
}

impl BarElements {
    /// The bar, as the next child of `modeline`.
    pub fn build(tree: &mut Tree, modeline: NodeId) -> BarElements {
        let bar = element(tree, modeline, "bar", &[("class", "hidden")]);
        let lock = element(tree, bar, "lock", &[("class", "hidden")]);
        element(tree, lock, "shackle", &[]);
        element(tree, lock, "case", &[]);
        let security = span(tree, bar, "span", "security hidden");
        let subdomain = span(tree, bar, "span", "subdomain");
        let domain = span(tree, bar, "span", "domain");
        let path = span(tree, bar, "span", "path");
        let title = span(tree, bar, "span", "title");
        BarElements {
            bar,
            lock,
            security,
            subdomain,
            domain,
            path,
            title,
        }
    }

    /// The bar's own element, for a click on it.
    pub fn element(&self) -> NodeId {
        self.bar
    }

    /// Show `bar`, or hide everything for a buffer that is not a page. The line along the
    /// top while it loads is the mode line's ([`crate::modeline`]).
    pub fn sync(&mut self, tree: &mut Tree, bar: Option<&PageBar>) {
        let class = |tree: &mut Tree, node: NodeId, class: &str| {
            tree.set_attr(node, "class", (!class.is_empty()).then_some(class))
                .expect("an element of this tree");
        };
        let Some(bar) = bar else {
            class(tree, self.bar, "hidden");
            return;
        };
        class(tree, self.bar, "");
        let lock = bar.security == PageSecurity::Secure;
        class(tree, self.lock, if lock { "" } else { "hidden" });
        // A certificate the owner pinned is not one WebKit trusts: a word, not the
        // padlock (R14).
        let (security, warning) = match bar.security {
            PageSecurity::NotSecure => ("not secure", true),
            PageSecurity::Mixed => ("mixed", true),
            PageSecurity::Pinned => ("pinned", true),
            _ => ("", false),
        };
        tree.set_text(self.security.text, security);
        class(
            tree,
            self.security.element,
            if warning {
                "security"
            } else {
                "security hidden"
            },
        );
        tree.set_text(self.subdomain.text, &bar.subdomain);
        tree.set_text(self.domain.text, &bar.domain);
        tree.set_text(self.path.text, &bar.path);
        tree.set_text(self.title.text, &bar.title);
        let title = if bar.title.is_empty() {
            "title hidden"
        } else {
            "title"
        };
        class(tree, self.title.element, title);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registrable_domain_is_the_last_two_labels_or_three_under_a_country() {
        assert_eq!(split_host("en.wikipedia.org"), ("en.", "wikipedia.org"));
        assert_eq!(split_host("wikipedia.org"), ("", "wikipedia.org"));
        assert_eq!(split_host("a.b.example.co.uk"), ("a.b.", "example.co.uk"));
        assert_eq!(split_host("example.co.uk"), ("", "example.co.uk"));
        assert_eq!(split_host("www.bbc.com"), ("www.", "bbc.com"));
        assert_eq!(split_host("127.0.0.1"), ("", "127.0.0.1"));
        assert_eq!(split_host("[::1]"), ("", "[::1]"));
        assert_eq!(split_host("localhost"), ("", "localhost"));
    }

    /// A host longer than 64 characters loses its subdomain from the left; the registrable
    /// domain stays whole.
    // spec: web/browser-security#R11
    #[test]
    fn a_long_host_keeps_its_registrable_domain() {
        let sub = format!("{}.login.", "a".repeat(80));
        let fitted = fit_subdomain(&sub, "bank.example");
        assert!(fitted.starts_with('\u{2026}'), "{fitted}");
        assert!(fitted.ends_with(".login."), "{fitted}");
        assert_eq!(fitted.chars().count() + "bank.example".len(), HOST_MAX);
        assert_eq!(fit_subdomain("en.", "wikipedia.org"), "en.");
        // A domain longer than the bound keeps itself whole and only the `…` of its
        // subdomain.
        let domain = format!("{}.example", "b".repeat(70));
        assert_eq!(fit_subdomain("www.", &domain), "\u{2026}");
    }

    #[test]
    fn a_long_path_keeps_its_ends_and_the_root_shows_nothing() {
        let path = |url: &str| short_path(&Url::parse(url).unwrap());
        assert_eq!(path("https://example.org/"), "");
        assert_eq!(path("https://example.org/a/b?q=1#x"), "/a/b");
        assert_eq!(path("http://127.0.0.1:8080/index.html"), ":8080/index.html");
        assert_eq!(
            path("https://example.org/one/two/three/four/five/six/seven.html"),
            "/one/\u{2026}/seven.html"
        );
        let long = path("https://example.org/a-very-long-single-segment-of-a-path-indeed");
        assert_eq!(long.chars().count(), PATH_MAX);
        assert!(long.ends_with('\u{2026}'));
    }
}
