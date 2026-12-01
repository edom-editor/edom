//! Properties of the codec (decision 0153): every message variant has a sample that goes
//! through text and back, and the variants that carry free text, values and numbers go
//! through and back whatever those are.

use proptest::prelude::*;

use super::tests::{core_samples, lisp_samples};
use super::*;
use crate::frame::{read_frame, write_frame};

/// Which variant `m` is, numbered from 0. No arm is a wildcard: a variant added to
/// [`CoreToLisp`] does not compile here until it has a number, and
/// [`every_variant_has_a_sample_that_round_trips`] fails until a sample of it is in
/// `core_samples`.
fn core_variant(m: &CoreToLisp) -> usize {
    match m {
        CoreToLisp::Welcome { .. } => 0,
        CoreToLisp::Invoke(_) => 1,
        CoreToLisp::Reply { .. } => 2,
        CoreToLisp::Hook { .. } => 3,
        CoreToLisp::Event { .. } => 4,
        CoreToLisp::Cancel { .. } => 5,
        CoreToLisp::ProcessOutput { .. } => 6,
        CoreToLisp::ProcessExit { .. } => 7,
        CoreToLisp::Grant { .. } => 8,
        CoreToLisp::Setting { .. } => 9,
        CoreToLisp::AdviceState { .. } => 10,
        CoreToLisp::LoadPackage { .. } => 11,
        CoreToLisp::RunConfig { .. } => 12,
    }
}

/// How many variants [`core_variant`] numbers.
const CORE_VARIANTS: usize = 13;

/// [`core_variant`] for [`LispToCore`].
fn lisp_variant(m: &LispToCore) -> usize {
    match m {
        LispToCore::Hello { .. } => 0,
        LispToCore::Ready => 1,
        LispToCore::Done { .. } => 2,
        LispToCore::Ops { .. } => 3,
        LispToCore::Subscribe { .. } => 4,
        LispToCore::DefineMode { .. } => 5,
        LispToCore::Unsubscribe { .. } => 6,
        LispToCore::Advise { .. } => 7,
        LispToCore::Unadvise { .. } => 8,
        LispToCore::DefineDerivedMode { .. } => 9,
        LispToCore::ReadFromMinibuffer { .. } => 10,
        LispToCore::Query { .. } => 11,
        LispToCore::DefineCommand { .. } => 12,
        LispToCore::BindKey { .. } => 13,
        LispToCore::DefineFace { .. } => 14,
        LispToCore::LabelKey { .. } => 15,
        LispToCore::DefinePackage { .. } => 16,
        LispToCore::DefineSetting { .. } => 17,
        LispToCore::UnbindKey { .. } => 18,
        LispToCore::Message { .. } => 19,
        LispToCore::GcPause { .. } => 20,
        LispToCore::PackageLoaded { .. } => 21,
        LispToCore::RunCommand { .. } => 22,
        LispToCore::CreateBuffer { .. } => 23,
        LispToCore::ProcessStart { .. } => 24,
        LispToCore::AccessRefused { .. } => 25,
        LispToCore::ProcessSend { .. } => 26,
        LispToCore::ProcessClose { .. } => 27,
        LispToCore::ProcessKill { .. } => 28,
        LispToCore::File { .. } => 29,
        LispToCore::Chain { .. } => 30,
        LispToCore::Net { .. } => 31,
        LispToCore::DefineFunction { .. } => 32,
        LispToCore::Call { .. } => 33,
        LispToCore::DefineHook { .. } => 34,
        LispToCore::RunHook { .. } => 35,
        LispToCore::ProvideService { .. } => 36,
        LispToCore::ServiceSet { .. } => 37,
    }
}

/// How many variants [`lisp_variant`] numbers.
const LISP_VARIANTS: usize = 38;

fn core_round_trip(m: &CoreToLisp) -> Result<(), TestCaseError> {
    let text = m.to_sexp().to_string();
    let parsed = Sexp::parse(&text).map_err(|e| TestCaseError::fail(format!("{e}: {text}")))?;
    let back =
        CoreToLisp::from_sexp(&parsed).map_err(|e| TestCaseError::fail(format!("{e}: {text}")))?;
    prop_assert_eq!(&back, m, "text was {}", text);
    // And framed, as the transport sends it.
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &m.to_sexp()).unwrap();
    let framed = read_frame(&mut bytes.as_slice()).unwrap();
    prop_assert_eq!(CoreToLisp::from_sexp(&framed).unwrap(), m.clone());
    Ok(())
}

