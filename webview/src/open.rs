//! Links and documents other applications ask edom to open (WV-0057): a link clicked in
//! Mail with edom the default web browser, a file opened with edom from the Finder or
//! dropped on its Dock icon.
//!
//! macOS sends them as Apple events: `GURL` (`kInternetEventClass`, `kAEGetURL`) for a
//! URL, `odoc` (`kCoreEventClass`, `kAEOpenDocuments`) for files. [`listen`] installs
//! handlers for both (in [`crate::mac`]); what they receive waits here as
//! [`OpenRequest`]s until the front end takes them with [`take_requests`], which it does
//! once its editor exists. So an event that comes while the application launches (the link
//! that launched it) is kept, not lost. The waker given to [`listen`] is called after each
//! one, from the main thread.
//!
//! Nothing here judges what was asked: the URLs are passed on as they came, whatever their
//! scheme, for the editor to accept or refuse (SEC-0079).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

/// What another application asked edom to open, in one Apple event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenRequest {
    /// URLs, as they came (`GURL`).
    pub urls: Vec<String>,
    /// Files, as absolute paths (`odoc`, whose file URLs are made paths here).
    pub files: Vec<PathBuf>,
}

impl OpenRequest {
    pub fn is_empty(&self) -> bool {
        self.urls.is_empty() && self.files.is_empty()
    }
}

/// The most requests kept while nobody takes them: a sender that floods edom with events
/// while it cannot take them loses the newest, not the memory.
pub const QUEUE_LIMIT: usize = 1024;

type Waker = Arc<dyn Fn() + Send + Sync>;

static QUEUE: Mutex<Vec<OpenRequest>> = Mutex::new(Vec::new());
static WAKER: Mutex<Option<Waker>> = Mutex::new(None);

/// Keep `request` for the front end and wake it. Called by the event handlers; public for
/// tests that stand in for them.
pub fn push(request: OpenRequest) {
    if request.is_empty() {
        return;
    }
    {
        let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        if queue.len() >= QUEUE_LIMIT {
            return;
        }
        queue.push(request);
    }
    let waker = WAKER.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(wake) = waker {
        wake();
    }
}

/// The requests received since the last call, oldest first.
pub fn take_requests() -> Vec<OpenRequest> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Receive open requests from now on, and call `wake` after each. On macOS this installs
/// the Apple event handlers ([`crate::mac::listen_for_open_events`]); call it on the main
/// thread before the application finishes launching (before winit's event loop runs), so
/// that the event that launched the application is received too. Returns whether the
/// handlers are (or will be, at launch) installed; elsewhere, and off the main thread,
/// `false`.
pub fn listen(wake: impl Fn() + Send + Sync + 'static) -> bool {
    *WAKER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wake));
    #[cfg(target_os = "macos")]
    {
        crate::mac::listen_for_open_events()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: shell/app#R87
    #[test]
    fn requests_wait_until_taken_and_wake_the_front_end() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = woken.clone();
        *WAKER.lock().unwrap() = Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        take_requests();
        push(OpenRequest::default());
        push(OpenRequest {
            urls: vec!["https://example.com/".to_owned()],
            files: Vec::new(),
        });
        push(OpenRequest {
            urls: Vec::new(),
            files: vec![PathBuf::from("/tmp/a.txt")],
        });
        assert_eq!(
            woken.load(Ordering::SeqCst),
            2,
            "an empty request is dropped"
        );
        let taken = take_requests();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].urls, ["https://example.com/"]);
        assert_eq!(taken[1].files, [PathBuf::from("/tmp/a.txt")]);
        assert!(take_requests().is_empty());
        for _ in 0..QUEUE_LIMIT + 10 {
            push(OpenRequest {
                urls: vec!["https://example.com/".to_owned()],
                files: Vec::new(),
            });
        }
        assert_eq!(take_requests().len(), QUEUE_LIMIT);
        *WAKER.lock().unwrap() = None;
    }
}
