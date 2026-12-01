//! Property tests: random operation sequences against a simple model of a buffer.

use edom_core::{error_kind, Buffer, Editor, KeyChord, KeySeq, Op, TxnSource, Value};
use proptest::prelude::*;

const NAMES: [&str; 2] = ["face", "link"];

/// One operation with positions still unresolved: they are reduced modulo the text length when
/// the operation is applied, unless `wild` asks for an out-of-range position.
#[derive(Debug, Clone)]
enum GenOp {
    Insert {
        pos: usize,
        text: String,
    },
    Delete {
        a: usize,
        b: usize,
    },
    SetPoint {
        pos: usize,
    },
    SetProp {
        a: usize,
        b: usize,
        name: usize,
        value: Option<u8>,
    },
}

#[derive(Debug, Clone)]
struct GenBatch {
    ops: Vec<GenOp>,
    /// Make the last operation invalid.
    wild: bool,
    invoke: Option<u64>,
}

fn gen_op() -> impl Strategy<Value = GenOp> {
    let text = prop_oneof!["[a-c]{0,3}", "[a-c\\n]{1,4}", "[λ😀é]{1,2}",];
    prop_oneof![
        4 => (any::<usize>(), text).prop_map(|(pos, text)| GenOp::Insert { pos, text }),
        2 => (any::<usize>(), any::<usize>()).prop_map(|(a, b)| GenOp::Delete { a, b }),
        1 => any::<usize>().prop_map(|pos| GenOp::SetPoint { pos }),
        3 => (any::<usize>(), any::<usize>(), 0..NAMES.len(), prop::option::of(0u8..3))
            .prop_map(|(a, b, name, value)| GenOp::SetProp { a, b, name, value }),
    ]
}

fn gen_batch(wild: impl Strategy<Value = bool>) -> impl Strategy<Value = GenBatch> {
    (
        prop::collection::vec(gen_op(), 1..4),
        wild,
        prop::option::of(1u64..3),
    )
        .prop_map(|(ops, wild, invoke)| GenBatch { ops, wild, invoke })
}

/// The reference implementation: a vector of characters, each with its own property values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Model {
    text: Vec<char>,
    props: [Vec<Option<u8>>; 2],
    point: usize,
}

impl Model {
    /// Apply one protocol operation. Returns whether content changed, or `Err` when the
    /// operation is out of range.
    fn apply(&mut self, op: &Op) -> Result<bool, ()> {
        let len = self.text.len() as u64;
        match op {
            Op::Insert { pos, text } => {
                if *pos > len {
                    return Err(());
                }
                let pos = *pos as usize;
                let n = text.chars().count();
                for props in &mut self.props {
                    // New text joins a property run only strictly inside it.
                    let inherited = if pos > 0 && pos < props.len() && props[pos - 1] == props[pos]
                    {
                        props[pos]
                    } else {
                        None
                    };
                    props.splice(pos..pos, std::iter::repeat_n(inherited, n));
                }
                self.text.splice(pos..pos, text.chars());
                if pos <= self.point {
                    self.point += n;
                }
                Ok(n > 0)
            }
            Op::Delete { start, end } => {
                if start > end || *end > len {
                    return Err(());
                }
                let (start, end) = (*start as usize, *end as usize);
                self.text.drain(start..end);
                for props in &mut self.props {
                    props.drain(start..end);
                }
                if self.point >= end {
                    self.point -= end - start;
                } else if self.point > start {
                    self.point = start;
                }
                Ok(end > start)
            }
            Op::SetPoint { pos } => {
                if *pos > len {
                    return Err(());
                }
                self.point = *pos as usize;
                Ok(false)
            }
            Op::SetProp {
                start,
                end,
                name,
                value,
            } => {
                if start > end || *end > len {
                    return Err(());
                }
                let (start, end) = (*start as usize, *end as usize);
                let props = &mut self.props[NAMES.iter().position(|n| n == name).unwrap()];
                let value = match value {
                    Value::Int(n) => Some(*n as u8),
                    _ => None,
                };
                let carried = props[start..end].iter().any(Option::is_some);
                props[start..end].fill(value);
                Ok(end > start && (value.is_some() || carried))
            }
            other => unreachable!("the generator makes text operations only, not {other:?}"),
        }
    }

