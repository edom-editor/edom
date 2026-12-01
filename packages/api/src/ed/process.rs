//! Processes: programs through the process choke point, and waking the editor from another thread.

use super::*;

/// # Processes
///
/// Programs through the process choke point, and long jobs' progress.
impl Ed<'_> {
    /// `start_process` for a core feature that reads the events itself: what the
    /// process prints and how it ends are sent to `sink`, in order, from the process's
    /// reader threads, and never appear in `take_process_events`. The background
    /// waker is not called: the feature's own reader of `sink` calls it. The feature calls
    /// [`Ed::process_forget`] once it has seen the exit.
    pub fn start_process_to(
        &mut self,
        command: &ProcessCommand,
        principal: &crate::process::Principal,
        sink: Sender<ProcessEvent>,
    ) -> Result<ProcessId, ProcessError> {
        self.core_mut()
            .start_process_to(command, &(*principal).into(), sink)
    }

    /// Run `work` on a thread of its own, then `then` with what it returned on the
    /// editor's thread (spec/packages/model.md#R28). What the work posts
    /// ([`crate::job::JobCtx::post`]) runs before `then`, in order. Neither runs once the
    /// package is disabled (R30). Fails only when no thread can be started.
    pub fn spawn_job<T: Send + 'static>(
        &mut self,
        job: crate::job::Job,
        work: impl FnOnce(&crate::job::JobCtx<'_>) -> T + Send + 'static,
        then: impl FnOnce(&mut Ed, T) + Send + 'static,
    ) -> Result<crate::job::JobId, WireError> {
        self.core_mut().spawn_job(
            job,
            move |ctx| work(&crate::job::JobCtx::new(ctx)),
            move |editor, value| then(&mut Ed::new(editor), value),
        )
    }

    /// Run `f` on the editor's thread at the next poll (R29): an answer known now that
    /// must arrive as a job's would, after the caller has returned.
    pub fn run_soon(&mut self, f: impl FnOnce(&mut Ed) + Send + 'static) {
        self.core_mut()
            .run_soon(move |editor| f(&mut Ed::new(editor)))
    }

    /// A poster for a thread that lives as long as the package (a server's reader), and the
    /// token that is cancelled when the package is disabled (R30).
    pub fn job_poster(&mut self) -> (crate::job::Poster, crate::job::CancelToken) {
        let (poster, token) = self.core_mut().job_poster();
        (crate::job::Poster::new(poster), token)
    }

    /// Emacs's `compilation-start` (spec/packages/model.md#R45): run `compile` as a job,
    /// what it prints kept (its last part) and shown in the buffer of its name, then
    /// `after` on the job's thread with how it ended, then `then` on the editor's thread,
    /// unless a later run of the name replaced it. A run of the name before is stopped.
    pub fn compilation_start<T: Send + 'static>(
        &mut self,
        compile: crate::compile::Compile,
        after: impl FnOnce(&crate::compile::CompileEnd) -> T + Send + 'static,
        then: impl FnOnce(&mut Ed, crate::compile::CompileEnd, T) + Send + 'static,
    ) -> Result<crate::job::JobId, WireError> {
        self.core_mut()
            .compilation_start(compile.into(), after, move |editor, end, made| {
                then(&mut Ed::new(editor), end, made)
            })
    }
}
