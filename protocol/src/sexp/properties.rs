//! The reader on any input (decision 0153): it never panics, it stops at the nesting limit
//! however deep the input goes, an error's offset is inside the input and on a character
//! boundary, and every datum the writer writes reads back as itself.

use proptest::prelude::*;

use super::*;

fn datum() -> impl Strategy<Value = Sexp> {
    let leaf = prop_oneof![
        any::<i64>().prop_map(Sexp::Int),
        any::<String>().prop_map(Sexp::Str),
        "[a-z][a-z0-9-]{0,10}".prop_map(Sexp::Sym),
        any::<bool>().prop_map(Sexp::Bool),
    ];
    leaf.prop_recursive(6, 64, 5, |inner| {
        proptest::collection::vec(inner, 0..5).prop_map(Sexp::List)
    })
}

/// Input that looks like the wire's often enough to get past the first character: the
/// wire's own punctuation and escapes mixed with anything.
fn input() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        Just("(".to_owned()),
        Just(")".to_owned()),
        Just("\"".to_owned()),
        Just("\\".to_owned()),
        Just("\\U".to_owned()),
        Just("\\u".to_owned()),
        Just("#t".to_owned()),
        Just("#".to_owned()),
        Just(" ".to_owned()),
        Just("-".to_owned()),
        Just("9223372036854775808".to_owned()),
        Just("ops".to_owned()),
        Just("λ".to_owned()),
        Just("\u{2028}".to_owned()),
        "[0-9a-fA-F]{1,9}",
        any::<String>(),
    ];
    prop_oneof![
        any::<String>(),
        proptest::collection::vec(piece, 0..24).prop_map(|p| p.concat()),
    ]
}

fn check_error(input: &str, error: &ParseError) -> Result<(), TestCaseError> {
    prop_assert!(
        error.offset <= input.len(),
        "offset {} of {:?}",
        error.offset,
        input
    );
    prop_assert!(
        input.is_char_boundary(error.offset),
        "offset {} of {:?}",
        error.offset,
        input
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

    #[test]
    fn the_reader_never_panics_and_errors_point_into_the_input(input in input()) {
        if let Err(error) = Sexp::parse(&input) {
            check_error(&input, &error)?;
        }
    }

    #[test]
    fn what_the_writer_writes_reads_back(datum in datum()) {
        let text = datum.to_string();
        prop_assert_eq!(Sexp::parse(&text).unwrap(), datum, "text was {}", text);
    }

    /// Any prefix of a written datum but the whole is incomplete: an error, never a
    /// different datum and never a panic.
    #[test]
    fn a_cut_datum_is_an_error(datum in datum(), cut in any::<prop::sample::Index>()) {
        let text = datum.to_string();
        let mut at = cut.index(text.len().max(1));
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        let prefix = &text[..at];
        match Sexp::parse(prefix) {
            Ok(other) => {
                // Only an atom cut short can still be a datum (`123` from `1234`, `ab`
                // from `abc`, `-` is not one).
                prop_assert!(!matches!(datum, Sexp::List(_) | Sexp::Str(_)), "{:?} read {:?}", prefix, other);
            }
            Err(error) => check_error(prefix, &error)?,
        }
    }
}

// spec: lisp/runtime#R68
#[test]
fn nesting_stops_at_the_limit_however_deep_the_input() {
    let nested = |n: usize| format!("{}{}", "(".repeat(n), ")".repeat(n));
    // The outermost list is at depth 0: MAX_DEPTH + 1 lists read, one more does not.
    assert!(Sexp::parse(&nested(MAX_DEPTH + 1)).is_ok());
    let error = Sexp::parse(&nested(MAX_DEPTH + 2)).unwrap_err();
    assert_eq!(error.message, "nesting too deep");
    // Far deeper than the stack would take: an error at the limit, not an overflow.
    let deep = "(".repeat(1_000_000);
    let error = Sexp::parse(&deep).unwrap_err();
    assert_eq!(error.message, "nesting too deep");
    assert_eq!(error.offset, MAX_DEPTH + 1);
}
