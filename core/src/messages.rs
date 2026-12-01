//! The `*Messages*` buffer, as Emacs's (docs/design/decisions.md 0026): every message of the echo
//! area, in order, a message said again right after itself counted (`[2 times]`), at most
//! [`MESSAGE_LOG_MAX`] of them.
//!
//! The log is kept in memory only. The buffer is made the first time it is asked for
//! (`view-echo-area-messages`, `C-h e`, `SPC h e`) and kept up to date from then on; it
//! belongs to no workspace, so every workspace's buffer list offers it. Its text is
//! written without a transaction, as a terminal's is: it is not undoable and not in the
//! log, it is read-only, it is never saved in the session or in an undo history file.
//!
//! Nothing that may be private is logged: no message is logged while a private page is the
//! current buffer or while edom handles something a private page did, and a URL in a
//! message is logged without its query and fragment, as the session keeps pages' URLs (P-10).

use std::collections::VecDeque;

use edom_protocol::WireError;

use crate::command::Command;
use crate::editor::Editor;
use crate::here;
use crate::tree::Tree;
use crate::BufferId;

/// The name of the buffer.
pub const MESSAGES_BUFFER: &str = "*Messages*";

/// How many messages the log keeps (Emacs's `message-log-max`).
pub const MESSAGE_LOG_MAX: usize = 1000;

#[derive(Debug, Default)]
pub(crate) struct MessageLog {
    /// Each message and how many times in a row it was said.
    entries: VecDeque<(String, usize)>,
    /// The buffer, once it has been asked for.
    buffer: Option<BufferId>,
    /// While above zero, edom is handling something a private page did: nothing is logged.
    private: u32,
}

/// One entry as the buffer shows it: its text, then `[N times]` after the first.
fn line(text: &str, count: usize) -> String {
    if count > 1 {
        format!("{text} [{count} times]\n")
    } else {
        format!("{text}\n")
    }
}

