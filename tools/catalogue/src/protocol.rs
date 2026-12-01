//! The protocol's binding: `protocol/src/message/gen.rs`, the `Query` and `Op` enums of the
//! operations whose `wire` is `query` or `op`, with their encoders and decoders.

use crate::model::{camel, snake, Catalogue, Operation, Type, Wire};
use crate::{doc_comment, header};

/// The Rust type of a catalogue type on the wire.
pub fn rust_type(ty: &Type) -> Result<String, String> {
    if let Some(inner) = ty.optional() {
        return Ok(format!("Option<{}>", rust_type(inner)?));
    }
    Ok(match ty {
        Type::Named(name) => match name.as_str() {
            "int" => "i64",
            "size" | "position" | "offset" | "index" | "overlay" => "u64",
            "node" => "NodeId",
            "string" => "String",
            "bool" => "bool",
            "value" => "Value",
            "node-ref" => "NodeRef",
            "node-content" => "NodeSpec",
            "element-match" => "ElementMatch",
            _ => return Err(format!("{ty} is not on the wire yet")),
        }
        .to_owned(),
        Type::ListOf(inner) if inner.is("string") => "Vec<String>".to_owned(),
        _ => return Err(format!("{ty} is not on the wire yet")),
    })
}

fn is_uint(ty: &Type) -> bool {
    ["size", "position", "offset", "index", "overlay", "node"]
        .iter()
        .any(|name| ty.is(name))
}

/// The expression that writes field `var` (a reference) of type `ty`.
fn encode(var: &str, ty: &Type) -> Result<String, String> {
    if let Some(inner) = ty.optional() {
        return if is_uint(inner) {
            Ok(format!("opt_uint(*{var})"))
        } else if inner.is("string") {
            Ok(format!(
                "{var}.as_deref().map_or_else(Sexp::nil, Sexp::str)"
            ))
        } else {
            Err(format!("{ty} is not on the wire yet"))
        };
    }
    if is_uint(ty) {
        return Ok(format!("uint(*{var})"));
    }
    Ok(match ty {
        Type::Named(name) => match name.as_str() {
            "int" => format!("Sexp::Int(*{var})"),
            "string" => format!("Sexp::str(&**{var})"),
            "bool" => format!("Sexp::Bool(*{var})"),
            "value" | "node-ref" | "node-content" | "element-match" => format!("{var}.to_sexp()"),
            _ => return Err(format!("{ty} is not on the wire yet")),
        },
        Type::ListOf(inner) if inner.is("string") => {
            format!("Sexp::list({var}.iter().map(|name| Sexp::str(&**name)))")
        }
        _ => return Err(format!("{ty} is not on the wire yet")),
    })
}

/// The expression that reads datum `var` (a `&Sexp`) as type `ty`, `?` on error.
fn decode(var: &str, ty: &Type) -> Result<String, String> {
    if let Some(inner) = ty.optional() {
        return if is_uint(inner) {
            Ok(format!("as_opt_uint({var})?"))
        } else if inner.is("string") {
            Ok(format!(
                "if {var}.is_nil() {{ None }} else {{ Some(as_string({var})?) }}"
            ))
        } else {
            Err(format!("{ty} is not on the wire yet"))
        };
    }
    if is_uint(ty) {
        return Ok(format!("as_uint({var})?"));
    }
    Ok(match ty {
        Type::Named(name) => match name.as_str() {
            "int" => format!(
                "{var}.as_int().ok_or_else(|| format!(\"expected an integer, got {{{var}}}\"))?"
            ),
            "string" => format!("as_string({var})?"),
            "bool" => format!("as_flag({var})?"),
            "value" => format!("Value::from_sexp({var})?"),
            "node-ref" => format!("NodeRef::from_sexp({var})?"),
            "node-content" => format!("NodeSpec::from_sexp({var})?"),
            "element-match" => format!("ElementMatch::from_sexp({var})?"),
            _ => return Err(format!("{ty} is not on the wire yet")),
        },
        Type::ListOf(inner) if inner.is("string") => format!("as_strings({var})?"),
        _ => return Err(format!("{ty} is not on the wire yet")),
    })
}

/// `Name { a, b }`, or `Name` without arguments.
fn pattern(enum_name: &str, op: &Operation) -> String {
    let name = format!("{enum_name}::{}", camel(&op.name));
    if op.args.is_empty() {
        name
    } else {
        let fields: Vec<String> = op.args.iter().map(|a| snake(&a.name)).collect();
        format!("{name} {{ {} }}", fields.join(", "))
    }
}

