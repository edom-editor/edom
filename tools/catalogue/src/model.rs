//! The catalogue as data: `api/catalogue/GROUP.sexp` read into [`Catalogue`], each form
//! checked as it is read (docs/design/package-model.md §1.2, decision 0183).

use std::collections::BTreeSet;
use std::path::Path;

use edom_protocol::Sexp;

/// Every file of the catalogue, by name.
#[derive(Debug, Clone)]
pub struct Catalogue {
    pub groups: Vec<Group>,
}

/// One file, `api/catalogue/GROUP.sexp`: its sections in order. A group's Rust methods are
/// generated into `packages/api/src/ed/gen/GROUP.rs` and written by hand in
/// `packages/api/src/ed/GROUP.rs`.
#[derive(Debug, Clone)]
pub struct Group {
    pub name: String,
    pub sections: Vec<Section>,
}

/// A `(section (doc ...))` form and the operations after it: one `impl Ed` block, headed by
/// the section's doc, in the Rust binding.
#[derive(Debug, Clone)]
pub struct Section {
    pub doc: Vec<String>,
    pub operations: Vec<Operation>,
}

#[derive(Debug, Clone)]
pub struct Operation {
    pub name: String,
    pub group: String,
    /// The docstring, one string per line (Markdown, as rustdoc reads it).
    pub doc: Vec<String>,
    /// Positional arguments in the catalogue's types. An operation that is not on the wire
    /// has none: its arguments are its Rust signature's until it has a second binding.
    pub args: Vec<Arg>,
    pub returns: Option<Type>,
    pub effect: String,
    pub decide: String,
    pub answer: String,
    pub wire: Wire,
    pub rust: Rust,
    /// How a runtime's request reaches the core through `edom_api::host::dispatch`
    /// (decision 0189): said by every request and notification, and by a query the core
    /// answers otherwise than through `Editor::query_mut`.
    pub dispatch: Option<Dispatch>,
    /// The kinds of grant a guarded principal needs for it (decision 0193), when they are
    /// not what its `decide` implies ([`Operation::grants`]): `(grants file)`, `(grants)`.
    pub grants: Option<Vec<String>>,
    /// The protocol version that brought it, for an operation on the wire.
    pub since: Option<i64>,
}

/// The `(dispatch ..)` of an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatch {
    /// The request does not reach the core through a method of it; the reason says how it
    /// is served.
    None { reason: String },
    /// The bindings that serve it, one per way the host serves it (a batch held to a
    /// command's class or not, ...).
    Bindings(Vec<Binding>),
}

/// One binding of `edom_api::dispatch`: a request type the host makes and dispatches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Its name in the catalogue (`define-lisp-command`); the request type is its camel
    /// case (`DefineLispCommand`).
    pub name: String,
    pub kind: BindingKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingKind {
    /// Generated: calls the core's `method` with the fields of `signature`.
    Core { method: String, signature: String },
    /// Generated: calls the method of `Ed` that a native package calls, with the fields of
    /// `signature`.
    Ed { method: String, signature: String },
    /// Written by hand in `packages/api/src/FILE`.
    Hand { file: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    pub name: String,
    pub ty: Type,
}

/// A type of the catalogue: a name (`position`, `string`, ...), `(or T ...)` or
/// `(list-of T)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Named(String),
    Or(Vec<Type>),
    ListOf(Box<Type>),
}

impl Type {
    /// `T` of `(or T nil)`.
    pub fn optional(&self) -> Option<&Type> {
        match self {
            Type::Or(types) => match types.as_slice() {
                [t, Type::Named(nil)] if nil == "nil" => Some(t),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        matches!(self, Type::Named(n) if n == name)
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Named(name) => f.write_str(name),
            Type::ListOf(t) => write!(f, "(list-of {t})"),
            Type::Or(types) => {
                f.write_str("(or")?;
                for t in types {
                    write!(f, " {t}")?;
                }
                f.write_str(")")
            }
        }
    }
}

/// How the operation travels between the core and a runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// The `get` of a `query` message.
    Query,
    /// One operation of an `ops` batch.
    Op,
    /// A message of its own that is answered with a `reply`.
    Request,
    /// A message of its own that is not answered.
    Notification,
    /// Rust only: not on the wire.
    None,
}

/// The operation's method of `Ed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rust {
    /// `Ed` has no method of its own for it; the reason says how Rust reaches it.
    None { reason: String },
    /// Generated: the method forwards to the core's method `core` with the same arguments.
    Forward {
        method: String,
        signature: String,
        core: String,
    },
    /// Written by hand in `packages/api/src/FILE`, with this signature.
    Hand {
        file: String,
        method: String,
        signature: String,
    },
}

