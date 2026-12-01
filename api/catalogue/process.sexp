;; process.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Processes"
       ""
       "Programs through the process choke point, and long jobs' progress."))

(operation start-process-to
  (doc "`start_process` for a core feature that reads the events itself: what the"
       "process prints and how it ends are sent to `sink`, in order, from the process's"
       "reader threads, and never appear in `take_process_events`. The background"
       "waker is not called: the feature's own reader of `sink` calls it. The feature calls"
       "[`Ed::process_forget`] once it has seen the exit.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (hand "ed/process.rs" "start_process_to")
        (signature "(&mut self, command: &ProcessCommand, principal: &crate::process::Principal, sink: Sender<ProcessEvent>) -> Result<ProcessId, ProcessError>")))

(operation ed-process-send
  (doc "Write `bytes` to the standard input of `process`. Returns at once; the bytes are"
       "written by a thread of the process's own, in order.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "process_send")
        (signature "(&mut self, process: ProcessId, bytes: &[u8]) -> Result<(), WireError>")))

(operation process-forget
  (doc "Forget `process`, which was started with [`Ed::start_process_to`] and whose exit"
       "its reader has seen; one still running is killed first.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "process_forget")
        (signature "(&mut self, process: ProcessId)")))

(operation make-progress-reporter
  (doc "A progress reporter for a long job (Emacs's `make-progress-reporter`, decision"
       "0102): the mode line shows `message` (and the percent, with `range`, the least and"
       "greatest values [`crate::progress::ProgressReporter::update`] goes between) until it is done or"
       "dropped. Hand its [`crate::progress::ProgressReporter::token`] to the job: `C-g` cancels it when the"
       "owner's last command started it, a remote-control `cancel` when a request did, and"
       "`progress-cancel` always. A reporter with an empty message is not shown, and is"
       "still cancellable.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "make_progress_reporter")
        (signature "(&mut self, message: &str, range: Option<(i64, i64)>) -> crate::progress::ProgressReporter")))

(operation spawn-job
  (doc "Run `work` on a thread of its own, then `then` with what it returned on the"
       "editor's thread (spec/packages/model.md#R28). What the work posts"
       "([`crate::job::JobCtx::post`]) runs before `then`, in order. Neither runs once the"
       "package is disabled (R30). Fails only when no thread can be started.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (hand "ed/process.rs" "spawn_job")
        (signature "<T: Send + 'static>(&mut self, job: crate::job::Job, work: impl FnOnce(&crate::job::JobCtx<'_>) -> T + Send + 'static, then: impl FnOnce(&mut Ed, T) + Send + 'static) -> Result<crate::job::JobId, WireError>")))

(operation run-soon
  (doc "Run `f` on the editor's thread at the next poll (R29): an answer known now that"
       "must arrive as a job's would, after the caller has returned.")
  (effect local) (decide none) (answer async) (wire none)
  (rust (hand "ed/process.rs" "run_soon")
        (signature "(&mut self, f: impl FnOnce(&mut Ed) + Send + 'static)")))

(operation job-poster
  (doc "A poster for a thread that lives as long as the package (a server's reader), and the"
       "token that is cancelled when the package is disabled (R30).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/process.rs" "job_poster")
        (signature "(&mut self) -> (crate::job::Poster, crate::job::CancelToken)")))

(operation cancel-job
  (doc "Ask job `id` to stop: its token is cancelled, and its `then` still runs with what its"
       "work returns. Returns whether it was running.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "cancel_job")
        (signature "(&mut self, id: crate::job::JobId) -> bool")))

(operation job-running
  (doc "Whether job `id` has not ended.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "job_running")
        (signature "(&self, id: crate::job::JobId) -> bool")))

(operation compilation-start
  (doc "Emacs's `compilation-start` (spec/packages/model.md#R45): run `compile` as a job,"
       "what it prints kept (its last part) and shown in the buffer of its name, then"
       "`after` on the job's thread with how it ended, then `then` on the editor's thread,"
       "unless a later run of the name replaced it. A run of the name before is stopped.")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/process.rs" "compilation_start")
        (signature "<T: Send + 'static>(&mut self, compile: crate::compile::Compile, after: impl FnOnce(&crate::compile::CompileEnd) -> T + Send + 'static, then: impl FnOnce(&mut Ed, crate::compile::CompileEnd, T) + Send + 'static) -> Result<crate::job::JobId, WireError>")))

(operation compilation-kill
  (doc "Stop the run of `name`; whether one ran.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "compilation_kill")
        (signature "(&mut self, name: &str) -> bool")))

(operation compilation-running
  (doc "Whether a run of `name` runs.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "compilation_running")
        (signature "(&self, name: &str) -> bool")))

(operation compilation-output
  (doc "What the last run of `name` printed, as kept.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "compilation_output")
        (signature "(&self, name: &str) -> Option<&str>")))

(operation compilation-buffer
  (doc "The buffer of `name`, if it is there.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "compilation_buffer")
        (signature "(&self, name: &str) -> Option<BufferId>")))

(operation compilation-show
  (doc "The buffer of `name`, made if it is not there (read-only, in the current"
       "workspace), with what the last run printed.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "compilation_show")
        (signature "(&mut self, name: &str) -> Result<BufferId, WireError>")))

(operation progress-reporters
  (doc "The jobs reporting progress that run now, oldest first.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "progress_reporters")
        (signature "(&self) -> Vec<crate::progress::ProgressInfo>")))

(operation cancel-progress
  (doc "Cancel the running job `id`. Returns whether there was one not cancelled yet.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "cancel_progress")
        (signature "(&mut self, id: u64) -> bool")))

(section
  (doc "# Processes: requests of a runtime"
       ""
       "The programs a Lisp runtime runs (docs/reference/protocol.md §7), each for the"
       "principal whose code asks and reached only by it (spec/platform/processes.md#R76)."))

(operation process-start
  (doc "Start `program` with `args` in `dir` with `env` added (version 4), decided for the"
       "asking principal and its chain (principals R83). Answered with the process's id;"
       "its output and its end come as `process-output` and `process-exit`.")
  (args (program program) (args (list-of string)) (dir (or path nil)) (env value))
  (returns process)
  (effect external) (decide start-program) (answer sync) (wire request)
  (rust none "a native package starts programs as itself, start-process-to")
  (dispatch (core start-process "start_process"
                  "(&mut self, command: &ProcessCommand, principal: &Principal) -> Result<ProcessId, ProcessError>"))
  (since 4))

(operation process-send
  (doc "Write `data` to the standard input of `process` (version 4).")
  (args (process process) (data string))
  (returns bool)
  (effect external) (decide none) (answer sync) (wire request)
  (rust none "Ed::process_send, ed-process-send, which the binding calls")
  (dispatch (ed process-send "process_send"
                "(&mut self, process: ProcessId, bytes: &[u8]) -> Result<(), WireError>"))
  (since 4))

(operation process-close
  (doc "Close the standard input of `process` (version 4).")
  (args (process process))
  (returns bool)
  (effect external) (decide none) (answer sync) (wire request)
  (rust none "a native package's process handle closes its input")
  (dispatch (core process-close "process_close_input"
                  "(&mut self, process: ProcessId) -> Result<(), WireError>"))
  (since 4))

(operation process-kill
  (doc "Stop `process` (version 4).")
  (args (process process))
  (returns bool)
  (effect external) (decide none) (answer sync) (wire request)
  (rust none "a native package's process handle stops it")
  (dispatch (core process-kill "process_kill"
                  "(&mut self, process: ProcessId) -> Result<(), WireError>"))
  (since 4))
