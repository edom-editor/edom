//! Links and files other applications hand edom (WV-0057): a link clicked elsewhere with
//! edom the default web browser, a file opened with edom from the Finder.
//!
//! macOS sends them as Apple events, received by `edom_webview::open` from the moment
//! [`listen`] is called, before the application finishes launching: the link that
//! launched edom is among them. They wait there until the window exists and the session
//! is restored; then the loop hands them to the editor ([`deliver`]), which accepts or
//! refuses them and opens them (`Editor::open_from_system`). A burst is asked about there.
//!
//! LaunchServices sends the events to the running edom when there is one (the same bundle
//! is not launched twice), so a link clicked while edom runs never starts a second one.
//! A second edom started otherwise (a build from the checkout, `--instance-lock`) is a
//! separate process that LaunchServices does not know as the browser; it takes no link
//! events (decision 0036's lock still hands its own arguments over).

use std::time::Instant;

use petra::edom_core::{Editor, SystemOpen};

/// Where requests to open come from: the Apple events, or a test's stand-in.
pub trait OpenSource {
    /// The requests received since the last call, oldest first.
    fn take(&mut self) -> Vec<SystemOpen>;
}

/// The Apple events (`GURL`, `odoc`) received by `edom_webview::open`.
#[derive(Debug, Default)]
pub struct AppleEvents;

impl OpenSource for AppleEvents {
    #[cfg(target_os = "macos")]
    fn take(&mut self) -> Vec<SystemOpen> {
        edom_webview::open::take_requests()
            .into_iter()
            .map(|request| SystemOpen {
                urls: request.urls,
                files: request.files,
            })
            .collect()
    }

    #[cfg(not(target_os = "macos"))]
    fn take(&mut self) -> Vec<SystemOpen> {
        Vec::new()
    }
}

/// Start receiving the Apple events, and call `wake` after each. Call it on the main
/// thread before the event loop runs. Returns whether they are received.
pub fn listen(wake: impl Fn() + Send + Sync + 'static) -> bool {
    #[cfg(target_os = "macos")]
    {
        edom_webview::open::listen(wake)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = wake;
        false
    }
}

/// Hand what `source` received to the editor, and let it open what waited under a prompt
/// that has gone. Returns whether anything changed.
pub fn deliver(editor: &mut Editor, source: &mut dyn OpenSource, now: Instant) -> bool {
    let requests = source.take();
    let arrived = !requests.is_empty();
    for request in requests {
        editor.open_from_system(request, now);
    }
    editor.system_open_poll(now) || arrived
}

#[cfg(test)]
mod tests {
    use super::*;
    use petra::edom_core::{MemNet, WebCommand};
    use std::sync::Arc;

    /// Stands in for the Apple events.
    struct Fake(Vec<SystemOpen>);

    impl OpenSource for Fake {
        fn take(&mut self) -> Vec<SystemOpen> {
            std::mem::take(&mut self.0)
        }
    }

    fn url(url: &str) -> SystemOpen {
        SystemOpen {
            urls: vec![url.to_owned()],
            files: Vec::new(),
        }
    }

    // spec: shell/app#R59
    #[test]
    fn delivered_links_open_as_pages_and_others_are_refused() {
        let mut editor = Editor::new();
        editor.set_fetcher(Arc::new(MemNet::new()));
        editor.set_web_host(true);
        let mut source = Fake(vec![
            url("https://example.org/"),
            url("javascript:alert(1)"),
            url("file:///etc/passwd"),
        ]);
        assert!(deliver(&mut editor, &mut source, Instant::now()));
        let opened: Vec<String> = editor
            .take_web_commands()
            .into_iter()
            .filter_map(|c| match c {
                WebCommand::Open { url, .. } => Some(url),
                _ => None,
            })
            .collect();
        assert_eq!(opened, ["https://example.org/"]);
        assert!(editor.take_raise_request());
        // Nothing more: nothing changes.
        assert!(!deliver(&mut editor, &mut source, Instant::now()));
    }
}