impl Rust {
    pub fn method(&self) -> Option<&str> {
        match self {
            Rust::None { .. } => None,
            Rust::Forward { method, .. } | Rust::Hand { method, .. } => Some(method),
        }
    }
}

/// The names a type may be built from.
pub const TYPES: &[&str] = &[
    "int",
    "size",
    "bool",
    "string",
    "symbol",
    "value",
    "nil",
    "position",
    "offset",
    "index",
    "buffer",
    "node",
    "node-ref",
    "node-content",
    "element-match",
    "overlay",
    "path",
    "effect",
    "source",
    "op",
    "program",
    "process",
];

pub const EFFECTS: &[&str] = &[
    "pure",
    "local",
    "reversible",
    "external",
    "(at-most caller)",
];

/// The `RequestKind`s of `Editor::decide` an operation names, and `none`.
pub const DECIDES: &[&str] = &[
    "none",
    "query",
    "batch",
    "run-command",
    "call-function",
    "advise",
    "subscribe",
    "run-hook",
    "provide",
    "open-prompt",
    "start-program",
];

pub const ANSWERS: &[&str] = &["sync", "async"];

/// The kinds of grant an operation may need: the kinds of a manifest's powers that name a
/// target (decision 0187).
pub const GRANTS: &[&str] = &[
    "process", "file", "net", "page", "command", "function", "advise", "hook", "service",
];

/// The kinds of grant a guarded principal needs for an operation decided by `decide`, a
/// power naming the target: running another's command needs `command`, a page's text
/// `page`, and so on.
pub fn grants_of_decide(decide: &str) -> &'static [&'static str] {
    match decide {
        "run-command" => &["command"],
        "call-function" => &["function"],
        "advise" => &["advise"],
        "subscribe" | "run-hook" => &["hook"],
        "provide" => &["service"],
        "start-program" => &["process"],
        "query" => &["page"],
        _ => &[],
    }
}

