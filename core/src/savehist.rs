//! `savehist-mode`: the minibuffer's histories kept across runs, as Emacs's savehist keeps
//! them (decision MB-0008).
//!
//! Off by default. On, the histories are read from a file beside the session
//! ([`Editor::set_savehist_file`]; the app's is `minibuffer-history`), what the file holds
//! going before what this run answered, and the file is written in the background a moment
//! after each answer, with owner-only permissions. A secret prompt keeps no history (spec
//! minibuffer R43), so nothing it read reaches the file. The file:
//!
//! ```text
//! ;; The minibuffer's histories (savehist-mode). Written by edom.
//! (edom-histories (version 1)
//!   (history "query-replace-history" "oldest" "newest"))
//! ```
//!
//! A file over 16 MiB, not UTF-8, not starting with `(edom-histories`, or of another version
//! is neither read nor written over, as the picks file is.

use std::collections::HashMap;
use std::path::PathBuf;

use edom_protocol::{Sexp, WireError};

use crate::editor::Editor;
use crate::here;
use crate::picks::Writer;

/// The mode.
pub const SAVEHIST_MODE: &str = "savehist-mode";
const FILE_LIMIT: u64 = 16 * 1024 * 1024;
const VERSION: i64 = 1;

/// Where the histories are kept, and whether they are.
#[derive(Default)]
pub(crate) struct SaveHist {
    on: bool,
    file: Option<PathBuf>,
    /// The file has been read into the histories this run.
    read: bool,
    /// The file could not be read: it is left as it is.
    keep_file: bool,
    writer: Option<Writer>,
}

/// The file's text for `histories`, names sorted.
fn text(histories: &HashMap<String, Vec<String>>) -> String {
    let mut out = String::from(";; The minibuffer's histories (savehist-mode). Written by edom.\n");
    out.push_str(&format!("(edom-histories (version {VERSION})"));
    let mut names: Vec<&String> = histories.keys().collect();
    names.sort();
    for name in names {
        let entries = &histories[name];
        if entries.is_empty() {
            continue;
        }
        let items = [Sexp::sym("history"), Sexp::str(name.as_str())]
            .into_iter()
            .chain(entries.iter().map(|e| Sexp::str(e.as_str())));
        out.push_str("\n  ");
        out.push_str(&Sexp::list(items).to_string());
    }
    out.push_str(")\n");
    out
}

/// The histories a file's text holds, oldest first in each.
fn parse(text: &str) -> Result<HashMap<String, Vec<String>>, String> {
    let body: String = text
        .lines()
        .filter(|line| !line.trim_start().starts_with(";;"))
        .collect::<Vec<_>>()
        .join("\n");
    let sexp = Sexp::parse(&body).map_err(|e| e.to_string())?;
    let items = match sexp.as_list() {
        Some([head, rest @ ..]) if head.as_sym() == Some("edom-histories") => rest,
        _ => return Err("it does not start with (edom-histories".to_owned()),
    };
    let mut histories = HashMap::new();
    for item in items {
        let Some([head, rest @ ..]) = item.as_list() else {
            continue;
        };
        match head.as_sym() {
            Some("version") => {
                let version = rest.first().and_then(Sexp::as_int);
                if version != Some(VERSION) {
                    return Err(format!("version {version:?} is not {VERSION}"));
                }
            }
            Some("history") => {
                let Some((name, entries)) = rest.split_first() else {
                    continue;
                };
                let Some(name) = name.as_str() else {
                    continue;
                };
                let entries: Vec<String> = entries
                    .iter()
                    .filter_map(|e| e.as_str().filter(|e| !e.is_empty()).map(str::to_owned))
                    .collect();
                histories.insert(name.to_owned(), entries);
            }
            _ => {}
        }
    }
    Ok(histories)
}

impl Editor {
    /// Keep the minibuffer's histories in `file` while `savehist-mode` is on (Emacs's
    /// `savehist-file`); `None` keeps them for the run only. A file that cannot be read is
    /// left alone and not written.
    pub fn set_savehist_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError> {
        self.savehist_flush();
        let state = &mut self.minibuffer.savehist;
        state.writer = None;
        state.file = file;
        state.read = false;
        state.keep_file = false;
        self.savehist_start()
    }