/// `text` with every `http:` and `https:` URL cut before its query and fragment.
pub(crate) fn without_queries(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
        out.push_str(&rest[..at]);
        let url = &rest[at..];
        let end = url.find(char::is_whitespace).unwrap_or(url.len());
        let (whole, after) = url.split_at(end);
        match whole.find(['?', '#']) {
            Some(cut) => {
                out.push_str(&whole[..cut]);
                // "Loading https://x/?q=1..." keeps its dots.
                if whole.ends_with("...") {
                    out.push_str("...");
                }
            }
            None => out.push_str(whole),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

impl Editor {
    /// Add `text`, just shown in the echo area, to the log, unless it may be private.
    pub fn log_message(&mut self, text: &str) {
        if self.messages.private > 0 || text.is_empty() {
            return;
        }
        let main = self.main_buffer();
        if self.is_web_page(main) && self.web_profile(main) == crate::PRIVATE_PROFILE {
            return;
        }
        let text = without_queries(text.trim_end_matches('\n'));
        self.remote_control_note_message(&text);
        let log = &mut self.messages;
        let repeated = log.entries.back().is_some_and(|(last, _)| *last == text);
        let mut before = None;
        let mut dropped = None;
        if repeated {
            let (last, count) = log.entries.back_mut().expect("checked");
            before = Some(line(last, *count));
            *count += 1;
        } else {
            log.entries.push_back((text, 1));
            if log.entries.len() > MESSAGE_LOG_MAX {
                dropped = log.entries.pop_front();
            }
        }
        let Some(buffer) = self.messages.buffer else {
            return;
        };
        let (last, count) = self.messages.entries.back().cloned().expect("just logged");
        let now = line(&last, count);
        let Some(leaf) = self.tree.buffer_mut(buffer) else {
            self.messages.buffer = None;
            return;
        };
        let end = leaf.len_chars();
        let follow = leaf.point() == end;
        match before {
            Some(before) => {
                let start = end.saturating_sub(before.chars().count());
                leaf.mirror_replace(start, end, &now);
            }
            None => leaf.mirror_replace(end, end, &now),
        }
        if let Some((text, count)) = dropped {
            let len = line(&text, count).chars().count();
            leaf.mirror_replace(0, len, "");
        }
        if follow {
            let end = leaf.len_chars();
            leaf.set_point(end);
        }
        self.tree.note_text(buffer);
    }

    /// The log as the buffer shows it, a message a line.
    pub fn message_log(&self) -> String {
        self.messages
            .entries
            .iter()
            .map(|(text, count)| line(text, *count))
            .collect()
    }

    /// Run `f` for something `page` did: if it is a private page, what `f` says in the echo
    /// area is not logged.
    pub(crate) fn for_page<R>(&mut self, page: BufferId, f: impl FnOnce(&mut Editor) -> R) -> R {
        let private = self.is_web_page(page) && self.web_profile(page) == crate::PRIVATE_PROFILE;
        self.privately_if(private, f)
    }

    /// Whether what is said now is said for a private page ([`Editor::privately_if`]).
    pub(crate) fn messages_private(&self) -> bool {
        self.messages.private > 0
    }

    /// [`Editor::for_page`] for what a private page left behind once the page may be gone
    /// (a download's question): `private` says whether it was one.
    pub(crate) fn privately_if<R>(&mut self, private: bool, f: impl FnOnce(&mut Editor) -> R) -> R {
        self.messages.private += u32::from(private);
        // See spec/web/browser#R167.
        // Restored on unwinding too: a panic in a private page's event does not keep every
        // later message out of *Messages*.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.messages.private -= u32::from(private);
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// The `*Messages*` buffer, made with the log so far if there is none.
    pub fn messages_buffer(&mut self) -> BufferId {
        if let Some(buffer) = self.messages.buffer.filter(|b| self.buffer(*b).is_some()) {
            return buffer;
        }
        let text = self.message_log();
        // Directly under the root: it belongs to no workspace, so every one offers it.
        let buffer = self
            .create_text_node(Tree::ROOT, MESSAGES_BUFFER, &text)
            .expect("the root takes children");
        if let Some(leaf) = self.tree.buffer_mut(buffer) {
            let end = leaf.len_chars();
            leaf.set_point(end);
        }
        let _ = self.set_buffer_read_only(buffer, true);
        self.give_major_mode(buffer, "messages-buffer-mode");
        self.messages.buffer = Some(buffer);
        buffer
    }

    /// Whether `buffer` is the `*Messages*` buffer.
    pub fn is_messages_buffer(&self, buffer: BufferId) -> bool {
        self.messages.buffer == Some(buffer)
    }

    /// `buffer` was removed: the next message does not go to it.
    pub(crate) fn messages_forget(&mut self, buffer: BufferId) {
        if self.messages.buffer == Some(buffer) {
            self.messages.buffer = None;
        }
    }

    fn view_echo_area_messages(&mut self) -> Result<(), WireError> {
        let buffer = self.messages_buffer();
        self.switch_to_buffer(buffer)?;
        let end = self.buf(buffer)?.len_chars();
        self.set_point(buffer, end)
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_command(
        Command::new(
            "view-echo-area-messages",
            edom_protocol::Effect::Local,
            "Show the *Messages* buffer: what the echo area said, oldest first, at its end. A \
             message said again right after itself is counted, not repeated. Messages said while \
             a private page is current are not kept.",
            here!(),
        )
        .keys(&[(crate::editor::GLOBAL_LAYER, "C-h e")])
        .run(|ed, _| ed.view_echo_area_messages()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_and_fragments_are_cut_from_urls() {
        assert_eq!(
            without_queries("Loading https://a.example/p?token=1#x..."),
            "Loading https://a.example/p..."
        );
        assert_eq!(
            without_queries("Copied http://b.example/q?x=1 and https://c.example/#f"),
            "Copied http://b.example/q and https://c.example/"
        );
        assert_eq!(without_queries("no url? here#"), "no url? here#");
        assert_eq!(line("a", 1), "a\n");
        assert_eq!(line("a", 3), "a [3 times]\n");
    }
}
