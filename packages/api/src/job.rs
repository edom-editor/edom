//! Background jobs (spec/packages/model.md#R28 to R31): a package's work off the editor's
//! thread, with what it brings handed back on the editor's thread as an `&mut Ed`.
//!
//! ```ignore
//! ed.spawn_job(
//!     Job::new("latex-build").progress("LaTeX: latexmk paper.tex"),
//!     move |ctx| run_bounded(&access, &run, Some(ctx.token())),
//!     |ed, output| finish(ed, output),
//! )?;
//! ```

use crate::Ed;

pub use edom_core::jobs::{Job, JobId};
pub use edom_core::progress::{CancelToken, ProgressReporter};

/// What a job's work is lent on its thread ([`Ed::spawn_job`]).
pub struct JobCtx<'a> {
    inner: &'a edom_core::jobs::JobCtx,
}

impl JobCtx<'_> {
    pub(crate) fn new(inner: &edom_core::jobs::JobCtx) -> JobCtx<'_> {
        JobCtx { inner }
    }

    /// The job's number.
    pub fn id(&self) -> JobId {
        self.inner.id()
    }

    /// Its cancel token: cancelled by [`Ed::cancel_job`], when its package is disabled,
    /// and, for a job with progress, as a reporter's is (`C-g`, `progress-cancel`).
    pub fn token(&self) -> &CancelToken {
        self.inner.token()
    }

    /// Whether the job was asked to stop.
    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    /// Its progress reporter, for a job made with [`Job::progress`].
    pub fn reporter(&self) -> Option<&ProgressReporter> {
        self.inner.reporter()
    }

    /// Run `f` on the editor's thread at its next poll, after what the job posted before
    /// and before its `then`.
    pub fn post(&self, f: impl FnOnce(&mut Ed) + Send + 'static) {
        self.inner.post(move |editor| f(&mut Ed::new(editor)));
    }

    /// A poster for this job, to hand a thread the work starts.
    pub fn poster(&self) -> Poster {
        Poster {
            inner: self.inner.poster(),
        }
    }
}

/// Hands closures to the editor's thread for one job or one package, from any thread.
#[derive(Clone)]
pub struct Poster {
    inner: edom_core::jobs::Poster,
}

impl Poster {
    pub(crate) fn new(inner: edom_core::jobs::Poster) -> Poster {
        Poster { inner }
    }

    /// Run `f` on the editor's thread at its next poll, as the package that made the
    /// poster; nothing runs once that package is disabled or the job has ended.
    pub fn post(&self, f: impl FnOnce(&mut Ed) + Send + 'static) {
        self.inner.post(move |editor| f(&mut Ed::new(editor)));
    }
}

impl std::fmt::Debug for Poster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Poster")
    }
}