impl Catalogue {
    /// Read every `*.sexp` of `dir`, in the order of their names.
    pub fn load(dir: &Path) -> Result<Catalogue, String> {
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "sexp"))
            .collect();
        paths.sort();
        let mut groups = Vec::new();
        for path in paths {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| format!("{}: not a group name", path.display()))?
                .to_owned();
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let group =
                Group::read(&name, &text).map_err(|e| format!("api/catalogue/{name}.sexp: {e}"))?;
            groups.push(group);
        }
        let catalogue = Catalogue { groups };
        catalogue.check()?;
        Ok(catalogue)
    }

    pub fn operations(&self) -> impl Iterator<Item = &Operation> {
        self.groups
            .iter()
            .flat_map(|g| &g.sections)
            .flat_map(|s| &s.operations)
    }

    pub fn on_wire(&self, wire: Wire) -> impl Iterator<Item = &Operation> {
        self.operations().filter(move |op| op.wire == wire)
    }

    /// What holds across files: one operation per name, one per method of `Ed`.
    pub(crate) fn check(&self) -> Result<(), String> {
        let mut names = BTreeSet::new();
        let mut methods = BTreeSet::new();
        let mut types = BTreeSet::from(["answer-query"]);
        for op in self.operations() {
            if !names.insert(op.name.as_str()) {
                return Err(format!("{} is defined twice", op.name));
            }
            if let Some(method) = op.rust.method() {
                if !methods.insert(method) {
                    return Err(format!("Ed::{method} is named by two operations"));
                }
            }
            if let Some(Dispatch::Bindings(bindings)) = &op.dispatch {
                for binding in bindings {
                    if !types.insert(binding.name.as_str()) {
                        return Err(format!(
                            "{}: binding {} is named twice",
                            op.name, binding.name
                        ));
                    }
                    if let BindingKind::Ed { method, .. } = &binding.kind {
                        if !self.operations().any(|o| o.rust.method() == Some(method)) {
                            return Err(format!(
                                "{}: binding {} calls Ed::{method}, which no operation names",
                                op.name, binding.name
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Group {
    pub fn read(name: &str, text: &str) -> Result<Group, String> {
        if !edom_protocol::sexp::is_symbol(name) {
            return Err(format!("{name:?} is not a group name"));
        }
        let forms = Sexp::parse_file(text).map_err(|e| e.to_string())?;
        let mut sections: Vec<Section> = Vec::new();
        for form in &forms {
            let items = form.as_list().unwrap_or_default();
            match items.first().and_then(Sexp::as_sym) {
                Some("section") => {
                    let fields = Fields::new(&items[1..], "section")?;
                    let doc = fields.doc()?;
                    fields.done(&["doc"])?;
                    sections.push(Section {
                        doc,
                        operations: Vec::new(),
                    });
                }
                Some("operation") => {
                    let op = Operation::read(name, &items[1..])?;
                    let section = sections.last_mut().ok_or_else(|| {
                        format!("{}: a file starts with its (section ..)", op.name)
                    })?;
                    section.operations.push(op);
                }
                _ => return Err(format!("not a section or an operation: {form}")),
            }
        }
        Ok(Group {
            name: name.to_owned(),
            sections,
        })
    }
}

impl Operation {
    fn read(group: &str, items: &[Sexp]) -> Result<Operation, String> {
        let name = items
            .first()
            .and_then(Sexp::as_sym)
            .ok_or("an operation starts with its name")?
            .to_owned();
        let at = |e: String| format!("{name}: {e}");
        let fields = Fields::new(&items[1..], &name).map_err(at)?;
        let doc = fields.doc().map_err(at)?;
        let args = match fields.get("args") {
            None => Vec::new(),
            Some(args) => args
                .iter()
                .map(read_arg)
                .collect::<Result<_, _>>()
                .map_err(at)?,
        };
        let returns = match fields.get("returns") {
            None => None,
            Some([ty]) => Some(read_type(ty).map_err(at)?),
            Some(_) => return Err(at("(returns TYPE)".into())),
        };
        let effect = match fields.one("effect").map_err(at)? {
            Sexp::Sym(s) => s.clone(),
            other => other.to_string(),
        };
        if !EFFECTS.contains(&effect.as_str()) {
            return Err(at(format!("effect {effect} is not one of {EFFECTS:?}")));
        }
        let decide = fields.symbol("decide").map_err(at)?;
        if !DECIDES.contains(&decide.as_str()) {
            return Err(at(format!("decide {decide} is not one of {DECIDES:?}")));
        }
        let answer = fields.symbol("answer").map_err(at)?;
        if !ANSWERS.contains(&answer.as_str()) {
            return Err(at(format!("answer {answer} is not one of {ANSWERS:?}")));
        }
        let wire = match fields.symbol("wire").map_err(at)?.as_str() {
            "query" => Wire::Query,
            "op" => Wire::Op,
            "request" => Wire::Request,
            "notification" => Wire::Notification,
            "none" => Wire::None,
            other => {
                return Err(at(format!(
                    "wire {other} is not query, op, request, notification or none"
                )))
            }
        };
        let rust = read_rust(
            fields
                .get("rust")
                .ok_or_else(|| at("no (rust ..)".into()))?,
        )
        .map_err(at)?;
        let dispatch = match fields.get("dispatch") {
            None => None,
            Some(items) => Some(read_dispatch(items).map_err(at)?),
        };
        let grants = match fields.get("grants") {
            None => None,
            Some(kinds) => Some(
                kinds
                    .iter()
                    .map(|k| match k.as_sym() {
                        Some(kind) if GRANTS.contains(&kind) => Ok(kind.to_owned()),
                        _ => Err(at(format!("grants: {k} is not one of {GRANTS:?}"))),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let since = match fields.get("since") {
            None => None,
            Some([Sexp::Int(n)]) => Some(*n),
            Some(_) => return Err(at("(since VERSION)".into())),
        };
        fields
            .done(&[
                "doc", "args", "returns", "effect", "decide", "answer", "wire", "rust", "dispatch",
                "grants", "since",
            ])
            .map_err(at)?;
        let op = Operation {
            name: name.clone(),
            group: group.to_owned(),
            doc,
            args,
            returns,
            effect,
            decide,
            answer,
            wire,
            rust,
            dispatch,
            grants,
            since,
        };
        op.check().map_err(at)?;
        Ok(op)
    }

    /// The kinds of grant a guarded principal needs for it: its `(grants ..)`, else what
    /// its `decide` implies ([`grants_of_decide`]).
    pub fn grants(&self) -> Vec<&str> {
        match &self.grants {
            Some(kinds) => kinds.iter().map(String::as_str).collect(),
            None => grants_of_decide(&self.decide).to_vec(),
        }
    }

    /// What one operation must say given how it travels (model R1, R4).
    fn check(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for arg in &self.args {
            if !seen.insert(&arg.name) {
                return Err(format!("argument {} twice", arg.name));
            }
        }
        match self.wire {
            Wire::None => {
                if !self.args.is_empty()
                    || self.returns.is_some()
                    || self.since.is_some()
                    || self.grants.is_some()
                {
                    return Err("an operation not on the wire has its Rust signature alone \
                                (no args, returns, grants or since)"
                        .into());
                }
                if matches!(self.rust, Rust::None { .. }) {
                    return Err("an operation on no binding at all".into());
                }
            }
            Wire::Query | Wire::Op | Wire::Request => {
                if self.returns.is_none() || self.since.is_none() {
                    return Err(
                        "an operation on the wire says what it returns and since when".into(),
                    );
                }
            }
            Wire::Notification => {
                if self.returns.is_some() || self.since.is_none() {
                    return Err("a notification says since when, and returns nothing".into());
                }
            }
        }
        match (self.wire, &self.dispatch) {
            (Wire::Request | Wire::Notification, None) => {
                return Err("a request or notification says how it is dispatched".into())
            }
            (Wire::Op | Wire::None, Some(_)) => {
                return Err("only a request, a notification or a query is dispatched \
                            (an operation of a batch is the request ops)"
                    .into())
            }
            (_, Some(Dispatch::None { reason })) if reason.trim().is_empty() => {
                return Err("(dispatch none REASON): a request left out says why".into())
            }
            _ => {}
        }
        match &self.rust {
            Rust::None { reason } if reason.trim().is_empty() => {
                Err("(rust none REASON): a binding left out says why".into())
            }
            Rust::Forward { signature, .. } if signature.starts_with('<') => {
                Err("a generic method is written by hand".into())
            }
            _ => Ok(()),
        }
    }
}

fn read_arg(sexp: &Sexp) -> Result<Arg, String> {
    match sexp.as_list() {
        Some([Sexp::Sym(name), ty]) => Ok(Arg {
            name: name.clone(),
            ty: read_type(ty)?,
        }),
        _ => Err(format!("an argument is (NAME TYPE), not {sexp}")),
    }
}

pub fn read_type(sexp: &Sexp) -> Result<Type, String> {
    match sexp {
        Sexp::Sym(name) if TYPES.contains(&name.as_str()) => Ok(Type::Named(name.clone())),
        Sexp::List(items) => match items.as_slice() {
            [Sexp::Sym(head), t] if head == "list-of" => Ok(Type::ListOf(Box::new(read_type(t)?))),
            [Sexp::Sym(head), rest @ ..] if head == "or" && rest.len() >= 2 => Ok(Type::Or(
                rest.iter().map(read_type).collect::<Result<_, _>>()?,
            )),
            _ => Err(format!("not a type: {sexp}")),
        },
        _ => Err(format!("not a type: {sexp}")),
    }
}

fn read_rust(items: &[Sexp]) -> Result<Rust, String> {
    let (head, rest) = items.split_first().ok_or("(rust ..) is empty")?;
    if head.as_sym() == Some("none") {
        return match rest {
            [Sexp::Str(reason)] => Ok(Rust::None {
                reason: reason.clone(),
            }),
            _ => Err("(rust none REASON)".into()),
        };
    }
    let fields = Fields::new(rest, "rust")?;
    let signature = match fields.get("signature") {
        Some([Sexp::Str(s)]) => s.clone(),
        _ => return Err("(rust .. (signature \"(&self, ..) -> T\"))".into()),
    };
    let rust = match head.as_list() {
        Some([Sexp::Sym(kind), Sexp::Str(method)]) if kind == "forward" => {
            let core = match fields.get("core") {
                None => method.clone(),
                Some([Sexp::Str(core)]) => core.clone(),
                Some(_) => return Err("(core \"method\")".into()),
            };
            fields.done(&["signature", "core"])?;
            Rust::Forward {
                method: method.clone(),
                signature,
                core,
            }
        }
        Some([Sexp::Sym(kind), Sexp::Str(file), Sexp::Str(method)]) if kind == "hand" => {
            fields.done(&["signature"])?;
            Rust::Hand {
                file: file.clone(),
                method: method.clone(),
                signature,
            }
        }
        _ => {
            return Err(format!(
                "(rust (forward \"METHOD\") ..), (rust (hand \"FILE\" \"METHOD\") ..) or \
                 (rust none REASON), not {head}"
            ))
        }
    };
    if !rust.method().is_some_and(is_rust_ident) {
        return Err(format!("{head}: not a method name"));
    }
    Ok(rust)
}

/// `(dispatch none REASON)` or `(dispatch BINDING ...)`, each binding `(core NAME "method"
/// "signature")`, `(ed NAME "method" "signature")` or `(hand NAME "file")`.
fn read_dispatch(items: &[Sexp]) -> Result<Dispatch, String> {
    if let [Sexp::Sym(none), Sexp::Str(reason)] = items {
        if none == "none" {
            return Ok(Dispatch::None {
                reason: reason.clone(),
            });
        }
    }
    if items.is_empty() {
        return Err("(dispatch ..) is empty".into());
    }
    let bindings = items
        .iter()
        .map(|item| {
            let binding = match item.as_list() {
                Some([Sexp::Sym(kind), Sexp::Sym(name), Sexp::Str(method), Sexp::Str(sig)])
                    if kind == "core" || kind == "ed" =>
                {
                    if !is_rust_ident(method) {
                        return Err(format!("{item}: not a method name"));
                    }
                    let (method, signature) = (method.clone(), sig.clone());
                    Binding {
                        name: name.clone(),
                        kind: match kind.as_str() {
                            "core" => BindingKind::Core { method, signature },
                            _ => BindingKind::Ed { method, signature },
                        },
                    }
                }
                Some([Sexp::Sym(kind), Sexp::Sym(name), Sexp::Str(file)]) if kind == "hand" => {
                    Binding {
                        name: name.clone(),
                        kind: BindingKind::Hand { file: file.clone() },
                    }
                }
                _ => {
                    return Err(format!(
                        "a binding is (core NAME \"method\" \"signature\"), (ed NAME \"method\" \
                         \"signature\") or (hand NAME \"file\"), not {item}"
                    ))
                }
            };
            if !edom_protocol::sexp::is_symbol(&binding.name) {
                return Err(format!("{}: not a binding name", binding.name));
            }
            Ok(binding)
        })
        .collect::<Result<_, String>>()?;
    Ok(Dispatch::Bindings(bindings))
}

fn is_rust_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The `(NAME VALUE ...)` fields of a form, each at most once.
struct Fields<'a> {
    fields: Vec<(&'a str, &'a [Sexp])>,
}

impl<'a> Fields<'a> {
    fn new(items: &'a [Sexp], what: &str) -> Result<Fields<'a>, String> {
        let mut fields: Vec<(&str, &[Sexp])> = Vec::new();
        for item in items {
            let Some((Sexp::Sym(name), values)) = item.as_list().and_then(|l| l.split_first())
            else {
                return Err(format!("{what}: a field is (NAME VALUE ...), not {item}"));
            };
            if fields.iter().any(|(n, _)| n == name) {
                return Err(format!("{what}: field {name} twice"));
            }
            fields.push((name, values));
        }
        Ok(Fields { fields })
    }

    fn get(&self, name: &str) -> Option<&'a [Sexp]> {
        self.fields
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| *v)
    }

    fn one(&self, name: &str) -> Result<&'a Sexp, String> {
        match self.get(name) {
            Some([value]) => Ok(value),
            Some(_) => Err(format!("({name} VALUE)")),
            None => Err(format!("no ({name} ..)")),
        }
    }

    fn symbol(&self, name: &str) -> Result<String, String> {
        self.one(name)?
            .as_sym()
            .map(str::to_owned)
            .ok_or_else(|| format!("({name} SYMBOL)"))
    }

    /// `(doc "line" ...)`: at least one line, the first not empty.
    fn doc(&self) -> Result<Vec<String>, String> {
        let lines = self.get("doc").ok_or("no (doc ..)")?;
        let lines: Vec<String> = lines
            .iter()
            .map(|l| l.as_str().map(str::to_owned).ok_or("(doc \"line\" ...)"))
            .collect::<Result<_, _>>()?;
        if lines.first().is_none_or(|l| l.trim().is_empty()) {
            return Err("(doc ..) starts with a line of text".into());
        }
        Ok(lines)
    }

    fn done(&self, known: &[&str]) -> Result<(), String> {
        match self.fields.iter().find(|(n, _)| !known.contains(n)) {
            Some((name, _)) => Err(format!("unknown field {name}")),
            None => Ok(()),
        }
    }
}

/// The camel-case name of `name` (`buffer-substring` is `BufferSubstring`).
pub fn camel(name: &str) -> String {
    name.split('-')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// The Rust name of an argument (`prefix-arg` is `prefix_arg`).
pub fn snake(name: &str) -> String {
    name.replace('-', "_")
}
