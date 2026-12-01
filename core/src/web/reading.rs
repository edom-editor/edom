//! Who may read a page's mirror (spec/web/browser-security.md#R29, the owner's decision
//! of 2026-11-22, §10 Q5).
//!
//! The owner's own code (the init files, the owner's packages) reads every page through
//! the mirror. Any other principal (a guarded or fetched package, remote control's
//! `eval`) is refused a page's text, nodes and field-edit buffers (`effect-denied`) unless
//! the owner granted it that site (`GrantKind::Page`, the page's host): the refusal asks
//! the owner, between commands, as for any grant. A `private` page is read by nobody but
//! the owner, whatever was granted (`spec/web/browser#R187`).

use edom_protocol::{error_kind, BufferId, NodeId, Query, WireError};

use crate::editor::Editor;
use crate::grants::{Grant, GrantKind};

/// Whether `query` reads no text, node or attribute: where point is, the buffers'
/// names, settings, the major mode.
pub(crate) fn reads_nothing(query: &Query) -> bool {
    matches!(
        query,
        Query::Point
            | Query::PointMax
            | Query::Rev
            | Query::Position
            | Query::Region
            | Query::LibraryApproval { .. }
            | Query::Focus
            | Query::Buffers
            | Query::Packages
            | Query::ApiInfo
            | Query::Fboundp { .. }
            | Query::Hookp { .. }
            | Query::Setting { .. }
            | Query::SettingType { .. }
            | Query::MajorMode
    )
}

impl Editor {
    /// The page whose mirror `buffer` is, or whose field it edits.
    pub(crate) fn reading_page_of(&self, buffer: BufferId) -> Option<BufferId> {
        if self.is_web_page(buffer) || self.browser.web.readers.contains(&buffer) {
            return Some(buffer);
        }
        self.browser.web.fields.page_of(buffer)
    }

    /// The pages a tree query of `node` reads: the one `node` is in, and every page (or
    /// field-edit buffer) below it.
    fn pages_within(&self, node: NodeId) -> Vec<BufferId> {
        let mut pages = Vec::new();
        if let Some(page) = self
            .buffer_of_node(node)
            .and_then(|b| self.reading_page_of(b))
        {
            pages.push(page);
        }
        let below = self
            .browser
            .web
            .pages
            .keys()
            .copied()
            .chain(self.browser.web.readers.iter().copied())
            .filter(|page| self.tree.is_within(*page, node));
        pages.extend(below);
        pages
    }

    /// The pages `query` (asked in `buffer`) would read ([`Editor::decide`]'s `Query`).
    pub(crate) fn query_pages(&self, buffer: BufferId, query: &Query) -> Vec<BufferId> {
        match query {
            Query::Text { node } | Query::Node { node } => self.pages_within(*node),
            Query::ElementById { root, .. } => {
                let mut pages = self.pages_within(*root);
                pages.extend(self.reading_page_of(buffer));
                pages
            }
            Query::Elements {
                root: Some(root), ..
            } => self.pages_within(*root),
            _ => self.reading_page_of(buffer).into_iter().collect(),
        }
    }

    /// Refuse a command that copies the text, URL or selection of the page `buffer` shows
    /// (or of the reader made from one) into a buffer or the kill ring, when the request's
    /// principal may not read that page (spec/web/browser-security.md#R44). The owner's key
    /// is the owner's act.
    pub(crate) fn web_refuse_copying(&mut self, buffer: BufferId) -> Result<(), WireError> {
        self.decide_now(crate::principal::RequestKind::CopyPage { buffer })?;
        Ok(())
    }

    /// May `principal` read the text of `buffer`? Not when it is a page's reading (a page,
    /// its reader, its field-edit buffers) that `principal` holds no `page` grant for, nor
    /// a `private` profile's (spec/web/browser-security.md#R29, R54): remote control's
    /// socket asks this of each buffer it would show.
    pub(crate) fn principal_may_read_buffer(
        &self,
        principal: &str,
        buffer: BufferId,
    ) -> Result<(), WireError> {
        self.refuse_pages(
            principal,
            self.reading_page_of(buffer).into_iter().collect(),
        )
        .map_err(|(error, _)| error)
    }

    pub(crate) fn refuse_pages(
        &self,
        principal: &str,
        pages: Vec<BufferId>,
    ) -> Result<(), (WireError, Option<Grant>)> {
        for page in pages {
            // See spec/web/browser-security#R29.
            if self.web_profile(page) == crate::PRIVATE_PROFILE {
                return Err((
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!("{principal} may not read a private page"),
                    ),
                    None,
                ));
            }
            // Between a navigation's commit and a snapshot of the new document the mirror
            // holds the old one's nodes: no site's (R56).
            if self
                .browser
                .web
                .pages
                .get(&page)
                .is_some_and(|web| !web.current && web.left_doc.is_some())
            {
                return Err((
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!(
                            "{principal} may not read this page until its new document is \
                             shown"
                        ),
                    ),
                    None,
                ));
            }
            // The site WebKit committed the document from (or edom fetched it from), never
            // the URL the page's script reports (R55), with its scheme and port (R57).
            let host = self
                .page(page)
                .and_then(|p| p.committed.as_ref())
                .map(page_site)
                .unwrap_or_default();
            let grant = Grant::new(principal, GrantKind::Page, host.clone());
            if host.is_empty() || !self.grants().allows(&grant) {
                let shown = if host.is_empty() {
                    "this page".to_owned()
                } else {
                    host
                };
                return Err((
                    WireError::new(
                        error_kind::EFFECT_DENIED,
                        format!(
                            "{principal} may not read the web pages of {shown} \
                             unless you allow it"
                        ),
                    ),
                    (!grant.target.is_empty()).then_some(grant),
                ));
            }
        }
        Ok(())
    }
}

/// The site a `page` grant names for a document from `url` (browser-security R57): its
/// host alone for `https` on the default port, as grants were kept before R57, else
/// `SCHEME://HOST` with `:PORT` when the port is not the scheme's default; empty for a
/// document with no host.
pub(crate) fn page_site(url: &url::Url) -> String {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return String::new();
    };
    match (url.scheme(), url.port()) {
        ("https", None) => host,
        (scheme, None) => format!("{scheme}://{host}"),
        (scheme, Some(port)) => format!("{scheme}://{host}:{port}"),
    }
}
