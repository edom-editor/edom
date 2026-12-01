//! The catalogue as data at run time: `protocol/src/api_info/gen.rs`, every operation a
//! runtime reaches over the wire (a query, an operation of a batch, a request or a
//! notification), which the `api-info` query answers (decision 0193).

use crate::header;
use crate::model::{Catalogue, Wire, TYPES};

/// Where it is written.
pub const FILE: &str = "protocol/src/api_info/gen.rs";

fn wire_name(wire: Wire) -> &'static str {
    match wire {
        Wire::Query => "query",
        Wire::Op => "op",
        Wire::Request => "request",
        Wire::Notification => "notification",
        Wire::None => "none",
    }
}

/// `s` as a Rust string literal.
fn lit(s: &str) -> String {
    format!("{s:?}")
}

pub fn generate(catalogue: &Catalogue) -> Result<String, String> {
    let mut out = header("//");
    out.push_str(
        "//! Every operation of the catalogue a runtime reaches over the wire, as data: what\n\
         //! the `api-info` query answers (decision 0193).\n\n\
         use super::OperationInfo;\n\n\
         /// The names a type of the catalogue is built from.\n\
         pub(super) static TYPES: &[&str] = &[\n",
    );
    for ty in TYPES {
        out.push_str(&format!("    {},\n", lit(ty)));
    }
    out.push_str("];\n\n/// The operations, in the catalogue's order.\npub(super) static OPERATIONS: &[OperationInfo] = &[\n");
    for op in catalogue.operations() {
        if op.wire == Wire::None {
            continue;
        }
        let since = op
            .since
            .ok_or_else(|| format!("{}: on the wire with no since", op.name))?;
        let args: Vec<String> = op
            .args
            .iter()
            .map(|a| format!("({}, {})", lit(&a.name), lit(&a.ty.to_string())))
            .collect();
        let grants: Vec<String> = op.grants().iter().map(|g| lit(g)).collect();
        let doc: Vec<String> = op.doc.iter().map(|l| lit(l)).collect();
        out.push_str(&format!(
            "    OperationInfo {{\n        name: {},\n        group: {},\n        wire: {},\n        \
             args: &[{}],\n        returns: {},\n        effect: {},\n        decide: {},\n        \
             grants: &[{}],\n        answer: {},\n        since: {since},\n        doc: &[{}],\n    }},\n",
            lit(&op.name),
            lit(&op.group),
            lit(wire_name(op.wire)),
            args.join(", "),
            match &op.returns {
                Some(ty) => format!("Some({})", lit(&ty.to_string())),
                None => "None".to_owned(),
            },
            lit(&op.effect),
            lit(&op.decide),
            grants.join(", "),
            lit(&op.answer),
            doc.join(", "),
        ));
    }
    out.push_str("];\n");
    Ok(out)
}
