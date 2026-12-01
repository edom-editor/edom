;; file.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Files and projects"
       ""
       "Visiting and saving files, paths, projects, their environments and trust."))

(operation buffer-file
  (doc "The file a buffer visits, as an absolute path here. `None` for a buffer that visits"
       "a file on another machine as well as for one that visits none: a package not taught"
       "about hosts then treats a remote buffer as a buffer without a file, and does nothing"
       "to the wrong machine (spec/platform/remote-files.md#R12). [`Ed::buffer_file_name`]"
       "sees both.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_file")
        (signature "(&self, id: BufferId) -> Option<&Path>")))

(operation buffer-file-name
  (doc "The file a buffer visits, here or on a host (§3.5 of spec/platform/remote-files.md).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_file_name")
        (signature "(&self, id: BufferId) -> Option<FileName>")))

(operation parse-file-name
  (doc "Parse a file name that enters edom here (a package's string): a remote name"
       "(`/ssh:me@devbox:/path`), or a local one (R1 to R8).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "parse_file_name")
        (signature "(&self, text: &str) -> Result<FileName, WireError>")))

(operation expand-file-name
  (doc "What a string typed at a file prompt names, relative to `dir` (here or on a host):"
       "what precedes a `//` or a `/~/` is dropped, host and all (R5).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "expand_file_name")
        (signature "(&self, input: &str, dir: &FileName) -> Result<FileName, WireError>")))

(operation shown-file-name
  (doc "A file name as the owner is shown it: a local path with the home as `~`, a remote"
       "name without the default user and port (R11).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/file.rs" "shown_file_name")
        (signature "(&self, name: &FileName) -> String")))

(operation buffer-line-ending
  (doc "The line endings a visiting buffer is saved with.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_line_ending")
        (signature "(&self, id: BufferId) -> Option<LineEnding>")))

(operation find-file-buffer
  (doc "The buffer that visits `path`, by whatever name the file is reached.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "find_file_buffer")
        (signature "(&self, path: impl AsRef<Path>) -> Option<BufferId>")))

(operation default-directory
  (doc "The directory relative paths are resolved against in `buffer`: the directory of its"
       "file, a terminal's, a version control view's repository (as magit's"
       "`default-directory`), or the process's working directory; for a buffer of a file"
       "or directory on a host, that directory there (a [`FileName::Remote`],"
       "spec/platform/remote-files.md#R59). Each caller decides what a remote one means.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "default_directory")
        (signature "(&self, buffer: BufferId) -> FileName")
        (core "default_directory_name")))

(operation local-default-directory
  (doc "[`Ed::default_directory`] when it is a directory here; `None` when it is on a host:"
       "what a package that works only on this machine's files asks (it then does nothing).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/file.rs" "local_default_directory")
        (signature "(&self, buffer: BufferId) -> Option<PathBuf>")))

(operation process-directory
  (doc "The directory a program started for `buffer` runs in, as the process choke point"
       "takes it: a local path, or a remote directory's canonical name as text, which makes"
       "the program run on that host (spec/platform/remote-files.md#R87). Join a relative"
       "path a program printed to it with [`printed_path`](crate::printed_path).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "process_directory")
        (signature "(&self, buffer: BufferId) -> PathBuf")))

(operation remote-root
  (doc "The root of remote directory `dir` for `markers` (`.git`, `.jj`, ...) if its host"
       "said it already this run: `Some(None)` when there is none (R86). Never asks.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "remote_root")
        (signature "(&self, dir: &edom_core::remote::RemoteName, markers: &[&str]) -> Option<Option<edom_core::remote::RemoteName>>")
        (core "remote_root_known")))

(operation find-remote-root
  (doc "Ask `dir`'s host for the nearest directory at or above it holding one of `markers`,"
       "and call `then` with it when it comes (at once when it is known): `Err` when the"
       "host could not be asked (R86, R125). Returns at once.")
  (effect local) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "find_remote_root")
        (signature "(&mut self, dir: &edom_core::remote::RemoteName, markers: &[&str], then: impl FnOnce(&mut Ed<'_>, Result<Option<edom_core::remote::RemoteName>, String>) + Send + Sync + 'static)")))

