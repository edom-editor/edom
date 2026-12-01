//! Files and projects: visiting and saving files, paths, projects, their environments and trust.

use super::*;

/// # Files and projects
///
/// Visiting and saving files, paths, projects, their environments and trust.
impl Ed<'_> {
    /// A file name as the owner is shown it: a local path with the home as `~`, a remote
    /// name without the default user and port (R11).
    pub fn shown_file_name(&self, name: &FileName) -> String {
        match name {
            FileName::Local(path) => self.core().abbreviate_path(path),
            FileName::Remote(remote) => self.core().shown_remote_name(remote),
        }
    }

    /// [`Ed::default_directory`] when it is a directory here; `None` when it is on a host:
    /// what a package that works only on this machine's files asks (it then does nothing).
    pub fn local_default_directory(&self, buffer: BufferId) -> Option<PathBuf> {
        match self.core().default_directory_name(buffer) {
            FileName::Local(dir) => Some(dir),
            FileName::Remote(_) => None,
        }
    }

    /// Ask `dir`'s host for the nearest directory at or above it holding one of `markers`,
    /// and call `then` with it when it comes (at once when it is known): `Err` when the
    /// host could not be asked (R86, R125). Returns at once.
    pub fn find_remote_root(
        &mut self,
        dir: &edom_core::remote::RemoteName,
        markers: &[&str],
        then: impl FnOnce(&mut Ed<'_>, Result<Option<edom_core::remote::RemoteName>, String>)
            + Send
            + Sync
            + 'static,
    ) {
        self.core_mut().remote_find_root(
            dir,
            markers,
            Box::new(move |editor, found| then(&mut Ed::new(editor), found)),
        )
    }

    /// What remote file `name` is on its host, not following a link (a link is
    /// [`FileKind::Other`](crate::fs::FileKind)), `None` when nothing is there; `then`
    /// gets it on the editor's thread. With `connect` false only over a connection that
    /// is up, for what a package looks at by itself (a mode line). Returns at once
    /// (spec/platform/remote-files.md#R196).
    pub fn remote_file_kind(
        &mut self,
        name: &edom_core::remote::RemoteName,
        connect: bool,
        then: impl FnOnce(&mut Ed<'_>, Result<Option<crate::fs::FileKind>, crate::fs::FsError>)
            + Send
            + Sync
            + 'static,
    ) {
        self.core_mut().remote_file_kind(
            name,
            connect,
            Box::new(move |editor, got| then(&mut Ed::new(editor), got)),
        )
    }

    /// The bytes of remote file `name`, at most `max` (past it `TooLarge`), `None` when
    /// there is no such file. Returns at once (R197).
    pub fn remote_read_small(
        &mut self,
        name: &edom_core::remote::RemoteName,
        max: u64,
        connect: bool,
        then: impl FnOnce(&mut Ed<'_>, Result<Option<Vec<u8>>, crate::fs::FsError>)
            + Send
            + Sync
            + 'static,
    ) {
        self.core_mut().remote_read_small(
            name,
            max,
            connect,
            Box::new(move |editor, got| then(&mut Ed::new(editor), got)),
        )
    }

    /// Write `bytes` to a new file of its own in remote directory `dir`
    /// (`PREFIX-STAMP-N.SUFFIX`, created only where no file is, mode 0600), and give its
    /// name to `then`. What a program on the host is to read (a patch for `git apply`);
    /// the caller removes it when the program is done. Returns at once (R198).
    pub fn remote_write_new_file(
        &mut self,
        dir: &edom_core::remote::RemoteName,
        prefix: &str,
        suffix: &str,
        bytes: Vec<u8>,
        then: impl FnOnce(&mut Ed<'_>, Result<edom_core::remote::RemoteName, crate::fs::FsError>)
            + Send
            + Sync
            + 'static,
    ) {
        self.core_mut().remote_write_new_file(
            dir,
            prefix,
            suffix,
            bytes,
            Box::new(move |editor, got| then(&mut Ed::new(editor), got)),
        )
    }

    /// Replace remote file `name` with `bytes` atomically, keeping its mode; a link there
    /// is refused. Returns at once (R199).
    pub fn remote_write_file(
        &mut self,
        name: &edom_core::remote::RemoteName,
        bytes: Vec<u8>,
        then: impl FnOnce(&mut Ed<'_>, Result<(), crate::fs::FsError>) + Send + Sync + 'static,
    ) {
        self.core_mut().remote_write_file(
            name,
            bytes,
            Box::new(move |editor, got| then(&mut Ed::new(editor), got)),
        )
    }

    /// Remove remote file `name` (a link itself); none there is not an error. Returns at
    /// once (R200).
    pub fn remote_remove_file(
        &mut self,
        name: &edom_core::remote::RemoteName,
        then: impl FnOnce(&mut Ed<'_>, Result<(), crate::fs::FsError>) + Send + Sync + 'static,
    ) {
        self.core_mut().remote_remove_file(
            name,
            Box::new(move |editor, got| then(&mut Ed::new(editor), got)),
        )
    }

    /// The buffer visiting `name`, here or on its host (a remote one is read off the
    /// editor's thread and fills when its text comes, spec/platform/remote-files.md#R53).
    /// For a name the package made from what the owner chose or from a program on that
    /// host (R92), never from a local program's text (R161). It does not become current.
    pub fn visit_file_name(&mut self, name: &FileName) -> Result<BufferId, WireError> {
        match name {
            FileName::Local(path) => self.core_mut().visit_local_file(path),
            FileName::Remote(remote) => self.core_mut().visit_remote_file(remote),
        }
    }

    /// [`Ed::visit_file_name`] with point at the start of line `line` (1-based; past the
    /// last line, the last): for a file on a host, put there when its text comes
    /// (spec/platform/remote-files.md#R201). It does not become current.
    pub fn visit_file_name_at_line(
        &mut self,
        name: &FileName,
        line: usize,
    ) -> Result<BufferId, WireError> {
        match name {
            FileName::Local(path) => {
                let id = self.core_mut().visit_local_file(path)?;
                let leaf = self.buf(id)?;
                let line = line
                    .saturating_sub(1)
                    .min(leaf.len_lines().saturating_sub(1));
                let pos = leaf.line_start(line);
                self.set_point(id, pos)?;
                Ok(id)
            }
            FileName::Remote(remote) => self.core_mut().visit_remote_file_at_line(remote, line),
        }
    }
}