    /// Turn a generated operation into a protocol operation that is valid for this state
    /// (or, with `wild`, one that is out of range).
    fn resolve(&self, op: &GenOp, wild: bool) -> Op {
        let len = self.text.len();
        let at = |raw: usize| {
            if wild {
                (len + 1 + raw % 3) as u64
            } else {
                (raw % (len + 1)) as u64
            }
        };
        let range = |a: usize, b: usize| {
            let (a, b) = (at(a), at(b));
            (a.min(b), a.max(b))
        };
        match op {
            GenOp::Insert { pos, text } => Op::Insert {
                pos: at(*pos),
                text: text.clone(),
            },
            GenOp::Delete { a, b } => {
                let (start, end) = range(*a, *b);
                Op::Delete { start, end }
            }
            GenOp::SetPoint { pos } => Op::SetPoint { pos: at(*pos) },
            GenOp::SetProp { a, b, name, value } => {
                let (start, end) = range(*a, *b);
                Op::SetProp {
                    start,
                    end,
                    name: NAMES[*name].to_owned(),
                    value: value.map_or_else(Value::nil, |v| Value::Int(i64::from(v))),
                }
            }
        }
    }

    /// Apply a batch to the model. Returns the protocol operations and, if the batch is valid,
    /// whether it changed content. An invalid batch leaves the model untouched.
    fn batch(&mut self, batch: &GenBatch) -> (Vec<Op>, Result<bool, ()>) {
        let mut next = self.clone();
        let mut ops = Vec::new();
        let mut result = Ok(false);
        for (i, gen) in batch.ops.iter().enumerate() {
            let wild = batch.wild && i + 1 == batch.ops.len();
            let op = next.resolve(gen, wild);
            let applied = next.apply(&op);
            ops.push(op);
            match (applied, &mut result) {
                (Ok(changed), Ok(any)) => *any |= changed,
                _ => result = Err(()),
            }
        }
        if result.is_ok() {
            *self = next;
        }
        (ops, result)
    }
}

/// The editor's buffer in the model's shape.
fn observe(buffer: &Buffer) -> Model {
    let len = buffer.len_chars();
    let mut props = [vec![None; len], vec![None; len]];
    for (name, span) in buffer.props() {
        let i = NAMES.iter().position(|n| *n == name).unwrap();
        let value = match span.value {
            Value::Int(n) => Some(n as u8),
            _ => panic!("unexpected property value"),
        };
        props[i][span.start..span.end].fill(value);
    }
    Model {
        text: buffer.text().chars().collect(),
        props,
        point: buffer.point(),
    }
}

fn check(ed: &Editor) -> Model {
    let buffer = ed.buffer(1).unwrap();
    buffer.check_invariants().unwrap();
    // The property accessors agree with the span lists.
    for (name, span) in buffer.props() {
        assert_eq!(buffer.prop_at(span.start, name), Some(&span.value));
        assert_eq!(buffer.prop_at(span.end - 1, name), Some(&span.value));
    }
    observe(buffer)
}

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 300,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    /// Batches behave like the model, invalid batches change nothing, and the revision counts
    /// exactly the applied batches.
    // spec: core/text#R2, core/text#R3, core/text#R6, core/text#R17, core/text#R45
    #[test]
    fn batches_match_the_model_and_are_atomic(
        batches in prop::collection::vec(gen_batch(prop::bool::weighted(0.2)), 1..40)
    ) {
        let mut ed = Editor::new();
        let mut model = Model::default();
        let mut rev = 0;
        let mut logged = 0;
        for batch in &batches {
            let (ops, expected) = model.batch(batch);
            let result = ed.apply_ops(1, &ops, TxnSource::Lisp, batch.invoke);
            match expected {
                Ok(changed) => {
                    rev += 1;
                    logged += usize::from(changed);
                    prop_assert_eq!(result, Ok(rev));
                }
                Err(()) => {
                    prop_assert_eq!(result.unwrap_err().kind, error_kind::OUT_OF_RANGE);
                }
            }
            prop_assert_eq!(&check(&ed), &model);
            prop_assert_eq!(ed.buffer(1).unwrap().rev(), rev);
            prop_assert_eq!(ed.log().len(), logged);
        }
    }

    /// Undoing every step walks back through exactly the states the steps produced, down to
    /// the original text, properties and point. Redoing walks forward to the final state.
    // spec: core/text#R18
    #[test]
    fn undo_everything_then_redo_everything(
        batches in prop::collection::vec(gen_batch(Just(false)), 1..40)
    ) {
        let mut ed = Editor::new();
        let mut model = Model::default();
        // states[k] is the content after k undo steps. before[k] and after[k] are point just
        // before the first and just after the last transaction of step k (1-based).
        let mut states = vec![model.clone()];
        let mut before = vec![0];
        let mut after = vec![0];
        let mut last_group = None;
        for batch in &batches {
            let point_before = model.point;
            let (ops, expected) = model.batch(batch);
            ed.apply_ops(1, &ops, TxnSource::Lisp, batch.invoke).unwrap();
            if expected != Ok(true) {
                continue;
            }
            if batch.invoke.is_some() && batch.invoke == last_group {
                *states.last_mut().unwrap() = model.clone();
                *after.last_mut().unwrap() = model.point;
            } else {
                states.push(model.clone());
                before.push(point_before);
                after.push(model.point);
            }
            last_group = batch.invoke;
        }
        prop_assert_eq!(ed.undo_tree().len(), states.len());
        let steps = states.len() - 1;

        for k in (1..=steps).rev() {
            prop_assert!(ed.undo());
            let mut expected = states[k - 1].clone();
            expected.point = before[k];
            prop_assert_eq!(&check(&ed), &expected);
        }
        prop_assert!(!ed.undo());
        prop_assert_eq!(ed.text(), "");
        prop_assert_eq!(ed.buffer(1).unwrap().props().count(), 0);

        for k in 1..=steps {
            prop_assert!(ed.redo());
            let mut expected = states[k].clone();
            expected.point = after[k];
            prop_assert_eq!(&check(&ed), &expected);
        }
        prop_assert!(!ed.redo());
    }
}

