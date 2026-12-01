//! Background jobs (spec/packages/model.md#R28 to R31, decision 0179): work that must not
//! run on the editor's thread (a program, the network, a slow library) runs on a thread of
//! its own, and what it brings is handed back on the editor's thread.
//!
//! - [`Editor::spawn_job`] runs `work` on a thread with a [`JobCtx`] (its cancel token, its
//!   progress reporter if it shows one, and a way to post to the editor's thread), then
//!   `then` with what `work` returned, on the editor's thread, at the next
//!   [`Editor::poll_background`].
//! - [`JobCtx::post`] (or a [`Poster`] given to a thread the work starts) hands the editor
//!   a closure while the work still runs: a build's output as it comes, a reader's
//!   messages. What one job posts runs in the order posted, and before its `then`.
//! - [`Editor::run_soon`] runs a closure at the next poll with no thread: an answer that
//!   is known at once but must come later, as the job's would.
//! - What a package started runs as that package's code; once the package is disabled
//!   nothing of its jobs runs, and their tokens are cancelled.
//!
//! The front end's waker is called after each post, so the editor polls without waiting
//! for a frame.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::WireError;

use crate::browse::BackgroundWaker;
use crate::editor::Editor;
use crate::progress::{CancelToken, ProgressReporter};

/// A job's number, unique in the session.
pub type JobId = u64;

/// What a job hands the editor's thread.
type Posted = Box<dyn FnOnce(&mut Editor) + Send>;

struct Arrival {
    job: JobId,
    run: Posted,
    /// The job's `then`: the job is over once it has run.
    last: bool,
}

type Inbox = Arc<Mutex<VecDeque<Arrival>>>;

/// The jobs of a session: the editor's [`Editor::spawn_job`] and its inbox.
#[derive(Default)]
pub(crate) struct Jobs {
    inbox: Inbox,
    next: JobId,
    live: HashMap<JobId, Live>,
}

struct Live {
    /// The package that started it, whose code its closures run as; `None` for the core.
    package: Option<&'static str>,
    token: CancelToken,
}

/// How a job runs: its name (its thread's, and what it is called in messages) and whether
/// the mode line shows it as a progress reporter.
#[derive(Debug, Clone)]
pub struct Job {
    name: String,
    progress: Option<(String, Option<(i64, i64)>)>,
}

impl Job {
    /// A job called `name`, which shows nothing in the mode line.
    pub fn new(name: impl Into<String>) -> Job {
        Job {
            name: name.into(),
            progress: None,
        }
    }

    /// Show the job as a progress reporter saying `message` (Emacs's
    /// `make-progress-reporter`) until its work returns: `C-g`, a remote-control `cancel`
    /// and `progress-cancel` then cancel its token as they cancel any reporter's.
    pub fn progress(mut self, message: impl Into<String>) -> Job {
        self.progress = Some((message.into(), None));
        self
    }

    /// As [`Job::progress`], with the least and greatest values the reporter's
    /// [`ProgressReporter::update`] goes between, so the percent is shown too.
    pub fn progress_range(mut self, message: impl Into<String>, range: (i64, i64)) -> Job {
        self.progress = Some((message.into(), Some(range)));
        self
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Hands closures to the editor's thread for one job, from any thread. Cheap to clone.
#[derive(Clone)]
pub struct Poster {
    job: JobId,
    inbox: Inbox,
    waker: Option<BackgroundWaker>,
}

impl Poster {
    /// Run `f` on the editor's thread at its next poll, after what this job posted before.
    /// Nothing runs once the job's package is disabled or the job has ended.
    pub fn post(&self, f: impl FnOnce(&mut Editor) + Send + 'static) {
        self.push(Box::new(f), false);
    }

    fn push(&self, run: Posted, last: bool) {
        self.inbox
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Arrival {
                job: self.job,
                run,
                last,
            });
        if let Some(wake) = &self.waker {
            wake();
        }
    }
}

/// What a job's work is lent on its thread.
pub struct JobCtx {
    poster: Poster,
    token: CancelToken,
    reporter: Option<ProgressReporter>,
}

impl JobCtx {
    /// The job's number.
    pub fn id(&self) -> JobId {
        self.poster.job
    }

    /// Its cancel token: cancelled by [`Editor::cancel_job`], by its package being disabled,
    /// and, for a job with progress, as a reporter's is.
    pub fn token(&self) -> &CancelToken {
        &self.token
    }

    /// Whether the job was asked to stop.
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Its progress reporter, for a job made with [`Job::progress`].
    pub fn reporter(&self) -> Option<&ProgressReporter> {
        self.reporter.as_ref()
    }

    /// [`Poster::post`] for this job.
    pub fn post(&self, f: impl FnOnce(&mut Editor) + Send + 'static) {
        self.poster.post(f);
    }

