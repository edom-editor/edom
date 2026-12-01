//! A page's text field edited in a buffer of edom's (WV-0042), as Emacs's edit-indirect or
//! Firefox's "It's All Text".
//!
//! `C-g` while a page has the keyboard asks the page's script for the field that has the
//! focus (`__edom.editField()`). The script answers `(field DOC ID KIND LABEL VALUE)`; for a
//! password field, a field that ever was one, or one whose `autocomplete` names a secret
//! (the mirror's own rule, WV-0033) it answers with the kind `secret` and no value, and
//! nothing is opened. The value goes into a new buffer in the page's workspace, shown in
//! the selected window: Markdown highlighting, evil's normal state, `C-c C-c` (or `Z Z`)
//! writes it back (`__edom.writeField`, which sets the value the way typing would and
//! dispatches `input` and `change`; a contenteditable element gets its `innerText`), and
//! `C-c C-k` (or `Z Q`) gives up. The buffer goes when the page says the field was written.
//! If the page has navigated (another document) or the field is gone, writing back says so
//! and the buffer stays.
//!
//! The buffer is never kept: not in the session, and with no file there is no undo history
//! on disk, in any profile.

use std::collections::HashMap;

use edom_protocol::{BufferId, Effect, WireError};

use super::{js_string, require_web, web_error, WEB_INSERT_LAYER};
use crate::command::Command;
use crate::editor::Editor;
use crate::evil::EvilState;
use crate::focus::NODE_PRECEDENCE;
use crate::here;

/// The keys of a buffer that edits a page's field, in any state.
pub const FIELD_EDIT_LAYER: &str = "web-field-edit";
/// Its keys in evil's normal state.
pub const FIELD_EDIT_NORMAL_LAYER: &str = "web-field-edit/normal";

/// What a field's buffer edits.
#[derive(Debug, Clone)]
struct FieldEdit {
    page: BufferId,
    /// The document the field is in, as the page's script names it.
    doc: String,
    /// The field, by the id the page's script gave it.
    id: u32,
    /// Waiting for the page to say it wrote the text.
    writing: bool,
}

#[derive(Debug, Default)]
pub(crate) struct FieldEdits {
    /// Pages asked for their focused field and not answered yet.
    wanted: Vec<BufferId>,
    /// The buffers that edit fields.
    edits: HashMap<BufferId, FieldEdit>,
}

impl FieldEdits {
    /// The page whose field `buffer` edits, if it is a field-edit buffer.
    pub(crate) fn page_of(&self, buffer: BufferId) -> Option<BufferId> {
        self.edits.get(&buffer).map(|edit| edit.page)
    }

    pub(crate) fn forget(&mut self, buffer: BufferId) {
        self.wanted.retain(|b| *b != buffer);
        self.edits.remove(&buffer);
    }
}

/// What `autocomplete` says of a secret's field, as `edom.js` reads it.
fn secret_autocomplete(value: &str) -> bool {
    value.to_ascii_lowercase().split_whitespace().any(|token| {
        token.starts_with("cc-")
            || matches!(token, "one-time-code" | "new-password" | "current-password")
    })
}

impl Editor {
    /// Whether `buffer` edits a field of a web page.
    pub fn is_field_edit(&self, buffer: BufferId) -> bool {
        self.browser.web.fields.edits.contains_key(&buffer)
    }

    /// The web page whose field `buffer` edits.
    pub fn field_edit_page(&self, buffer: BufferId) -> Option<BufferId> {
        Some(self.browser.web.fields.edits.get(&buffer)?.page)
    }

    /// Ask the page of `buffer` for the field that has its focus, to edit it here.
    fn web_edit_field(&mut self, buffer: BufferId) -> Result<(), WireError> {
        require_web(self, buffer)?;
        let fields = &mut self.browser.web.fields;
        if !fields.wanted.contains(&buffer) {
            fields.wanted.push(buffer);
        }
        self.web_eval(buffer, "window.__edom && __edom.editField()".to_owned());
        Ok(())
    }