fn lisp_round_trip(m: &LispToCore) -> Result<(), TestCaseError> {
    let text = m.to_sexp().to_string();
    let parsed = Sexp::parse(&text).map_err(|e| TestCaseError::fail(format!("{e}: {text}")))?;
    let back =
        LispToCore::from_sexp(&parsed).map_err(|e| TestCaseError::fail(format!("{e}: {text}")))?;
    prop_assert_eq!(&back, m, "text was {}", text);
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &m.to_sexp()).unwrap();
    let framed = read_frame(&mut bytes.as_slice()).unwrap();
    prop_assert_eq!(LispToCore::from_sexp(&framed).unwrap(), m.clone());
    Ok(())
}

#[test]
fn every_variant_has_a_sample_that_round_trips() {
    let mut core = [false; CORE_VARIANTS];
    for m in core_samples() {
        core[core_variant(&m)] = true;
        core_round_trip(&m).unwrap();
    }
    let missing: Vec<usize> = (0..CORE_VARIANTS).filter(|i| !core[*i]).collect();
    assert!(
        missing.is_empty(),
        "CoreToLisp variants without a sample: {missing:?}"
    );
    let mut lisp = [false; LISP_VARIANTS];
    for m in lisp_samples() {
        lisp[lisp_variant(&m)] = true;
        lisp_round_trip(&m).unwrap();
    }
    let missing: Vec<usize> = (0..LISP_VARIANTS).filter(|i| !lisp[*i]).collect();
    assert!(
        missing.is_empty(),
        "LispToCore variants without a sample: {missing:?}"
    );
}

// ----- strategies ----------------------------------------------------------------------------

/// Text of every kind the wire carries: anything, and a mix weighted to what needs escaping
/// (quotes, backslashes, control characters, DEL, astral and separator characters).
fn text() -> impl Strategy<Value = String> {
    let awkward = prop_oneof![
        Just('"'),
        Just('\\'),
        Just('\n'),
        Just('\r'),
        Just('\t'),
        Just('\u{0}'),
        Just('\u{1b}'),
        Just('\u{7f}'),
        Just('\u{85}'),
        Just('\u{2028}'),
        Just('\u{feff}'),
        Just('λ'),
        Just('😀'),
        Just('\u{10ffff}'),
        Just('a'),
        Just(' '),
        Just('('),
        Just(')'),
        Just('#'),
        Just('0'),
        any::<char>(),
    ];
    prop_oneof![
        any::<String>(),
        proptest::collection::vec(awkward, 0..16).prop_map(|cs| cs.into_iter().collect()),
    ]
}

/// A wire symbol (`[a-z][a-z0-9-]*`).
fn symbol() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9-]{0,12}"
}

/// A non-negative wire integer: ids, positions, revisions. Integers are i64 on the wire,
/// so a u64 above `i64::MAX` cannot be sent (encoding one panics).
fn uint() -> impl Strategy<Value = u64> {
    prop_oneof![
        Just(0u64),
        Just(i64::MAX as u64),
        0u64..1000,
        0u64..=i64::MAX as u64
    ]
}

fn int() -> impl Strategy<Value = i64> {
    prop_oneof![
        Just(i64::MIN),
        Just(i64::MAX),
        Just(0i64),
        -5i64..5,
        any::<i64>()
    ]
}

fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        int().prop_map(Value::Int),
        text().prop_map(Value::Str),
        any::<bool>().prop_map(Value::Bool),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        proptest::collection::vec(inner, 0..4).prop_map(Value::List)
    })
}

fn values() -> impl Strategy<Value = Vec<Value>> {
    proptest::collection::vec(value(), 0..4)
}

fn wire_error() -> impl Strategy<Value = WireError> {
    (symbol(), text()).prop_map(|(kind, message)| WireError::new(kind, message))
}

fn text_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (uint(), text()).prop_map(|(pos, text)| Op::Insert { pos, text }),
        (uint(), uint()).prop_map(|(start, end)| Op::Delete { start, end }),
        uint().prop_map(|pos| Op::SetPoint { pos }),
        (uint(), uint(), symbol(), value()).prop_map(|(start, end, name, value)| Op::SetProp {
            start,
            end,
            name,
            value
        }),
    ]
}