(operation remote-file-kind
  (doc "What remote file `name` is on its host, not following a link (a link is"
       "[`FileKind::Other`](crate::fs::FileKind)), `None` when nothing is there; `then`"
       "gets it on the editor's thread. With `connect` false only over a connection that"
       "is up, for what a package looks at by itself (a mode line). Returns at once"
       "(spec/platform/remote-files.md#R196).")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "remote_file_kind")
        (signature "(&mut self, name: &edom_core::remote::RemoteName, connect: bool, then: impl FnOnce(&mut Ed<'_>, Result<Option<crate::fs::FileKind>, crate::fs::FsError>) + Send + Sync + 'static)")))

(operation remote-read-small
  (doc "The bytes of remote file `name`, at most `max` (past it `TooLarge`), `None` when"
       "there is no such file. Returns at once (R197).")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "remote_read_small")
        (signature "(&mut self, name: &edom_core::remote::RemoteName, max: u64, connect: bool, then: impl FnOnce(&mut Ed<'_>, Result<Option<Vec<u8>>, crate::fs::FsError>) + Send + Sync + 'static)")))

(operation remote-write-new-file
  (doc "Write `bytes` to a new file of its own in remote directory `dir`"
       "(`PREFIX-STAMP-N.SUFFIX`, created only where no file is, mode 0600), and give its"
       "name to `then`. What a program on the host is to read (a patch for `git apply`);"
       "the caller removes it when the program is done. Returns at once (R198).")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "remote_write_new_file")
        (signature "(&mut self, dir: &edom_core::remote::RemoteName, prefix: &str, suffix: &str, bytes: Vec<u8>, then: impl FnOnce(&mut Ed<'_>, Result<edom_core::remote::RemoteName, crate::fs::FsError>) + Send + Sync + 'static)")))

(operation remote-write-file
  (doc "Replace remote file `name` with `bytes` atomically, keeping its mode; a link there"
       "is refused. Returns at once (R199).")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "remote_write_file")
        (signature "(&mut self, name: &edom_core::remote::RemoteName, bytes: Vec<u8>, then: impl FnOnce(&mut Ed<'_>, Result<(), crate::fs::FsError>) + Send + Sync + 'static)")))

(operation remote-remove-file
  (doc "Remove remote file `name` (a link itself); none there is not an error. Returns at"
       "once (R200).")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/file.rs" "remote_remove_file")
        (signature "(&mut self, name: &edom_core::remote::RemoteName, then: impl FnOnce(&mut Ed<'_>, Result<(), crate::fs::FsError>) + Send + Sync + 'static)")))

(operation expand-path
  (doc "The path a string typed at a file prompt names. `~` is the home directory, a relative"
       "path is relative to `dir`, and, as in Emacs, whatever precedes a `//` or a `/~/` is"
       "ignored.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "expand_path")
        (signature "(&self, input: &str, dir: &Path) -> PathBuf")))

(operation abbreviate-path
  (doc "A path as shown in prompts and messages: the home directory is written `~`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "abbreviate_path")
        (signature "(&self, path: &Path) -> String")))

(operation files-moved
  (doc "The file at `from`, or a directory and what is in it, is now at `to`: the buffers"
       "visiting it visit it there, with their saved undo histories, their language and"
       "their language server document; the recent files follow.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "files_moved")
        (signature "(&mut self, from: &Path, to: &Path)")))

(operation saves-wait
  (doc "Wait until the saves handed to the save writer are written: before a package moves,"
       "copies or deletes a file a buffer may visit, so that a save handed over just before"
       "is not written to the old path afterwards (spec/core/files.md#R73). Gives up after"
       "2 s with `file-error` `A save of P is still being written` (R86): then the package"
       "must change nothing.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "saves_wait")
        (signature "(&mut self) -> Result<(), WireError>")))

