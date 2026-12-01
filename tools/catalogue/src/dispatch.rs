//! The runtimes' binding: `packages/api/src/dispatch/gen.rs`, one request type per binding
//! of a request, notification or query of the catalogue, each served by the core's method
//! or `Ed`'s that the binding names, and the table of what serves each operation (decision
//! 0189). `edom_api::host::dispatch` serves them; the Lisp host makes one for every request
//! it serves.

use crate::ed::parameters;
use crate::header;
use crate::model::{camel, Binding, BindingKind, Catalogue, Dispatch, Operation, Wire};

/// The file the generated binding goes in, from the repository's root.
pub const FILE: &str = "packages/api/src/dispatch/gen.rs";

/// The binding of every query that says no `(dispatch ..)` of its own: the query answered
/// for the request served now, as the core decides it (docs/reference/protocol.md §7
/// `query`).
pub fn query_binding() -> Binding {
    Binding {
        name: "answer-query".to_owned(),
        kind: BindingKind::Core {
            method: "query_mut".to_owned(),
            signature: "(&mut self, buffer: BufferId, query: &Query) -> Result<Value, WireError>"
                .to_owned(),
        },
    }
}

/// The wire's name for `wire`.
fn wire_name(wire: Wire) -> &'static str {
    match wire {
        Wire::Query => "query",
        Wire::Op => "op",
        Wire::Request => "request",
        Wire::Notification => "notification",
        Wire::None => "none",
    }
}

/// The operations a runtime sends, each with its bindings, or the reason it has none.
pub fn served(catalogue: &Catalogue) -> Vec<(&Operation, Result<Vec<Binding>, String>)> {
    catalogue
        .operations()
        .filter(|op| matches!(op.wire, Wire::Query | Wire::Request | Wire::Notification))
        .map(|op| {
            let bindings = match &op.dispatch {
                Some(Dispatch::Bindings(bindings)) => Ok(bindings.clone()),
                Some(Dispatch::None { reason }) => Err(reason.clone()),
                None => Ok(vec![query_binding()]),
            };
            (op, bindings)
        })
        .collect()
}

/// `ty` with each borrow given the request's lifetime: `&str` is `&'r str`.
fn with_lifetime(ty: &str) -> String {
    let mut out = String::new();
    let mut chars = ty.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '&' && chars.peek() != Some(&'\'') {
            out.push_str("'r ");
        }
    }
    out
}

/// The request type of `binding`, of operation `op` (`OPERATION`), and its `Serve`.
fn request_type(op_name: &str, group: &str, binding: &Binding) -> Result<String, String> {
    let (method, signature, receiver) = match &binding.kind {
        BindingKind::Core { method, signature } => (method, signature, "ed.core_mut()"),
        BindingKind::Ed { method, signature } => (method, signature, "ed"),
        BindingKind::Hand { .. } => return Ok(String::new()),
    };
    let at = |e: String| format!("{op_name}: {}: {e}", binding.name);
    let (params, rest) = parameters(signature).map_err(at)?;
    let (first, params) = params
        .split_first()
        .ok_or_else(|| at("no receiver".to_owned()))?;
    if first != "&self" && first != "&mut self" {
        return Err(at(format!(
            "the receiver is &self or &mut self, not {first}"
        )));
    }
    let reply = match rest.strip_prefix("->") {
        Some(ty) => ty.trim().to_owned(),
        None if rest.is_empty() => "()".to_owned(),
        None => return Err(at(format!("what follows the parameters is {rest:?}"))),
    };
    if reply.contains('&') || reply.contains("impl ") {
        return Err(at(format!("a reply owns what it holds, not {reply}")));
    }
    let mut fields = Vec::new();
    for param in params {
        let (name, ty) = param
            .split_once(':')
            .ok_or_else(|| at(format!("a parameter is NAME: TYPE, not {param:?}")))?;
        let (name, ty) = (name.trim(), ty.trim());
        if ty.contains("impl ") || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(at(format!(
                "a request's field is a name and a type, not {param:?}"
            )));
        }
        fields.push((name.to_owned(), with_lifetime(ty)));
    }
    let borrows = fields.iter().any(|(_, ty)| ty.contains("&'r"));
    let ty = camel(&binding.name);
    let (generics, elided) = match borrows {
        true => ("<'r>", "<'_>"),
        false => ("", ""),
    };
    let what = match &binding.kind {
        BindingKind::Ed { .. } => format!("`Ed::{method}`, as a native package calls it"),
        _ => format!("the core's `{method}`"),
    };
    let mut out = format!(
        "/// `{op_name}` (api/catalogue/{group}.sexp), served by {what}.\npub struct {ty}{generics} {{\n"
    );
    for (name, ty) in &fields {
        out.push_str(&format!("    pub {name}: {ty},\n"));
    }
    out.push_str("}\n\n");
    let args: Vec<String> = fields
        .iter()
        .map(|(name, _)| format!("self.{name}"))
        .collect();
    let returns = match reply.as_str() {
        "()" => String::new(),
        _ => format!(" -> {reply}"),
    };
    out.push_str(&format!(
        "impl Serve for {ty}{elided} {{\n    type Reply = {reply};\n    \
         const OPERATION: &'static str = \"{op_name}\";\n\n    \
         fn serve(self, ed: &mut Ed<'_>){returns} {{\n        {receiver}.{method}({})\n    }}\n}}\n\n",
        args.join(", ")
    ));
    Ok(out)
}