fn core_message() -> impl Strategy<Value = CoreToLisp> {
    let invoke = (
        (uint(), text(), values(), uint(), uint(), uint()),
        (
            uint(),
            uint(),
            proptest::option::of(int()),
            uint(),
            proptest::option::of(uint()),
            proptest::collection::vec(uint(), 0..3),
        ),
    )
        .prop_map(
            |(
                (id, command, args, buffer, point, point_max),
                (rev, focus, prefix_arg, deadline_ms, request, advice),
            )| {
                let function = request.is_some_and(|r| r % 2 == 0);
                CoreToLisp::Invoke(Invoke {
                    id,
                    command,
                    args,
                    buffer,
                    point,
                    point_max,
                    rev,
                    focus,
                    prefix_arg,
                    deadline_ms,
                    request,
                    advice,
                    chain: Vec::new(),
                    function,
                })
            },
        );
    prop_oneof![
        invoke,
        (
            uint(),
            prop_oneof![value().prop_map(Ok), wire_error().prop_map(Err)]
        )
            .prop_map(|(id, result)| CoreToLisp::Reply { id, result }),
        (uint(), any::<bool>(), text()).prop_map(|(process, err, data)| {
            CoreToLisp::ProcessOutput {
                process,
                stream: if err {
                    ProcessStream::Stderr
                } else {
                    ProcessStream::Stdout
                },
                data,
            }
        }),
        (uint(), proptest::option::of(int()))
            .prop_map(|(process, code)| CoreToLisp::ProcessExit { process, code }),
        (symbol(), value()).prop_map(|(name, value)| CoreToLisp::Setting { name, value }),
        (symbol(), proptest::collection::vec(uint(), 0..4), values()).prop_map(
            |(event, handlers, args)| CoreToLisp::Event {
                event,
                handlers,
                args,
                run: None,
            }
        ),
        uint().prop_map(|id| CoreToLisp::Cancel { id }),
    ]
}

