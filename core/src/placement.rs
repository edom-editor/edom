//! Where the frame draws a prompt with its candidates, the lists shown for a moment and the
//! which-key panel (spec/engine/faces-themes.md#R89): at the bottom, pushing the windows up as
//! Emacs's minibuffer does, or over the windows, which then stay where they are.

use edom_protocol::Value;

use crate::editor::Editor;
use crate::package::SettingKind;

const PROMPT: &str = "prompt-placement";
const PREVIEW: &str = "preview-placement";
const WHICH_KEY: &str = "which-key-placement";

/// Where a list is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Placement {
    /// Below the windows, which make room for it.
    Bottom,
    /// Over the windows, its last row on the last mode line's top edge.
    Above,
    /// Over the windows, in the middle.
    Center,
    /// Over the windows, in the middle of the top edge.
    Top,
    /// Over the right half of the windows.
    Side,
}

impl Editor {
    fn placement(&self, name: &str) -> Placement {
        match self.setting_value(name) {
            Some(Value::Str(at)) => match at.as_str() {
                "above" => Placement::Above,
                "center" => Placement::Center,
                "top" => Placement::Top,
                "side" => Placement::Side,
                _ => Placement::Bottom,
            },
            _ => Placement::Bottom,
        }
    }

    /// Where a prompt and its candidates are drawn (`prompt-placement`).
    pub fn prompt_placement(&self) -> Placement {
        self.placement(PROMPT)
    }

    /// Where the workspaces or buffers shown for a moment are (`preview-placement`).
    pub fn preview_placement(&self) -> Placement {
        self.placement(PREVIEW)
    }

    /// Where the which-key panel is (`which-key-placement`).
    pub fn which_key_placement(&self) -> Placement {
        self.placement(WHICH_KEY)
    }
}

pub(crate) fn install(ed: &mut Editor) {
    let settings: [(&str, &'static [&'static str], &str); 3] = [
        (
            PROMPT,
            &["bottom", "above", "center", "top", "side"],
            "Where a prompt (M-x, find-file, a picker) shows its candidates: bottom, below the \
             windows, which make room, as Emacs does; above, over the windows, just above the \
             mode line, the input staying at the bottom; center, the input and the candidates \
             in a box in the middle, as vertico-posframe; top, in a box at the top; side, in a \
             box over the right half, so that a preview shows beside it. While a web page or a \
             PDF is shown, which nothing can be drawn over, it is bottom.",
        ),
        (
            PREVIEW,
            &["bottom", "above", "center", "top"],
            "Where the workspaces or buffers are shown for a moment after a step to another: \
             bottom, below the windows, which make room; above, over the windows, just above \
             the mode line; center; or top. While a web page or a PDF is shown, which nothing \
             can be drawn over, it is bottom.",
        ),
        (
            WHICH_KEY,
            &["bottom", "above"],
            "Where the keys that can come next are shown: bottom, below the windows, which \
             make room; above, over the windows, just above the mode line. While a web page or \
             a PDF is shown, which nothing can be drawn over, it is bottom.",
        ),
    ];
    for (name, choices, doc) in settings {
        ed.define_core_setting(
            crate::settings::spec(
                name,
                SettingKind::Choice(choices),
                Value::Str("bottom".to_owned()),
                doc,
            ),
            None,
        );
    }
}