pub fn generate(catalogue: &Catalogue) -> Result<String, String> {
    let served = served(catalogue);
    let mut out = header("//");
    out.push_str(
        "//! The request types of [`crate::host::dispatch`], one per binding of a request, a\n\
         //! notification or a query of the catalogue, and [`OPERATIONS`], what serves each\n\
         //! operation a runtime sends (decision 0189).\n\n\
         use super::{Serve, Served};\nuse crate::Ed;\n#[allow(unused_imports)]\nuse edom_core::*;\n\n",
    );
    let mut hand = Vec::new();
    let mut types = String::new();
    let mut query_done = false;
    for (op, bindings) in &served {
        let Ok(bindings) = bindings else { continue };
        for binding in bindings {
            if let BindingKind::Hand { .. } = binding.kind {
                hand.push(camel(&binding.name));
                continue;
            }
            if op.dispatch.is_none() {
                if query_done {
                    continue;
                }
                query_done = true;
                types.push_str(&request_type("query", "text", binding)?);
                continue;
            }
            types.push_str(&request_type(&op.name, &op.group, binding)?);
        }
    }
    if !hand.is_empty() {
        let names = match hand.as_slice() {
            [one] => one.clone(),
            _ => format!("{{{}}}", hand.join(", ")),
        };
        out.push_str(&format!("pub use super::{names};\n\n"));
    }
    out.push_str(&types);
    out.push_str(
        "/// Every query, request and notification of the catalogue: the request types that serve\n\
         /// it, or why none does.\npub const OPERATIONS: &[Served] = &[\n",
    );
    for (op, bindings) in &served {
        let (types, unserved) = match bindings {
            Ok(bindings) => (
                bindings
                    .iter()
                    .map(|b| format!("\"{}\"", camel(&b.name)))
                    .collect::<Vec<_>>()
                    .join(", "),
                "None".to_owned(),
            ),
            Err(reason) => (String::new(), format!("Some({reason:?})")),
        };
        out.push_str(&format!(
            "    Served {{ operation: \"{}\", wire: \"{}\", decide: \"{}\", types: &[{types}], unserved: {unserved} }},\n",
            op.name,
            wire_name(op.wire),
            op.decide
        ));
    }
    out.push_str("];\n");
    Ok(out)
}

/// What breaks the hand-written bindings: a `(hand NAME FILE)` whose file has no
/// `pub struct` of NAME's type with a `Serve` of it.
pub fn conformance(catalogue: &Catalogue, api_src: &std::path::Path) -> Vec<String> {
    let mut problems = Vec::new();
    for (op, bindings) in served(catalogue) {
        for binding in bindings.unwrap_or_default() {
            let BindingKind::Hand { file } = &binding.kind else {
                continue;
            };
            let ty = camel(&binding.name);
            let text = std::fs::read_to_string(api_src.join(file)).unwrap_or_default();
            let has_type = text.contains(&format!("pub struct {ty} "))
                || text.contains(&format!("pub struct {ty}<"));
            let serves = text
                .lines()
                .any(|line| line.starts_with("impl") && line.contains(&format!("Serve for {ty}")));
            if !has_type || !serves {
                problems.push(format!(
                    "{}: binding {} is not a request type with Serve in {file}",
                    op.name, binding.name
                ));
            }
        }
    }
    problems
}