#[derive(Debug, Clone)]
enum Walk {
    Edit(GenBatch),
    Undo,
    Redo,
    Goto(usize),
    Select(usize),
}

fn gen_walk() -> impl Strategy<Value = Walk> {
    prop_oneof![
        5 => gen_batch(Just(false)).prop_map(Walk::Edit),
        3 => Just(Walk::Undo),
        2 => Just(Walk::Redo),
        2 => any::<usize>().prop_map(Walk::Goto),
        1 => any::<usize>().prop_map(Walk::Select),
    ]
}

proptest! {
    #![proptest_config(config())]

    /// However history is walked, every step of the undo tree always means the same content,
    /// and no branch is ever lost.
    #[test]
    fn undo_tree_steps_are_stable(walk in prop::collection::vec(gen_walk(), 1..60)) {
        let mut ed = Editor::new();
        // Content seen at each step of the tree (point is not part of a step).
        let mut seen: Vec<Option<Model>> = vec![None];
        for action in &walk {
            let steps_before = ed.undo_tree().len();
            match action {
                Walk::Edit(batch) => {
                    let mut model = observe(ed.buffer(1).unwrap());
                    let mut batch = batch.clone();
                    batch.invoke = None;
                    let (ops, _) = model.batch(&batch);
                    ed.apply_ops(1, &ops, TxnSource::Lisp, None).unwrap();
                }
                Walk::Undo => {
                    let parent = ed.undo_tree().parent(ed.undo_tree().current());
                    prop_assert_eq!(ed.undo(), parent.is_some());
                    if let Some(parent) = parent {
                        prop_assert_eq!(ed.undo_tree().current(), parent);
                    }
                }
                Walk::Redo => {
                    let target = ed.undo_tree().redo_target(ed.undo_tree().current());
                    prop_assert_eq!(ed.redo(), target.is_some());
                    if let Some(target) = target {
                        prop_assert_eq!(ed.undo_tree().current(), target);
                    }
                }
                Walk::Goto(raw) => {
                    let step = raw % ed.undo_tree().len();
                    prop_assert!(ed.undo_goto(step));
                    prop_assert_eq!(ed.undo_tree().current(), step);
                }
                Walk::Select(raw) => {
                    let branches = ed.redo_branches().to_vec();
                    if !branches.is_empty() {
                        let step = branches[raw % branches.len()];
                        prop_assert!(ed.select_redo_branch(step));
                        prop_assert_eq!(
                            ed.undo_tree().redo_target(ed.undo_tree().current()),
                            Some(step)
                        );
                    }
                }
            }
            if !matches!(action, Walk::Edit(_)) {
                prop_assert_eq!(ed.undo_tree().len(), steps_before);
            }
            seen.resize(ed.undo_tree().len(), None);
            let mut now = check(&ed);
            now.point = 0;
            let current = ed.undo_tree().current();
            if let Some(known) = &seen[current] {
                prop_assert_eq!(known, &now);
            } else {
                seen[current] = Some(now);
            }
        }
        prop_assert!(!ed.undo_goto(ed.undo_tree().len()));
    }

    /// Native commands driven by keys: undoing everything empties the buffer again and
    /// redoing everything restores the final text and point.
    #[test]
    fn keys_undo_to_empty_and_redo_to_final(
        keys in prop::collection::vec(
            prop::sample::select(vec![
                "a", "b", "λ", "SPC", "RET", "RET", "DEL", "C-d", "C-b", "C-f", "C-a", "C-e",
                "C-n", "C-p", "C-k", "C-y", "M-<", "M->", "C-u", "3", "x",
            ]),
            1..80,
        ),
        amalgamate in any::<bool>(),
    ) {
        let mut ed = Editor::new();
        ed.set_amalgamate_inserts(amalgamate);
        for key in &keys {
            let seq: KeySeq = key.parse().unwrap();
            for chord in seq.chords() {
                ed.handle_key(*chord);
            }
            ed.buffer(1).unwrap().check_invariants().unwrap();
        }
        // Finish any pending prefix argument without editing.
        ed.handle_key(KeyChord::ctrl('g'));
        let final_text = ed.text();
        let last_edit_point = ed.log().last().map(|t| t.point_after);

        let mut undone = 0;
        while ed.undo() {
            undone += 1;
        }
        prop_assert_eq!(ed.text(), "");
        prop_assert_eq!(ed.point(), 0);
        for _ in 0..undone {
            prop_assert!(ed.redo());
        }
        prop_assert!(!ed.redo());
        prop_assert_eq!(ed.text(), final_text);
        if let Some(point) = last_edit_point {
            prop_assert_eq!(ed.point(), point);
        }
    }
}

