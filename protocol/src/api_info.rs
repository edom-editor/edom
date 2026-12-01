//! The catalogue as data (decision 0193): what the query `api-info` answers, as Neovim's
//! `nvim_get_api_info` does, so that a client library in another language can be generated
//! from a running edom. `gen.rs` is written from `api/catalogue/*.sexp` by
//! `cargo run -p edom-catalogue`; this file turns it into a [`Value`].
//!
//! It is the interface, the same for every edom of this version, and holds nothing of the
//! owner's: every principal may ask for it.

use crate::message::{Value, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
use crate::sexp::Sexp;
use crate::MAX_FRAME_LEN;

// Generated from the catalogue (decision 0183): `cargo run -p edom-catalogue` writes gen.rs.
#[rustfmt::skip]
mod gen;

/// One operation of the catalogue a runtime reaches over the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationInfo {
    pub name: &'static str,
    /// Its file of the catalogue (`text`, `process`, ...).
    pub group: &'static str,
    /// `query` (a `get` of the query message), `op` (an operation of an `ops` batch),
    /// `request` (a message answered with a `reply`) or `notification`.
    pub wire: &'static str,
    /// Its arguments, in order, with their catalogue types (`position`, `(or string nil)`).
    pub args: &'static [(&'static str, &'static str)],
    /// What it answers, as a type; `None` for a notification.
    pub returns: Option<&'static str>,
    /// Its effect class (`pure`, `local`, `reversible`, `external`, `(at-most caller)`).
    pub effect: &'static str,
    /// The check of `Editor::decide` that decides it for a guarded principal, or `none`.
    pub decide: &'static str,
    /// The kinds of grant a guarded principal needs for it (a power naming the target).
    pub grants: &'static [&'static str],
    /// `sync` or `async`.
    pub answer: &'static str,
    /// The protocol version that brought it.
    pub since: i64,
    /// Its documentation, one string per line (Markdown).
    pub doc: &'static [&'static str],
}

/// Every operation on the wire, in the catalogue's order.
pub fn operations() -> &'static [OperationInfo] {
    gen::OPERATIONS
}

/// The names the catalogue's types are built from.
pub fn types() -> &'static [&'static str] {
    gen::TYPES
}

fn pair(key: &str, value: Value) -> Value {
    Value::List(vec![Value::Str(key.to_owned()), value])
}

fn strings(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::Str((*s).to_owned())).collect())
}

/// A catalogue type as data: a name is a string (`"position"`), a compound type a list of
/// strings and types (`("or" "string" "nil")`, `("list-of" "string")`).
pub fn type_value(ty: &str) -> Value {
    fn of(sexp: &Sexp) -> Value {
        match sexp {
            Sexp::Sym(name) => Value::Str(name.clone()),
            Sexp::List(items) => Value::List(items.iter().map(of).collect()),
            other => Value::Str(other.to_string()),
        }
    }
    match Sexp::parse(ty) {
        Ok(sexp) => of(&sexp),
        Err(_) => Value::Str(ty.to_owned()),
    }
}

impl OperationInfo {
    /// The operation as `(("name" "insert") ("group" "text") ...)`.
    pub fn to_value(&self) -> Value {
        Value::List(vec![
            pair("name", Value::Str(self.name.to_owned())),
            pair("group", Value::Str(self.group.to_owned())),
            pair("wire", Value::Str(self.wire.to_owned())),
            pair(
                "args",
                Value::List(
                    self.args
                        .iter()
                        .map(|(name, ty)| {
                            Value::List(vec![Value::Str((*name).to_owned()), type_value(ty)])
                        })
                        .collect(),
                ),
            ),
            pair("returns", self.returns.map_or_else(Value::nil, type_value)),
            pair("effect", type_value(self.effect)),
            pair("decide", Value::Str(self.decide.to_owned())),
            pair("grants", strings(self.grants)),
            pair("answer", Value::Str(self.answer.to_owned())),
            pair("since", Value::Int(self.since)),
            pair("doc", Value::Str(self.doc.join("\n"))),
        ])
    }
}

/// What `api-info` answers: `(("protocol" 29) ("min-protocol" 3) ("max-frame" N) ("types"
/// (...)) ("operations" (OPERATION ...)))`, each operation as [`OperationInfo::to_value`].
pub fn api_info() -> Value {
    Value::List(vec![
        pair("protocol", Value::Int(PROTOCOL_VERSION)),
        pair("min-protocol", Value::Int(MIN_PROTOCOL_VERSION)),
        pair("max-frame", Value::Int(MAX_FRAME_LEN as i64)),
        pair("types", strings(types())),
        pair(
            "operations",
            Value::List(operations().iter().map(OperationInfo::to_value).collect()),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
        let Value::List(pairs) = value else {
            panic!("not an alist: {value:?}")
        };
        pairs
            .iter()
            .find_map(|p| match p {
                Value::List(kv) if kv.first() == Some(&Value::Str(key.to_owned())) => kv.get(1),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {key}"))
    }

    // spec: packages/model#R88
    #[test]
    fn api_info_holds_every_operation_on_the_wire_with_its_types() {
        let info = api_info();
        assert_eq!(field(&info, "protocol"), &Value::Int(PROTOCOL_VERSION));
        let Value::List(ops) = field(&info, "operations") else {
            panic!()
        };
        let named = |name: &str| {
            ops.iter()
                .find(|op| field(op, "name") == &Value::Str(name.to_owned()))
                .unwrap_or_else(|| panic!("{name} is not in api-info"))
        };
        let insert = named("insert");
        assert_eq!(field(insert, "wire"), &Value::Str("op".into()));
        assert_eq!(
            field(insert, "args"),
            &Value::List(vec![
                Value::List(vec![
                    Value::Str("pos".into()),
                    Value::Str("position".into())
                ]),
                Value::List(vec![Value::Str("text".into()), Value::Str("string".into())]),
            ])
        );
        let start = named("process-start");
        assert_eq!(field(start, "wire"), &Value::Str("request".into()));
        assert_eq!(field(start, "grants"), &strings(&["process"]));
        assert_eq!(field(named("file"), "grants"), &strings(&["file"]));
        assert_eq!(field(named("api-info"), "grants"), &Value::List(Vec::new()));
        assert_eq!(field(named("api-info"), "since"), &Value::Int(29));
        // Optional types are structured, not text.
        let char_after = named("char-after");
        assert_eq!(
            field(char_after, "returns"),
            &Value::List(vec![
                Value::Str("or".into()),
                Value::Str("int".into()),
                Value::Str("nil".into())
            ])
        );
        // What only Rust calls is not there.
        assert!(!ops
            .iter()
            .any(|op| field(op, "name") == &Value::Str("package-enabled".into())));
        // It fits a frame many times over.
        let text = info.to_sexp().to_string();
        assert!(text.len() < MAX_FRAME_LEN / 16, "{}", text.len());
    }
}