fn lisp_message() -> impl Strategy<Value = LispToCore> {
    prop_oneof![
        (
            uint(),
            prop_oneof![value().prop_map(Ok), wire_error().prop_map(Err)]
        )
            .prop_map(|(id, result)| LispToCore::Done { id, result }),
        (
            uint(),
            proptest::option::of(uint()),
            text(),
            values(),
            proptest::option::of(symbol())
        )
            .prop_map(|(id, invoke, function, args, package)| LispToCore::Call {
                id,
                invoke,
                function,
                args,
                package,
            }),
        (
            uint(),
            proptest::option::of(uint()),
            uint(),
            proptest::option::of(uint()),
            proptest::collection::vec(text_op(), 0..5),
            proptest::option::of(symbol())
        )
            .prop_map(|(id, invoke, buffer, base, ops, package)| LispToCore::Ops {
                package,
                id,
                invoke,
                buffer,
                base,
                ops,
            }),
        (text(), any::<bool>()).prop_map(|(text, echo)| LispToCore::Message { text, echo }),
        (
            (
                uint(),
                proptest::option::of(uint()),
                proptest::option::of(uint())
            ),
            (text(), values(), proptest::option::of(int())),
            (proptest::option::of(symbol()), any::<bool>())
        )
            .prop_map(
                |((id, invoke, buffer), (command, args, prefix_arg), (package, original))| {
                    LispToCore::RunCommand {
                        id,
                        invoke,
                        buffer,
                        command,
                        args,
                        prefix_arg,
                        package,
                        original,
                    }
                }
            ),
        (uint(), uint(), text()).prop_map(|(id, process, data)| LispToCore::ProcessSend {
            id,
            process,
            data,
            invoke: None,
            package: None,
        }),
        (uint(), text(), proptest::option::of(text())).prop_map(|(id, path, data)| {
            LispToCore::File {
                id,
                op: "append".into(),
                path,
                data,
                invoke: None,
                package: None,
            }
        }),
        (uint(), text(), proptest::option::of(text())).prop_map(|(id, url, package)| {
            LispToCore::Net {
                id,
                url,
                invoke: None,
                package,
            }
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Whatever text, values and numbers a message of the core carries, it reads back as
    /// it was written, as text and as a frame.
    #[test]
    fn core_messages_round_trip_whatever_they_carry(m in core_message()) {
        core_round_trip(&m)?;
    }

    /// The same for the runtime's messages.
    #[test]
    fn lisp_messages_round_trip_whatever_they_carry(m in lisp_message()) {
        lisp_round_trip(&m)?;
    }
}

// ----- the cross-language corpus -------------------------------------------------------------

/// Messages with the text the writers must agree on, beyond the samples: every escape, the
/// characters that need none, and the integers at the ends of the range.
fn corpus_extras() -> (Vec<CoreToLisp>, Vec<LispToCore>) {
    let awkward = "q\"\\\n\t\r\u{0}\u{7}\u{8}\u{b}\u{c}\u{1b}\u{1f}\u{7f} λ → 😀 \u{80}\u{85}\u{2028}\u{feff}\u{10ffff}";
    let core = vec![
        CoreToLisp::Reply {
            id: i64::MAX as u64,
            result: Ok(Value::List(vec![
                Value::Int(i64::MIN),
                Value::Int(i64::MAX),
                Value::Str(awkward.into()),
                Value::Bool(false),
                Value::nil(),
                Value::List(vec![Value::nil()]),
            ])),
        },
        CoreToLisp::ProcessOutput {
            process: 0,
            stream: ProcessStream::Stderr,
            data: awkward.into(),
        },
        // Version 26: a function's call (decision 0184).
        CoreToLisp::Invoke(Invoke {
            id: 9,
            command: "toy-greet".into(),
            args: vec![Value::Str("Ada".into())],
            buffer: 1,
            point: 0,
            point_max: 3,
            rev: 2,
            focus: 1,
            prefix_arg: None,
            deadline_ms: 50,
            request: Some(49),
            advice: Vec::new(),
            chain: vec!["pkg/q.rkt".into()],
            function: true,
        }),
    ];
    let lisp = vec![
        LispToCore::Message {
            text: awkward.into(),
            echo: true,
        },
        LispToCore::Done {
            id: 1,
            result: Err(WireError::new("lisp-error", awkward)),
        },
        // Version 27: advice's label and source (decision 0185).
        LispToCore::Advise {
            id: 3,
            name: "forward-char".into(),
            kind: AdviceKind::Command,
            how: "around".into(),
            handler: 7,
            function: Some("twice".into()),
            package: Some("init.rkt".into()),
            depth: -50,
            invoke: None,
            label: Some("loud".into()),
            source: Some("init.rkt:4".into()),
        },
    ];
    (core, lisp)
}

/// The corpus as it should be: file name and text, one message each (with a newline).
fn corpus() -> Vec<(String, String)> {
    let (extra_core, extra_lisp) = corpus_extras();
    let tag = |s: &Sexp| match s {
        Sexp::List(items) => items[0].as_sym().unwrap_or("message").to_owned(),
        _ => "message".to_owned(),
    };
    let mut files = Vec::new();
    for (i, m) in core_samples().iter().chain(&extra_core).enumerate() {
        let sexp = m.to_sexp();
        files.push((
            format!("core-{i:03}-{}.sexp", tag(&sexp)),
            format!("{sexp}\n"),
        ));
    }
    for (i, m) in lisp_samples().iter().chain(&extra_lisp).enumerate() {
        let sexp = m.to_sexp();
        files.push((
            format!("lisp-{i:03}-{}.sexp", tag(&sexp)),
            format!("{sexp}\n"),
        ));
    }
    files
}

/// `protocol/tests/corpus/` holds the text of every sample message, as the Rust writer
/// writes it; lisp/runtime/tests/corpus-test.rkt reads each file with wire.rkt and must
/// write it back byte for byte (and decode the core's messages), so the two sides cannot
/// drift apart in what they write. Kept current by this test: `EDOM_BLESS=1` rewrites it.
// spec: platform/processes#R30
#[test]
fn the_cross_language_corpus_is_current_and_decodes() {
    let dir = edom_test_support::manifest_dir!().join("tests/corpus");
    let want = corpus();
    if std::env::var_os("EDOM_BLESS").is_some() {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in &want {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }
    let mut have: Vec<String> = std::fs::read_dir(&dir)
        .expect("protocol/tests/corpus (EDOM_BLESS=1 makes it)")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    have.sort();
    let mut names: Vec<String> = want.iter().map(|(n, _)| n.clone()).collect();
    names.sort();
    assert_eq!(
        have, names,
        "the corpus's files (EDOM_BLESS=1 rewrites them)"
    );
    for (name, text) in &want {
        let on_disk = std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(&on_disk, text, "{name} (EDOM_BLESS=1 rewrites it)");
        let datum = Sexp::parse(on_disk.trim_end()).unwrap();
        assert_eq!(format!("{datum}\n"), on_disk, "{name} is canonical");
        if name.starts_with("core-") {
            CoreToLisp::from_sexp(&datum).unwrap_or_else(|e| panic!("{name}: {e}"));
        } else {
            LispToCore::from_sexp(&datum).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}