fn enum_def(out: &mut String, doc: &str, name: &str, ops: &[&Operation]) -> Result<(), String> {
    out.push_str(&format!(
        "/// {doc}\n#[derive(Debug, Clone, PartialEq, Eq)]\npub enum {name} {{\n"
    ));
    for op in ops {
        out.push_str(&doc_comment(&op.doc, "    "));
        if op.args.is_empty() {
            out.push_str(&format!("    {},\n", camel(&op.name)));
        } else {
            out.push_str(&format!("    {} {{\n", camel(&op.name)));
            for arg in &op.args {
                out.push_str(&format!(
                    "        {}: {},\n",
                    snake(&arg.name),
                    rust_type(&arg.ty).map_err(|e| format!("{}: {e}", op.name))?
                ));
            }
            out.push_str("    },\n");
        }
    }
    out.push_str("}\n\n");
    Ok(())
}

/// The decoder arm of `op` for `(name, args)`.
fn decode_arm(enum_name: &str, op: &Operation) -> Result<String, String> {
    let vars: Vec<String> = op.args.iter().map(|a| snake(&a.name)).collect();
    let variant = format!("{enum_name}::{}", camel(&op.name));
    let value = if op.args.is_empty() {
        variant
    } else {
        let fields = op
            .args
            .iter()
            .map(|a| {
                let var = snake(&a.name);
                decode(&var, &a.ty).map(|e| format!("{var}: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{}: {e}", op.name))?;
        format!("{variant} {{ {} }}", fields.join(", "))
    };
    Ok(format!(
        "            (\"{}\", [{}]) => Ok({value}),\n",
        op.name,
        vars.join(", ")
    ))
}

fn encoded_args(op: &Operation) -> Result<Vec<String>, String> {
    op.args
        .iter()
        .map(|a| encode(&snake(&a.name), &a.ty))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", op.name))
}

pub fn generate(catalogue: &Catalogue) -> Result<String, String> {
    let queries: Vec<&Operation> = catalogue.on_wire(Wire::Query).collect();
    let ops: Vec<&Operation> = catalogue.on_wire(Wire::Op).collect();
    let mut out = String::new();
    out.push_str(&header("//"));
    out.push_str(
        "//! The queries and the operations of a batch (docs/reference/protocol.md §7 `ops`, \
         `query`),\n//! as the catalogue defines them.\n\nuse super::*;\n\n",
    );
    enum_def(&mut out, "One operation of an `ops` batch.", "Op", &ops)?;
    enum_def(&mut out, "The `get` part of a `query`.", "Query", &queries)?;

    out.push_str("impl Op {\n");
    out.push_str("    /// The operation's name on the wire (`insert`, `insert-node`, ...).\n");
    out.push_str("    pub fn wire_name(&self) -> &'static str {\n        match self {\n");
    for op in &ops {
        let variant = format!("Op::{}", camel(&op.name));
        let pattern = if op.args.is_empty() {
            variant
        } else {
            format!("{variant} {{ .. }}")
        };
        out.push_str(&format!("            {pattern} => \"{}\",\n", op.name));
    }
    out.push_str("        }\n    }\n\n");
    out.push_str("    pub fn to_sexp(&self) -> Sexp {\n        match self {\n");
    for op in &ops {
        out.push_str(&format!(
            "            {} => field(\"{}\", [{}]),\n",
            pattern("Op", op),
            op.name,
            encoded_args(op)?.join(", ")
        ));
    }
    out.push_str("        }\n    }\n\n");
    out.push_str(
        "    pub fn from_sexp(datum: &Sexp) -> Result<Op, String> {\n        \
         let items = datum.as_list().ok_or(\"operation must be a list\")?;\n        \
         let (head, args) = items.split_first().ok_or(\"empty operation\")?;\n        \
         match (\n            head.as_sym().ok_or(\"operation must start with a symbol\")?,\n            \
         args,\n        ) {\n",
    );
    for op in &ops {
        out.push_str(&decode_arm("Op", op)?);
    }
    out.push_str(
        "            (name, _) => Err(format!(\"unknown or ill-formed operation {name}\")),\n        \
         }\n    }\n}\n\n",
    );

    out.push_str("impl Query {\n");
    out.push_str("    pub(super) fn to_values(&self) -> Vec<Sexp> {\n        match self {\n");
    for op in &queries {
        let mut items = vec![format!("Sexp::sym(\"{}\")", op.name)];
        items.extend(encoded_args(op)?);
        out.push_str(&format!(
            "            {} => vec![{}],\n",
            pattern("Query", op),
            items.join(", ")
        ));
    }
    out.push_str("        }\n    }\n\n");
    out.push_str(
        "    pub(super) fn from_values(values: &[Sexp]) -> Result<Query, String> {\n        \
         let (head, args) = values.split_first().ok_or(\"empty get\")?;\n        \
         match (head.as_sym().ok_or(\"get must start with a symbol\")?, args) {\n",
    );
    for op in &queries {
        out.push_str(&decode_arm("Query", op)?);
    }
    out.push_str(
        "            (name, _) => Err(format!(\"unknown or ill-formed query {name}\")),\n        \
         }\n    }\n}\n",
    );
    Ok(out)
}
