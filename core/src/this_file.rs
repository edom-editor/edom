//! Commands on the file the current buffer visits, as Doom Emacs has them: `move-this-file`,
//! `copy-this-file` and `delete-this-file` (bound by an init file, not by edom). See
//! docs/design/decisions/files.md, FILES-0015. And `copy-file-to-clipboard`, the Finder's
//! Copy (FILES-0026).

use std::path::{Path, PathBuf};

use edom_protocol::{BufferId, Effect, Value, WireError};

use crate::command::Command;
use crate::command::Invocation;
use crate::editor::Editor;
use crate::files::{FILE_ERROR, NO_FILE};
use crate::fs::{FileKind, FsError};
use crate::here;
use crate::minibuffer::{AfterPrompt, BAD_INPUT};

fn not_visiting() -> WireError {
    WireError::new(NO_FILE, "Buffer is not visiting any file")
}

fn file_error(error: &FsError) -> WireError {
    WireError::new(FILE_ERROR, error.message.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Move,
    Copy,
}

impl Editor {
    /// The file `buffer` visits, which must be a file on disk.
    fn this_file(&self, buffer: BufferId) -> Result<PathBuf, WireError> {
        let path = self
            .buffer_file(buffer)
            .ok_or_else(not_visiting)?
            .to_owned();
        match self.broker.files().metadata(&path) {
            Ok(metadata) if metadata.kind == FileKind::File => Ok(path),
            _ => Err(not_visiting()),
        }
    }

    /// Where `answer`, typed at a prompt opened from `buffer`, puts `file`. A directory (one
    /// that exists, or a name that ends in `/`) keeps the file's name.
    fn destination(
        &self,
        buffer: BufferId,
        file: &Path,
        answer: &str,
    ) -> Result<PathBuf, WireError> {
        if answer.is_empty() {
            return Err(WireError::new(BAD_INPUT, "Empty file name"));
        }
        let path = self.expand_path(answer, &self.default_directory(buffer));
        let into = answer.ends_with('/')
            || self
                .broker
                .files()
                .metadata(&path)
                .is_ok_and(|m| m.kind == FileKind::Dir);
        match (into, file.file_name()) {
            (true, Some(name)) => Ok(path.join(name)),
            _ => Ok(path),
        }
    }

    /// Move or copy the file of `buffer` to where `answer` says. An existing file there is
    /// replaced after a yes; a file another buffer visits is refused.
    fn transfer_this_file(
        &mut self,
        buffer: BufferId,
        answer: &str,
        how: Transfer,
    ) -> Result<(), WireError> {
        let from = self.this_file(buffer)?;
        let to = self.destination(buffer, &from, answer)?;
        let shown = self.abbreviate_path(&to);
        if self.canonical_of(&to) == self.canonical_of(&from) {
            // The same file under another spelling (case or normalization on APFS, or a
            // link to its directory): a move that changes how the name is written renames
            // it; anything else is the file itself (spec/core/files.md#R87).
            let respelled = to.file_name() != from.file_name();
            if respelled && how == Transfer::Move {
                return self.do_transfer(&from, &to, how, false);
            }
            let name = from
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(WireError::new(
                FILE_ERROR,
                if respelled {
                    format!("Cannot copy {name} onto itself")
                } else {
                    format!("{shown} is the file itself")
                },
            ));
        }
        if let Some(other) = self.find_file_buffer(&to) {
            return Err(WireError::new(
                FILE_ERROR,
                format!(
                    "Buffer {} is visiting {shown}",
                    self.buffer_name(other).unwrap_or("")
                ),
            ));
        }
        match self.broker.files().metadata(&to) {
            Ok(metadata) if metadata.kind != FileKind::File => Err(WireError::new(
                FILE_ERROR,
                format!("{shown} is not a regular file"),
            )),
            Ok(_) => {
                let verb = match how {
                    Transfer::Move => "rename",
                    Transfer::Copy => "copy",
                };
                let question = format!("File {shown} already exists; {verb} to it anyway?");
                self.confirm(&question, move |ed| {
                    ed.do_transfer(&from, &to, how, true)?;
                    Ok(AfterPrompt::Done)
                })
            }
            Err(_) => self.do_transfer(&from, &to, how, false),
        }
    }

    fn do_transfer(
        &mut self,
        from: &Path,
        to: &Path,
        how: Transfer,
        replace: bool,
    ) -> Result<(), WireError> {
        // A save handed over before must land before the file moves, not at the old path
        // after it (R73).
        self.saves_wait()?;
        if let Some(parent) = to.parent() {
            self.broker
                .files()
                .create_dir_all(parent)
                .map_err(|e| file_error(&e))?;
        }
        let shown = self.abbreviate_path(to);
        match how {
            Transfer::Move => {
                // A file at `to` is replaced atomically.
                self.broker
                    .files()
                    .rename(from, to)
                    .map_err(|e| file_error(&e))?;
                self.files_moved(from, to);
                self.files_changed();
                self.set_message(format!("File moved to \"{shown}\""));
            }
            Transfer::Copy => {
                if replace {
                    self.broker
                        .files()
                        .remove_file(to)
                        .map_err(|e| file_error(&e))?;
                }
                self.broker
                    .files()
                    .copy_tree(from, to)
                    .map_err(|e| file_error(&e))?;
                // A history kept for a file that was there is not the copy's.
                let _ = self.undo_history_purge(to);
                self.files_changed();
                self.open_file(to)?;
                self.set_message(format!("File copied to \"{shown}\""));
            }
        }
        Ok(())
    }

    /// Delete the file at `path` (the one `buffer` visits without it) after a yes, and
    /// remove the buffers that visit it.
    fn delete_this_file(&mut self, buffer: BufferId, path: Option<&str>) -> Result<(), WireError> {
        let path = match path {
            Some(answer) if !answer.is_empty() => {
                // Not a file here named from a buffer on a host (remote-files R163).
                self.expand_path(answer, &self.directory_here(buffer, "delete-this-file")?)
            }
            _ => self
                .buffer_file(buffer)
                .ok_or_else(not_visiting)?
                .to_owned(),
        };
        let shown = self.abbreviate_path(&path);
        match self.broker.files().metadata(&path) {
            Err(_) => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("File doesn't exist: {}", path.display()),
                ));
            }
            Ok(metadata) if metadata.kind == FileKind::Dir => {
                return Err(WireError::new(
                    FILE_ERROR,
                    format!("{shown} is a directory"),
                ));
            }
            Ok(_) => {}
        }
        let buffers = self.buffers_visiting_path(&path);
        let question = match buffers.iter().any(|id| self.buffer_modified(*id)) {
            true => format!("Really delete \"{shown}\" and discard its unsaved changes?"),
            false => format!("Really delete \"{shown}\"?"),
        };
        self.confirm(&question, move |ed| {
            // A save in flight would bring the file back after it is deleted (R73).
            ed.saves_wait()?;
            ed.broker
                .files()
                .remove_file(&path)
                .map_err(|e| file_error(&e))?;
            for id in ed.buffers_visiting_path(&path) {
                // Its auto-save file goes too, this run's or an earlier one's: the owner
                // chose to lose the text (R77).
                ed.auto_save_forget(id, true);
                let _ = ed.remove_buffer(id);
            }
            let _ = ed.undo_history_purge(&path);
            ed.recent_files_forget(&path);
            ed.files_changed();
            ed.set_message(format!("Deleted \"{shown}\""));
            Ok(AfterPrompt::Done)
        })
    }
}