// ----- files and removal -----------------------------------------------------------------------

/// A step of a session with three files: edits, undo and redo, saves and reverts, killing a
/// buffer, and the file changing on disk.
#[derive(Debug, Clone)]
enum FileStep {
    Type { file: usize, text: String },
    DeleteFirst { file: usize },
    Undo,
    Redo,
    Save { file: usize },
    Revert { file: usize },
    Kill { file: usize },
    Rewrite { file: usize, text: String },
}

fn gen_file_step() -> impl Strategy<Value = FileStep> {
    let file = 0..3usize;
    prop_oneof![
        5 => (file.clone(), "[a-c\\n]{1,3}").prop_map(|(file, text)| FileStep::Type { file, text }),
        2 => file.clone().prop_map(|file| FileStep::DeleteFirst { file }),
        4 => Just(FileStep::Undo),
        3 => Just(FileStep::Redo),
        2 => file.clone().prop_map(|file| FileStep::Save { file }),
        1 => file.clone().prop_map(|file| FileStep::Revert { file }),
        1 => file.clone().prop_map(|file| FileStep::Kill { file }),
        1 => (file, "[a-c\\n]{0,4}").prop_map(|(file, text)| FileStep::Rewrite { file, text }),
    ]
}

proptest! {
    #![proptest_config(config())]

    /// A buffer that is not modified holds exactly what its file held when the buffer was
    /// last loaded, saved or reverted, whatever undo, redo and removals of other buffers
    /// happened in between. Undo and redo never fail on a removed buffer.
    // spec: core/files#R15, core/text#R8
    #[test]
    fn an_unmodified_buffer_equals_its_file(
        steps in prop::collection::vec(gen_file_step(), 1..80)
    ) {
        use edom_core::MemFs;
        use std::sync::Arc;

        let paths = ["/d/a", "/d/b", "/d/c"];
        let fs = Arc::new(MemFs::new());
        for path in paths {
            fs.add_file(path, "seed\n");
        }
        let mut ed = Editor::new();
        ed.set_file_system(fs.clone());
        // What each file held when its buffer was last in step with it.
        let mut synced: Vec<String> = vec!["seed\n".to_owned(); 3];

        for step in &steps {
            match step {
                FileStep::Type { file, text } => {
                    let id = ed.visit_file(paths[*file]).unwrap();
                    let insert = Op::Insert { pos: 0, text: text.clone() };
                    ed.apply_ops(id, &[insert], TxnSource::User, None).unwrap();
                }
                FileStep::DeleteFirst { file } => {
                    let id = ed.visit_file(paths[*file]).unwrap();
                    if ed.buffer(id).unwrap().len_chars() > 0 {
                        let delete = Op::Delete { start: 0, end: 1 };
                        ed.apply_ops(id, &[delete], TxnSource::User, None).unwrap();
                    }
                }
                FileStep::Undo => {
                    ed.undo();
                }
                FileStep::Redo => {
                    ed.redo();
                }
                FileStep::Save { file } => {
                    if let Some(id) = ed.find_file_buffer(paths[*file]) {
                        let was_modified = ed.buffer_modified(id);
                        ed.save_buffer(id).unwrap();
                        // The file was rewritten behind the buffer's back: the save asks
                        // first (FILES-0016), and the answer is yes.
                        if ed.minibuffer().is_some() {
                            let seq: KeySeq = "y e s RET".parse().unwrap();
                            for chord in seq.chords() {
                                ed.handle_key(*chord);
                            }
                        }
                        if was_modified {
                            let text = ed.buffer(id).unwrap().text();
                            prop_assert_eq!(fs.file(paths[*file]).unwrap(), text.as_bytes());
                            synced[*file] = text;
                        }
                    }
                }
                FileStep::Revert { file } => {
                    if let Some(id) = ed.find_file_buffer(paths[*file]) {
                        ed.revert_buffer(id).unwrap();
                        synced[*file] = ed.buffer(id).unwrap().text();
                        prop_assert_eq!(fs.file(paths[*file]).unwrap(), synced[*file].as_bytes());
                        prop_assert!(!ed.buffer_modified(id));
                    }
                }
                FileStep::Kill { file } => {
                    if let Some(id) = ed.find_file_buffer(paths[*file]) {
                        ed.remove_buffer(id).unwrap();
                        prop_assert!(ed.buffer(id).is_none());
                    }
                }
                FileStep::Rewrite { file, text } => {
                    // The file changes behind the editor's back. An open buffer keeps what
                    // it was in step with; a buffer visited later loads the new content.
                    fs.add_file(paths[*file], text);
                }
            }
            for (file, path) in paths.iter().enumerate() {
                match ed.find_file_buffer(path) {
                    Some(id) => {
                        let buffer = ed.buffer(id).unwrap();
                        buffer.check_invariants().map_err(TestCaseError::fail)?;
                        if !buffer.is_modified() {
                            prop_assert_eq!(buffer.text(), synced[file].clone(), "{}", path);
                        }
                    }
                    None => {
                        synced[file] = String::from_utf8(fs.file(path).unwrap()).unwrap();
                    }
                }
            }
            prop_assert!(ed.buffer(ed.current_buffer()).is_some());
        }
    }
}