    /// A poster for this job, to hand a thread the work starts.
    pub fn poster(&self) -> Poster {
        self.poster.clone()
    }
}

impl Editor {
    /// Run `work` on a thread of its own and then `then` with what it returned, on the
    /// editor's thread at the next poll (spec/packages/model.md#R28). What a package starts
    /// runs as that package; once it is disabled, neither what the job posts nor `then`
    /// runs (R30). Fails only when no thread can be started; `then` never runs then.
    pub fn spawn_job<T: Send + 'static>(
        &mut self,
        job: Job,
        work: impl FnOnce(&JobCtx) -> T + Send + 'static,
        then: impl FnOnce(&mut Editor, T) + Send + 'static,
    ) -> Result<JobId, WireError> {
        let (id, poster) = self.job_begin();
        let reporter = job
            .progress
            .as_ref()
            .map(|(message, range)| self.make_progress_reporter(message, *range));
        let token = reporter
            .as_ref()
            .map_or_else(CancelToken::new, |r| r.token().clone());
        self.jobs.live.insert(
            id,
            Live {
                package: self.job_package(),
                token: token.clone(),
            },
        );
        let ctx = JobCtx {
            poster,
            token,
            reporter,
        };
        let spawned = std::thread::Builder::new()
            .name(format!("edom-{}", job.name))
            .spawn(move || {
                let value = work(&ctx);
                if let Some(reporter) = &ctx.reporter {
                    reporter.done();
                }
                ctx.poster
                    .push(Box::new(move |editor| then(editor, value)), true);
            });
        match spawned {
            Ok(_) => Ok(id),
            Err(error) => {
                if let Some(live) = self.jobs.live.remove(&id) {
                    live.token.cancel();
                }
                Err(WireError::new(
                    "process-failed",
                    format!("Cannot start {}: {error}", job.name),
                ))
            }
        }
    }

    /// Run `f` on the editor's thread at the next poll, as the package running now
    /// (spec/packages/model.md#R29): an answer known at once that must arrive as a job's
    /// would. It does not run once that package is disabled.
    pub fn run_soon(&mut self, f: impl FnOnce(&mut Editor) + Send + 'static) {
        let (id, poster) = self.job_begin();
        self.jobs.live.insert(
            id,
            Live {
                package: self.job_package(),
                token: CancelToken::new(),
            },
        );
        poster.push(Box::new(f), true);
    }

    /// A poster that runs closures as the package running now until it is disabled, for a
    /// thread that lives as long as the package (a server's reader): unlike a job's, it
    /// never ends by itself. Its token is cancelled when the package is disabled.
    pub fn job_poster(&mut self) -> (Poster, CancelToken) {
        let (id, poster) = self.job_begin();
        let token = CancelToken::new();
        self.jobs.live.insert(
            id,
            Live {
                package: self.job_package(),
                token: token.clone(),
            },
        );
        (poster, token)
    }

    /// The package whose code runs now: its hook, service or `enable`, else the native
    /// command running now, innermost first; `None` for the core's.
    fn job_package(&self) -> Option<&'static str> {
        self.native_package_now()
    }

    fn job_begin(&mut self) -> (JobId, Poster) {
        self.jobs.next += 1;
        let id = self.jobs.next;
        let poster = Poster {
            job: id,
            inbox: self.jobs.inbox.clone(),
            waker: self.broker.waker(),
        };
        (id, poster)
    }

    /// Ask job `id` to stop: its token is cancelled; its `then` still runs, with what its
    /// work returns. Returns whether it was running.
    pub fn cancel_job(&mut self, id: JobId) -> bool {
        match self.jobs.live.get(&id) {
            Some(live) => {
                live.token.cancel();
                true
            }
            None => false,
        }
    }

    /// Whether job `id` has not ended: its `then` has not run.
    pub fn job_running(&self, id: JobId) -> bool {
        self.jobs.live.contains_key(&id)
    }

    /// Run what the jobs posted, in order. From [`Editor::poll_background`].
    pub(crate) fn jobs_poll(&mut self) -> bool {
        let mut changed = false;
        // What is there now: what these post comes at the next poll, so a job that posts
        // without pause cannot hold the editor here.
        let arrived = std::mem::take(
            &mut *self
                .jobs
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for arrival in arrived {
            // Checked for each: what ran before may have disabled its package.
            let Some(package) = self.jobs.live.get(&arrival.job).map(|l| l.package) else {
                continue;
            };
            if arrival.last {
                self.jobs.live.remove(&arrival.job);
            }
            changed = true;
            match package {
                Some(key) => self.run_as_package(key, arrival.run),
                None => (arrival.run)(self),
            }
        }
        changed
    }

    /// Package `key` was disabled: its jobs are cancelled and nothing of them runs.
    pub(crate) fn jobs_forget_package(&mut self, key: &str) {
        self.jobs.live.retain(|_, live| {
            if live.package == Some(key) {
                live.token.cancel();
                false
            } else {
                true
            }
        });
    }
}