    /// Whether the mirror says element `id` of page `buffer` is a secret's field: a
    /// second look after the page's script, which looked first.
    fn web_field_is_secret(&self, buffer: BufferId, id: u32) -> bool {
        let Some(element) = self
            .web_node(buffer, id)
            .and_then(|node| self.tree.element(node))
        else {
            return false;
        };
        element
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("password"))
            || element
                .attr("autocomplete")
                .is_some_and(secret_autocomplete)
    }

    /// The page's answer to [`Editor::web_edit_field`].
    pub(super) fn web_field_arrived(
        &mut self,
        buffer: BufferId,
        doc: String,
        id: u32,
        kind: &str,
        label: &str,
        value: String,
    ) {
        let fields = &mut self.browser.web.fields;
        let Some(at) = fields.wanted.iter().position(|b| *b == buffer) else {
            // Nobody asked: a page does not open buffers by itself.
            return;
        };
        fields.wanted.remove(at);
        let refused = match kind {
            "none" => Some("No text field of the page has the focus"),
            "secret" => Some(
                "edom does not edit password, one-time code or card fields: their values stay \
                 in the page",
            ),
            "readonly" => Some("The field cannot be changed"),
            "large" => Some("The field holds too much text to edit here"),
            _ if self.web_field_is_secret(buffer, id) => Some(
                "edom does not edit password, one-time code or card fields: their values stay \
                 in the page",
            ),
            _ => None,
        };
        if let Some(why) = refused {
            self.set_message(why);
            return;
        }
        // The same field edited already: show that buffer.
        let open = self
            .browser
            .web
            .fields
            .edits
            .iter()
            .find(|(_, edit)| edit.page == buffer && edit.id == id && edit.doc == doc)
            .map(|(edit, _)| *edit);
        if let Some(edit) = open {
            if self.switch_to_buffer(edit).is_ok() {
                self.set_message("This field is being edited here already");
            }
            return;
        }
        let page = self
            .page(buffer)
            .map(|page| {
                page.title().map(str::to_owned).unwrap_or_else(|| {
                    crate::Url::parse(page.url())
                        .ok()
                        .and_then(|url| url.host_str().map(str::to_owned))
                        .unwrap_or_default()
                })
            })
            .unwrap_or_default();
        // Both chosen by the page: cut and without format characters (R190, R145).
        let page = crate::unicode::shown_name(&page, 40);
        let label = crate::unicode::shown_name(if label.is_empty() { kind } else { label }, 60);
        let name = format!("*edit {page}: {label}*");
        let workspace = self.buffer_workspace(buffer).unwrap_or(self.workspace);
        let edit = match self.create_text_node(workspace, &name, &value) {
            Ok(edit) => edit,
            Err(error) => {
                self.set_message(error.message);
                return;
            }
        };
        for layer in [FIELD_EDIT_LAYER, FIELD_EDIT_NORMAL_LAYER] {
            let _ = self.keymaps.set_in_buffer(layer, edit, true);
        }
        let _ = self.set_buffer_language(edit, Some(edom_syntax::Language::Markdown));
        // The field is typed into as the page was: with its input method, if it had one.
        self.input_method_inherit(buffer, edit);
        self.browser.web.fields.edits.insert(
            edit,
            FieldEdit {
                page: buffer,
                doc,
                id,
                writing: false,
            },
        );
        // The page gives up the keyboard: back there, it is in normal state.
        self.web_leave_typing(buffer);
        if self.switch_to_buffer(edit).is_err() {
            self.set_message(format!("The field is in {name}"));
            return;
        }
        if self.evil_enabled() {
            self.evil_set_state_of(edit, EvilState::Normal);
        }
        self.set_message("Editing a field of the page: C-c C-c writes it back, C-c C-k cancels");
    }

    /// Write the text of field buffer `edit` back into its field. The buffer goes when the
    /// page says it was written ([`Editor::web_field_written`]).
    pub fn field_edit_commit(&mut self, edit: BufferId) -> Result<(), WireError> {
        let field = self
            .browser
            .web
            .fields
            .edits
            .get(&edit)
            .cloned()
            .ok_or_else(|| web_error("This buffer does not edit a field of a page"))?;
        if !self.is_web_page(field.page) {
            return Err(web_error("The page is gone; the text stays in this buffer"));
        }
        // The mirror's document, only once it is current: after a navigation commits and
        // before its snapshot is applied, the document the view shows is not yet known
        // (spec/web/browser.md#R174).
        let shown = self.web_current_doc(field.page);
        if shown.as_deref() != Some(field.doc.as_str()) {
            return Err(web_error(
                "The page has shown another document since; the text stays in this buffer",
            ));
        }
        let text = self.buf(edit)?.text();
        if let Some(entry) = self.browser.web.fields.edits.get_mut(&edit) {
            entry.writing = true;
        }
        self.web_eval(
            field.page,
            format!(
                "window.__edom && __edom.writeField({}, {}, {})",
                js_string(&field.doc),
                field.id,
                js_string(&text)
            ),
        );
        self.set_message("Writing the field back...");
        Ok(())
    }

    /// The page's answer to a [`Editor::field_edit_commit`].
    pub(super) fn web_field_written(&mut self, buffer: BufferId, doc: &str, id: u32, ok: bool) {
        let edit = self
            .browser
            .web
            .fields
            .edits
            .iter()
            .find(|(_, e)| e.page == buffer && e.id == id && e.doc == doc && e.writing)
            .map(|(edit, _)| *edit);
        let Some(edit) = edit else {
            return;
        };
        if !ok {
            if let Some(entry) = self.browser.web.fields.edits.get_mut(&edit) {
                entry.writing = false;
            }
            self.set_message(
                "The field is not in the page any more; the text stays in this buffer",
            );
            return;
        }
        self.field_edit_close(edit);
        self.set_message("Wrote the field back");
    }

    /// Give up editing the field of `edit`: the buffer goes, the field is as it was.
    pub fn field_edit_abort(&mut self, edit: BufferId) -> Result<(), WireError> {
        if !self.is_field_edit(edit) {
            return Err(web_error("This buffer does not edit a field of a page"));
        }
        self.field_edit_close(edit);
        self.set_message("Cancelled; the field is as it was");
        Ok(())
    }

    /// Remove field buffer `edit`, showing its page again if it was current.
    fn field_edit_close(&mut self, edit: BufferId) {
        let Some(field) = self.browser.web.fields.edits.remove(&edit) else {
            return;
        };
        if self.current_buffer() == edit && self.buffer(field.page).is_some() {
            let _ = self.switch_to_buffer(field.page);
        }
        let _ = self.remove_buffer(edit);
    }
}