#[test]
// spec: core/text#R5, core/text#R57
fn removing_a_property_nothing_carries_is_not_refused_in_a_read_only_buffer() {
    let mut ed = Editor::new();
    let id = ed.current_buffer();
    let set = |name: &str, value: Value| Op::SetProp {
        start: 0,
        end: 2,
        name: name.to_owned(),
        value,
    };
    ed.apply_ops(
        id,
        &[Op::Insert {
            pos: 0,
            text: "abc".to_owned(),
        }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.apply_ops(
        id,
        &[set("face", Value::Str("bold".into()))],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.set_buffer_read_only(id, true).unwrap();
    // Nothing carries `mood`: removing it changes nothing and is not refused.
    ed.apply_ops(id, &[set("mood", Value::nil())], TxnSource::Native, None)
        .unwrap();
    // Removing `face`, which the text carries, is an edit, and refused.
    let refused = ed
        .apply_ops(id, &[set("face", Value::nil())], TxnSource::Native, None)
        .unwrap_err();
    assert_eq!(refused.kind, edom_core::READ_ONLY);
}

#[test]
// spec: core/text#R28, core/text#R58
fn a_read_only_property_of_false_guards_nothing() {
    let mut ed = Editor::new();
    let id = ed.current_buffer();
    ed.apply_ops(
        id,
        &[
            Op::Insert {
                pos: 0,
                text: "abcd".to_owned(),
            },
            Op::SetProp {
                start: 0,
                end: 4,
                name: "read-only".to_owned(),
                value: Value::Bool(false),
            },
        ],
        TxnSource::Native,
        None,
    )
    .unwrap();
    ed.apply_ops(
        id,
        &[Op::Delete { start: 1, end: 3 }],
        TxnSource::Native,
        None,
    )
    .unwrap();
    assert_eq!(ed.buffer(id).unwrap().text(), "ad");
}