(operation visit-file
  (doc "The buffer visiting the file at `path`, creating it in the current workspace if no"
       "buffer of any workspace visits the file yet. A relative path is relative to the"
       "working directory. A file that does not exist"
       "gets an empty buffer; saving it creates the file. The buffer does not become current."
       ""
       "The file's text is what the buffer is created with: loading is not a transaction and"
       "undo does not go back past it."
       ""
       "`path` is a path here whatever its text: one that looks like a host's name"
       "(`/ssh:h:/x`, from a server's `file:` URI) names nothing a package can open and"
       "never makes the core connect to a host (spec/packages/api.md#R46). A file on a host"
       "is named as a [`FileName`].")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "visit_file")
        (signature "(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError>")
        (core "visit_local_file")))

(operation visit-file-name
  (doc "The buffer visiting `name`, here or on its host (a remote one is read off the"
       "editor's thread and fills when its text comes, spec/platform/remote-files.md#R53)."
       "For a name the package made from what the owner chose or from a program on that"
       "host (R92), never from a local program's text (R161). It does not become current.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/file.rs" "visit_file_name")
        (signature "(&mut self, name: &FileName) -> Result<BufferId, WireError>")))

(operation visit-file-name-at-line
  (doc "[`Ed::visit_file_name`] with point at the start of line `line` (1-based; past the"
       "last line, the last): for a file on a host, put there when its text comes"
       "(spec/platform/remote-files.md#R201). It does not become current.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/file.rs" "visit_file_name_at_line")
        (signature "(&mut self, name: &FileName, line: usize) -> Result<BufferId, WireError>")))

(operation open-file
  (doc "[`Ed::visit_file`], and make the buffer current. If a buffer of another"
       "workspace visits the file, that workspace becomes current. A path here, as"
       "[`Ed::visit_file`] says.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "open_file")
        (signature "(&mut self, path: impl AsRef<Path>) -> Result<BufferId, WireError>")
        (core "open_local_file")))

(operation read-file
  (doc "The text of the file at `path` (relative to the working directory), read the way a"
       "visited file is: through the editor's file access, UTF-8 only, within the size"
       "limit, with CRLF line endings turned into LF. No buffer is made.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "read_file")
        (signature "(&self, path: impl AsRef<Path>) -> Result<String, WireError>")))

