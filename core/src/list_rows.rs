//! How many rows the lists of suggestions show (decision 0047): a prompt's candidates
//! (the setting `candidate-rows`, as vertico's `vertico-count`) and the completion popup at
//! point (`popup-rows`, as company's `company-tooltip-limit`), both settings of type `size`
//! (decision 0053). Each is a number of rows or a share of the height: the frame's text
//! area for the candidates, the window the popup is drawn in for the popup. The front end
//! reads them when it lays a frame out.

use edom_protocol::{Effect, Value, WireError};

use crate::command::Command;
use crate::minibuffer::BAD_INPUT;

use crate::editor::Editor;
use crate::here;
use crate::package::SettingKind;
use crate::settings::spec;

/// A share never gives fewer rows than this, so that a small window still shows a few.
pub const MIN_LIST_ROWS: usize = 4;

/// What a list of suggestions shows at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowLimit {
    /// This many rows.
    Rows(usize),
    /// This percentage of the rows there is room for, but at least [`MIN_LIST_ROWS`].
    Percent(u8),
}

/// Both lists start at 40% of their height: on a laptop's full-height frame about 20
/// candidate rows, where the fixed 10 before left most of the screen unused.
pub const DEFAULT_LIST_ROWS: RowLimit = RowLimit::Percent(40);

impl RowLimit {
    /// The rows to show at most when `room` rows fit.
    pub fn rows(self, room: usize) -> usize {
        match self {
            RowLimit::Rows(n) => n.max(1),
            RowLimit::Percent(p) => (room * usize::from(p) / 100).max(MIN_LIST_ROWS),
        }
    }

    /// Read from a `size` setting's value: a number of rows (`20`, `"20"`) or a
    /// percentage (`"40%"`, 1 to 100).
    pub fn parse(value: &Value) -> Option<RowLimit> {
        let checked = SettingKind::Size.check_value(value)?;
        match checked {
            Value::Int(n) => Some(RowLimit::Rows(usize::try_from(n).ok()?)),
            Value::Str(s) => {
                let p: u8 = s.strip_suffix('%')?.parse().ok()?;
                Some(RowLimit::Percent(p))
            }
            _ => None,
        }
    }

    /// As a `size` setting's value.
    pub fn value(self) -> Value {
        match self {
            RowLimit::Rows(n) => Value::Int(i64::try_from(n).unwrap_or(i64::MAX)),
            RowLimit::Percent(p) => Value::Str(format!("{p}%")),
        }
    }
}

impl std::fmt::Display for RowLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowLimit::Rows(n) => write!(f, "{n} rows"),
            RowLimit::Percent(p) => write!(f, "{p}% of the height"),
        }
    }
}

/// The settings: the candidates' and the popup's.
pub const CANDIDATE_ROWS: &str = "candidate-rows";
pub const POPUP_ROWS: &str = "popup-rows";

impl Editor {
    fn row_limit(&self, name: &str) -> RowLimit {
        self.setting_value(name)
            .as_ref()
            .and_then(RowLimit::parse)
            .unwrap_or(DEFAULT_LIST_ROWS)
    }

    /// How many candidate rows a prompt shows at most (`candidate-rows`).
    pub fn candidate_rows(&self) -> RowLimit {
        self.row_limit(CANDIDATE_ROWS)
    }

    /// How many rows the completion popup shows at most (`popup-rows`).
    pub fn popup_rows(&self) -> RowLimit {
        self.row_limit(POPUP_ROWS)
    }

    pub fn set_candidate_rows(&mut self, limit: RowLimit) {
        let _ = self.set_setting(CANDIDATE_ROWS, limit.value());
    }

    pub fn set_popup_rows(&mut self, limit: RowLimit) {
        let _ = self.set_setting(POPUP_ROWS, limit.value());
    }
}

pub(crate) fn install(ed: &mut Editor) {
    for (name, alias, doc) in [
        (
            CANDIDATE_ROWS,
            "set-candidate-rows",
            "How many candidate rows a prompt shows at most: a number of rows (20) or a share \
             of the frame's text area (\"40%\", the default), as vertico-count. A share gives \
             at least four rows.",
        ),
        (
            POPUP_ROWS,
            "set-popup-rows",
            "How many rows the completion popup at point shows at most: a number of rows (20) \
             or a share of its window's height (\"40%\", the default), as \
             company-tooltip-limit. A share gives at least four rows.",
        ),
    ] {
        ed.define_core_setting(
            spec(name, SettingKind::Size, DEFAULT_LIST_ROWS.value(), doc),
            None,
        );
        ed.define_command(
            Command::new(alias, Effect::Local, doc, here!()).run(move |ed, inv| {
                let value = inv.args.first().cloned().unwrap_or_else(Value::nil);
                if value.is_nil() {
                    return Err(WireError::new(
                        BAD_INPUT,
                        format!("{alias} takes a number of rows or a percentage (\"40%\")"),
                    ));
                }
                ed.set_setting(name, value)?;
                let limit = ed.row_limit(name);
                ed.set_message(format!("{name}: {limit}"));
                Ok(())
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: input/minibuffer#R33
    #[test]
    fn limits_parse_and_give_rows() {
        assert_eq!(RowLimit::parse(&Value::Int(20)), Some(RowLimit::Rows(20)));
        assert_eq!(
            RowLimit::parse(&Value::Str("40%".into())),
            Some(RowLimit::Percent(40))
        );
        assert_eq!(
            RowLimit::parse(&Value::Str(" 12 ".into())),
            Some(RowLimit::Rows(12))
        );
        assert_eq!(RowLimit::parse(&Value::Str("0%".into())), None);
        assert_eq!(RowLimit::parse(&Value::Str("150%".into())), None);
        assert_eq!(RowLimit::parse(&Value::Int(0)), None);
        assert_eq!(RowLimit::Percent(40).rows(50), 20);
        assert_eq!(RowLimit::Percent(40).rows(5), MIN_LIST_ROWS);
        assert_eq!(RowLimit::Rows(7).rows(100), 7);
    }
}