/// The string a command was given as its first argument, if any.
fn string_arg(inv: &Invocation) -> Result<Option<&str>, WireError> {
    match inv.args.first() {
        None => Ok(None),
        Some(Value::Str(text)) => Ok(Some(text)),
        Some(other) => Err(WireError::new(
            BAD_INPUT,
            format!("{} takes a string, not {other:?}", inv.command),
        )),
    }
}

pub(crate) fn install(ed: &mut Editor) {
    use Effect::External;

    ed.define_command(
        Command::new(
            "move-this-file",
            External,
            "Read a path in the minibuffer and move the buffer's file there; the buffer visits it \
             there, with its unsaved changes, undo history and language server document. A \
             directory keeps the file's name, missing directories are created, and an existing \
             file is replaced after a yes. Refuses a buffer that visits no file on disk. Given a \
             path as an argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| {
            ed.this_file(inv.buffer)?;
            match string_arg(inv)? {
                Some(answer) => ed.transfer_this_file(inv.buffer, answer, Transfer::Move),
                None => ed.prompt_for_path("Move file to: ", inv.buffer, "move-this-file"),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "copy-this-file",
            External,
            "Read a path in the minibuffer, copy the buffer's file there and visit the copy. The \
             file on disk is copied, not unsaved changes in the buffer. A directory keeps the \
             file's name, missing directories are created, and an existing file is replaced \
             after a yes. Refuses a buffer that visits no file on disk. Given a path as an \
             argument, does not read one.",
            here!(),
        )
        .run(|ed, inv| {
            ed.this_file(inv.buffer)?;
            match string_arg(inv)? {
                Some(answer) => ed.transfer_this_file(inv.buffer, answer, Transfer::Copy),
                None => ed.prompt_for_path("Copy file to: ", inv.buffer, "copy-this-file"),
            }
        }),
    );
    ed.define_command(
        Command::new(
            "copy-file-to-clipboard",
            Effect::Local,
            "Put the buffer's file on the system clipboard as a file, as the Finder's Copy does: \
             paste it in the Finder, a mail or a chat. In a PDF or image buffer, the file shown; \
             in dired, the marked files or the one at point. The file on disk is what is pasted, \
             not unsaved changes in the buffer. copy-whole-buffer-to-clipboard copies the text.",
            here!(),
        )
        .run(|ed, inv| {
            let path = match ed.pdf_file(inv.buffer) {
                Some(path) => path.to_owned(),
                None => ed
                    .buffer_file(inv.buffer)
                    .ok_or_else(not_visiting)?
                    .to_owned(),
            };
            ed.copy_files_to_clipboard(&[path])?;
            if ed.buffer_modified(inv.buffer) {
                let said = ed.message().unwrap_or_default().to_owned();
                ed.set_message(format!("{said} (without the buffer's unsaved changes)"));
            }
            Ok(())
        }),
    );
    ed.define_command(
        Command::new(
            "delete-this-file",
            External,
            "Delete the buffer's file after a yes, and remove the buffers that visit it, with \
             their unsaved changes. Its saved undo history goes too. Given a path as an \
             argument, deletes that file instead. This cannot be undone.",
            here!(),
        )
        .run(|ed, inv| {
            let path = string_arg(inv)?;
            ed.delete_this_file(inv.buffer, path)
        }),
    );
}