(operation save-buffer
  (doc "Save a buffer to the file it visits: atomically, in UTF-8, with the line endings the"
       "file had. Nothing is written when the buffer has no unsaved changes and the file"
       "exists. Fails with [`NO_FILE`] for a buffer that visits no file.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "save_buffer")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation save-buffer-unasked
  (doc "[`Ed::save_buffer`] that never asks: where it would ask whether to write over a"
       "file changed on disk, it fails (`NAME has changed since visited or saved`) and"
       "writes nothing, so `Ok` always means written (spec/core/files.md#R82).")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "save_buffer_unasked")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation write-visited
  (doc "Write a visiting buffer to its file and mark it saved: [`Ed::save_buffer`]"
       "without its checks.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "write_visited")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation after-save
  (doc "What follows a buffer's file being written, by edom or by a sync replica.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "after_save")
        (signature "(&mut self, id: BufferId)")))

(operation file-changed-since-visit
  (doc "Whether the file `id` visits was written by someone else since the buffer read or"
       "saved it: its stat differs from what the buffer last read (and, for a small file,"
       "so do its bytes). A file that is not there is not a change. Costs a `metadata`, and a"
       "read only when the stat cannot tell.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "file_changed_since_visit")
        (signature "(&self, id: BufferId) -> bool")))

(operation revert-buffer
  (doc "Replace a buffer's text with its file's, as one undoable transaction: undo brings"
       "back what the buffer held. Only the part that differs is replaced. Afterwards the"
       "buffer is unmodified.")
  (effect reversible) (decide none) (answer sync) (wire none)
  (rust (forward "revert_buffer")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation open-directory
  (doc "Show directory `dir` in the current workspace, made current: what find-file does"
       "with a directory. The package that shows directories (dired) lists it.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "open_directory")
        (signature "(&mut self, dir: &Path) -> Result<BufferId, WireError>")))

(operation note-file-opened
  (doc "A file was opened in `buffer` because somebody asked for it: it is the most recent"
       "file, and its project the most recent project.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "note_file_opened")
        (signature "(&mut self, buffer: BufferId)")))

(operation remember-jump
  (doc "Remember where point is in the current buffer's file, for `M-,` (xref-go-back)"
       "after a jump to a definition: the language server's, Agda's. Shared by them, as"
       "xref's marker stack is in Emacs.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "remember_jump")
        (signature "(&mut self)")))

(operation project-of
  (doc "The project `path`, a directory, belongs to: the nearest directory from `path`"
       "upwards that holds `.jj` or `.git`, or failing that the nearest that holds one of"
       "[`PROJECT_MARKERS`]. `None` when there is neither.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "project_of")
        (signature "(&self, path: impl AsRef<Path>) -> Option<PathBuf>")))

(operation project-root
  (doc "The directory the project commands work in when run from `buffer`: the project of"
       "the buffer's file, or the file's directory when it is in no project. For a buffer"
       "without a file it is the project its workspace was opened for"
       "(`open_project_workspace`), or else the project of the process's working"
       "directory, or that directory itself.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "project_root")
        (signature "(&self, buffer: BufferId) -> PathBuf")))

(operation buffer-project-dir
  (doc "The project of the directory of `buffer`'s file ([`Ed::project_of`]), found once"
       "per directory and kept for the editor's life, so that a mode line can ask each frame."
       "`None` for a buffer without a file and a file in no project.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_project_dir")
        (signature "(&self, buffer: BufferId) -> Option<PathBuf>")))

(operation set-project-env-provider
  (doc "Give every program the core starts the environment `provider` computes for its"
       "directory (`Some`), or stop (`None`): the envrc package's direnv.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_project_env_provider")
        (signature "(&mut self, provider: Option<Arc<dyn ProjectEnv>>)")))

(operation project-env-changed
  (doc "Say, as the project environment provider, that the environment of `root` changed:"
       "`ProjectEnvChanged` runs, so that what runs there in the old one is offered a"
       "restart.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "project_env_changed")
        (signature "(&mut self, root: &Path)")))

(operation project-env-ready
  (doc "Say, as the project environment provider, that an environment was computed:"
       "`ProjectEnvReady` runs, so that what waited for one starts.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "project_env_ready")
        (signature "(&mut self)")))

(operation project-env-on
  (doc "Whether a package gives project environments ([`Ed::set_project_env_provider`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "project_env_on")
        (signature "(&self) -> bool")))

(operation project-env-status-in
  (doc "The state of the environment of `dir` (`project_env_status`).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "project_env_status_in")
        (signature "(&self, dir: &Path) -> Option<ProjectEnvStatus>")))

(operation prepare-project-env
  (doc "Have the environment of `dir` computed in the background if it is not known or is"
       "out of date. Returns at once.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "prepare_project_env")
        (signature "(&self, dir: &Path)")))

(operation project-env-loading
  (doc "Whether the environment of `dir` is being computed: a program started there now"
       "from the editor's thread would not get it.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "project_env_loading")
        (signature "(&self, dir: &Path) -> bool")))

(operation is-trusted
  (doc "Whether code from `dir` may run ([`Trust::allows`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_trusted")
        (signature "(&self, dir: &Path) -> bool")))

(operation trusted-or-ask
  (doc "Whether code from `dir` may run. If not, and the owner has not been asked this"
       "session, ask whether to trust `dir`'s project, saying that `reason` would run there"
       "(\"rust-analyzer would run its build scripts\"). Never waits for the answer.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "trusted_or_ask")
        (signature "(&mut self, dir: &Path, reason: &str) -> bool")))

(operation untrusted-error
  (doc "The error a feature refused for want of trust in `dir` answers with.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "untrusted_error")
        (signature "(&self, dir: &Path, what: &str) -> WireError")))