    /// Whether `savehist-mode` is on.
    pub fn savehist_mode(&self) -> bool {
        self.minibuffer.savehist.on
    }

    /// Write the histories now if a write is waiting. At quit.
    pub fn savehist_flush(&self) {
        self.savehist_flush_within(crate::FLUSH_WAIT_MAX);
    }

    /// [`Editor::savehist_flush`], waiting at most `max` (spec/shell/app.md#R112).
    pub fn savehist_flush_within(&self, max: std::time::Duration) -> bool {
        self.minibuffer
            .savehist
            .writer
            .as_ref()
            .is_none_or(|w| w.flush_within(max))
    }

    /// Turn the mode on or off. Off, the file is no longer written; it keeps what it has.
    fn set_savehist_mode(&mut self, on: bool) -> Result<(), WireError> {
        if self.minibuffer.savehist.on == on {
            return Ok(());
        }
        self.minibuffer.savehist.on = on;
        if !on {
            self.savehist_flush();
            self.minibuffer.savehist.writer = None;
            return Ok(());
        }
        // A file that cannot be read leaves the mode on for this run's histories; it says why.
        if let Err(error) = self.savehist_start() {
            self.set_message(error.message);
        }
        Ok(())
    }

    /// With the mode on and a file set: read the file once (what it holds before what this
    /// run answered), then write it from now on.
    fn savehist_start(&mut self) -> Result<(), WireError> {
        let state = &self.minibuffer.savehist;
        let Some(file) = state.file.clone().filter(|_| state.on) else {
            return Ok(());
        };
        if !state.read {
            let text = match self.broker.files().read(&file, FILE_LIMIT) {
                Ok(bytes) => String::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_owned()),
                Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => Ok(String::new()),
                Err(error) => Err(error.message),
            };
            let read = text.and_then(|text| match text.is_empty() {
                true => Ok(HashMap::new()),
                false => parse(&text),
            });
            self.minibuffer.savehist.read = true;
            match read {
                Ok(saved) => self.minibuffer_merge_histories(saved),
                Err(why) => {
                    self.minibuffer.savehist.keep_file = true;
                    return Err(WireError::new(
                        crate::FILE_ERROR,
                        format!(
                            "The minibuffer's histories in {} were not read: {why}; the file \
                             is kept as it is",
                            file.display()
                        ),
                    ));
                }
            }
        }
        if self.minibuffer.savehist.keep_file {
            return Ok(());
        }
        let writer = Writer::start(self.broker.files().clone(), file, "histories");
        self.minibuffer.savehist.writer = writer;
        self.savehist_changed();
        Ok(())
    }

    /// A history changed: write the file a moment from now, if it is kept.
    pub(crate) fn savehist_changed(&self) {
        let state = &self.minibuffer.savehist;
        if !state.on || state.keep_file {
            return;
        }
        if let Some(writer) = &state.writer {
            writer.save(text(self.minibuffer_histories()));
        }
    }
}

pub(crate) fn install(ed: &mut Editor) {
    let mode = crate::mode::Mode::new(
        SAVEHIST_MODE,
        "Toggle savehist-mode: keep the minibuffer's histories (M-p, M-n) across runs, in a \
         file beside the session written a moment after each answer, as Emacs's savehist \
         does. A secret prompt's answers are kept nowhere. Off by default; off, the file is \
         no longer written.",
        here!(),
    )
    .global()
    .global_state(|ed| ed.savehist_mode(), |ed, on| ed.set_savehist_mode(on));
    ed.define_mode(mode).expect("savehist-mode is a mode");
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: input/minibuffer#R71
    #[test]
    fn the_file_reads_back_what_was_written() {
        let mut histories = HashMap::new();
        histories.insert(
            "a".to_owned(),
            vec!["one".to_owned(), "two \"quoted\"".to_owned()],
        );
        histories.insert("b".to_owned(), vec!["x".to_owned()]);
        histories.insert("empty".to_owned(), Vec::new());
        let written = text(&histories);
        assert!(written.starts_with(";;"), "{written}");
        let read = parse(&written).unwrap();
        histories.remove("empty");
        assert_eq!(read, histories);
        assert!(parse("(edom-histories (version 2))").is_err());
        assert!(parse("(not histories)").is_err());
    }
}
