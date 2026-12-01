//! The Racket wire: `lisp/runtime/gen/ops.rkt`, an encoder for each operation of a batch
//! (`op-insert`, ...) and the check of a query's `get`, over `lisp/runtime/wire-types.rkt`.

use crate::header;
use crate::model::{Catalogue, Operation, Type, Wire};

/// How an argument of an operation is checked before the message is made, and how it is
/// written into it.
struct ArgForm {
    /// `(PREDICATE "what it expects")`, checked first, in order.
    check: Option<(&'static str, &'static str)>,
    /// The expression written into the message, `{}` the argument.
    write: &'static str,
}

fn arg_form(ty: &Type) -> Result<ArgForm, String> {
    let check = |pred, what| ArgForm {
        check: Some((pred, what)),
        write: "{}",
    };
    if let Some(inner) = ty.optional() {
        return if inner.is("index") {
            Ok(ArgForm {
                check: None,
                write: "(index-or-nil 'WHO {})",
            })
        } else if inner.is("string") {
            Ok(ArgForm {
                check: Some(("string-or-false?", "string or #f")),
                write: "(or {} '())",
            })
        } else {
            Err(format!("{ty} is not an argument of an operation yet"))
        };
    }
    Ok(match ty {
        Type::Named(name) => match name.as_str() {
            "position" => check("uint?", "position"),
            "offset" => check("uint?", "offset"),
            "string" => check("string?", "string?"),
            "value" => check("wire-value?", "wire-value?"),
            "node-ref" => check("node-ref?", "node"),
            "node-content" => ArgForm {
                check: None,
                write: "(node-content {})",
            },
            _ => return Err(format!("{ty} is not an argument of an operation yet")),
        },
        _ => return Err(format!("{ty} is not an argument of an operation yet")),
    })
}

/// The predicate a query's argument of type `ty` must satisfy.
fn query_predicate(ty: &Type) -> Result<&'static str, String> {
    if let Some(inner) = ty.optional() {
        return if ["size", "position", "offset", "index", "overlay", "node"]
            .iter()
            .any(|name| inner.is(name))
        {
            Ok("uint-or-nil?")
        } else {
            Err(format!("{ty} is not an argument of a query yet"))
        };
    }
    Ok(match ty {
        Type::Named(name) => match name.as_str() {
            "size" | "position" | "offset" | "index" | "overlay" | "node" => "uint?",
            "int" => "exact-integer?",
            "string" => "string?",
            "bool" => "boolean?",
            "element-match" => "element-match?",
            _ => return Err(format!("{ty} is not an argument of a query yet")),
        },
        Type::ListOf(inner) if inner.is("string") => "string-list?",
        _ => return Err(format!("{ty} is not an argument of a query yet")),
    })
}

fn comment(doc: &[String]) -> String {
    doc.iter()
        .map(|line| {
            if line.is_empty() {
                ";;\n".to_owned()
            } else {
                format!(";; {line}\n")
            }
        })
        .collect()
}

fn encoder(op: &Operation) -> Result<String, String> {
    let who = format!("op-{}", op.name);
    let params: Vec<&str> = op.args.iter().map(|a| a.name.as_str()).collect();
    let mut out = comment(&op.doc);
    out.push_str(&format!("(define ({who} {})\n", params.join(" ")));
    let mut written = Vec::new();
    for arg in &op.args {
        let form = arg_form(&arg.ty).map_err(|e| format!("{}: {e}", op.name))?;
        if let Some((pred, what)) = form.check {
            out.push_str(&format!(
                "  (check '{who} {pred} \"{what}\" {})\n",
                arg.name
            ));
        }
        written.push(form.write.replace("{}", &arg.name).replace("WHO", &who));
    }
    let written: Vec<String> = written.into_iter().map(|w| format!(",{w}")).collect();
    out.push_str(&format!("  `({} {}))\n\n", op.name, written.join(" ")));
    Ok(out)
}

pub fn generate(catalogue: &Catalogue) -> Result<String, String> {
    let ops: Vec<&Operation> = catalogue.on_wire(Wire::Op).collect();
    let queries: Vec<&Operation> = catalogue.on_wire(Wire::Query).collect();
    let mut out = String::from("#lang racket/base\n");
    out.push_str(&header(";;"));
    out.push_str(
        ";; The encoders of the operations of an `ops` batch, and the check of a query's `get`\n\
         ;; (docs/reference/protocol.md §7), as the catalogue defines them. wire.rkt provides them.\n\n\
         (require \"../wire-types.rkt\")\n\n(provide (protect-out",
    );
    for op in &ops {
        out.push_str(&format!(" op-{}", op.name));
    }
    out.push_str(" query-get-ok?))\n\n");
    for op in &ops {
        out.push_str(&encoder(op)?);
    }
    out.push_str(
        ";; What each query's arguments must be, by its name.\n(define query-arguments\n  (hasheq",
    );
    for op in &queries {
        let preds = op
            .args
            .iter()
            .map(|a| query_predicate(&a.ty))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{}: {e}", op.name))?;
        let mut list = String::from("(list");
        for pred in preds {
            list.push(' ');
            list.push_str(pred);
        }
        out.push_str(&format!("\n   '{} {list})", op.name));
    }
    out.push_str(
        "))\n\n\
         ;; Whether `get` is a query of the catalogue's with arguments it takes.\n\
         (define (query-get-ok? get)\n  \
         (and (pair? get)\n       \
         (list? get)\n       \
         (let ([preds (hash-ref query-arguments (car get) #f)])\n         \
         (and preds\n              \
         (= (length (cdr get)) (length preds))\n              \
         (for/and ([ok? (in-list preds)] [v (in-list (cdr get))])\n                \
         (and (ok? v) #t))))))\n",
    );
    Ok(out)
}