pub(super) fn install(ed: &mut Editor) {
    use Effect::{External, Local};
    ed.define_layer(FIELD_EDIT_LAYER, NODE_PRECEDENCE);
    ed.define_layer(FIELD_EDIT_NORMAL_LAYER, NODE_PRECEDENCE);
    ed.define_command(
        Command::new(
            "web-edit-field",
            Local,
            "Edit the web page's text field that has the focus in a buffer of its own \
             (edit-indirect, or Firefox's It's All Text): the field's text in a new buffer, \
             C-c C-c to write it back into the field, C-c C-k to give up. Not for password, \
             one-time code or card fields, whose values stay in the page. C-g while the page \
             has the keyboard; ESC still leaves insert state.",
            here!(),
        )
        .keys(&[(WEB_INSERT_LAYER, "C-g")])
        .run(|ed, inv| ed.web_edit_field(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "web-edit-field-commit",
            External,
            "Write this buffer's text back into the web page's field it edits, as typing it \
             would (input and change events), and close the buffer. If the page has left the \
             document or the field is gone, says so and keeps the buffer.",
            here!(),
        )
        .keys(&[
            (FIELD_EDIT_LAYER, "C-c C-c"),
            (FIELD_EDIT_NORMAL_LAYER, "Z Z"),
        ])
        .run(|ed, inv| ed.field_edit_commit(inv.buffer)),
    );
    ed.define_command(
        Command::new(
            "web-edit-field-abort",
            Local,
            "Close this buffer without writing its text into the web page's field.",
            here!(),
        )
        .keys(&[
            (FIELD_EDIT_LAYER, "C-c C-k"),
            (FIELD_EDIT_NORMAL_LAYER, "Z Q"),
        ])
        .run(|ed, inv| ed.field_edit_abort(inv.buffer)),
    );
}
