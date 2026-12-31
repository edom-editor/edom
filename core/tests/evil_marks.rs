//! Vim marks and the jump list (EV-0020): `m`, `'`, `` ` ``, the special marks, marks as
//! motions, marks that follow edits, global marks across files and sessions, `C-o`/`C-i`.

use std::sync::Arc;

use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, MemFs, Op, TxnSource};

fn evil(text: &str, point: usize) -> Editor {
    let mut ed = Editor::new();
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed.set_evil(true);
    ed
}

fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = inner
                    .parse()
                    .ok()
                    .or_else(|| format!("<{inner}>").parse().ok());
                if let Some(chord) = chord {
                    out.push(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(match c {
            '\n' => "RET".parse().unwrap(),
            c => KeyChord::char(c),
        });
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn feed(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let mut last = KeyOutcome::Pending;
    for chord in chords(keys) {
        last = ed.handle_key(chord);
    }
    last
}

fn insert(ed: &mut Editor, pos: usize, text: &str) {
    let buffer = ed.current_buffer();
    let op = Op::Insert {
        pos: pos as u64,
        text: text.to_owned(),
    };
    ed.apply_ops(buffer, &[op], TxnSource::Native, None)
        .unwrap();
}

fn files() -> Arc<MemFs> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_file("/home/me/a.txt", "alpha one\nalpha two\nalpha three\n");
    fs.add_file("/home/me/b.txt", "beta\n");
    fs
}

// spec: input/evil#R46
#[test]
fn a_mark_is_gone_to_exactly_or_by_its_line() {
    let mut ed = evil("  one\n  two\n  three", 9);
    feed(&mut ed, "ma");
    feed(&mut ed, "gg");
    assert_eq!(ed.point(), 2);
    feed(&mut ed, "`a");
    assert_eq!(ed.point(), 9);
    feed(&mut ed, "gg'a");
    // The first non-blank of the mark's line.
    assert_eq!(ed.point(), 8);
    let seq: KeySeq = "m".parse().unwrap();
    assert_eq!(ed.describe_key(&seq).unwrap().command, "evil-set-marker");
    let seq: KeySeq = "'".parse().unwrap();
    assert_eq!(
        ed.describe_key(&seq).unwrap().command,
        "evil-goto-mark-line"
    );
    // A mark that is not set.
    feed(&mut ed, "`z");
    assert!(ed.message().unwrap().ends_with("Mark not set"));
}

// spec: input/evil#R16
#[test]
fn a_jump_to_a_definition_is_on_the_jump_list() {
    let fs = files();
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    let a = ed.open_file("/home/me/a.txt").unwrap();
    feed(&mut ed, "G");
    feed(&mut ed, "gg");
    feed(&mut ed, "jw");
    // A package's jump to a definition, as Agda's and the language server's are made.
    ed.remember_jump();
    let b = ed.open_file("/home/me/b.txt").unwrap();
    ed.set_point(b, 2).unwrap();
    feed(&mut ed, "<C-o>");
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.point(), 16);
    feed(&mut ed, "<C-i>");
    assert_eq!(ed.current_buffer(), b);
    assert_eq!(ed.point(), 2);
}

// spec: input/evil#R45, input/evil#R47
#[test]
fn marks_follow_edits() {
    let mut ed = evil("abc def", 4);
    feed(&mut ed, "mb");
    insert(&mut ed, 0, "xx\n");
    assert_eq!(ed.evil_mark(1, 'b'), Some((1, 7)));
    // Text inserted after it leaves it.
    insert(&mut ed, 9, "zz");
    assert_eq!(ed.evil_mark(1, 'b'), Some((1, 7)));
    // Deleting around it leaves it at the start of the deletion.
    let op = Op::Delete { start: 5, end: 9 };
    ed.apply_ops(1, &[op], TxnSource::Native, None).unwrap();
    assert_eq!(ed.evil_mark(1, 'b'), Some((1, 5)));
}

// spec: input/evil#R46
#[test]
fn marks_are_motions_for_operators() {
    let mut ed = evil("one\ntwo\nthree\nfour", 0);
    feed(&mut ed, "jjmagg");
    feed(&mut ed, "d'a");
    assert_eq!(ed.text(), "four");
    let mut ed = evil("hello world", 0);
    feed(&mut ed, "wmb0y`b");
    assert_eq!(ed.kill_ring().last().map(String::as_str), Some("hello "));
    let mut ed = evil("hello world", 8);
    feed(&mut ed, "mc0d`c");
    assert_eq!(ed.text(), "rld");
}

// spec: input/evil#R16
#[test]
fn quote_quote_goes_back_to_before_the_latest_jump() {
    let mut ed = evil("a\nb\nc\nd", 2);
    feed(&mut ed, "G");
    assert_eq!(ed.point(), 6);
    feed(&mut ed, "''");
    assert_eq!(ed.point(), 2);
    feed(&mut ed, "``");
    assert_eq!(ed.point(), 6);
    // A mark jump is a jump too.
    feed(&mut ed, "ggmxG`x");
    assert_eq!(ed.point(), 0);
    feed(&mut ed, "``");
    assert_eq!(ed.point(), 6);
}

// spec: input/evil#R16
#[test]
fn c_o_and_c_i_walk_the_jump_list() {
    let mut ed = evil("one\ntwo\nthree\nfour\nfive", 0);
    feed(&mut ed, "j");
    feed(&mut ed, "G");
    feed(&mut ed, "gg");
    assert_eq!(ed.point(), 0);
    feed(&mut ed, "<C-o>");
    let buf = ed.buffer(1).unwrap();
    assert_eq!(buf.line_of(ed.point()), 4);
    feed(&mut ed, "<C-o>");
    assert_eq!(ed.buffer(1).unwrap().line_of(ed.point()), 1);
    feed(&mut ed, "<C-i>");
    assert_eq!(ed.buffer(1).unwrap().line_of(ed.point()), 4);
    feed(&mut ed, "<C-i>");
    assert_eq!(ed.point(), 0);
    // Nothing further: it stays.
    feed(&mut ed, "<C-i>");
    assert_eq!(ed.point(), 0);
    let seq: KeySeq = "C-o".parse().unwrap();
    assert_eq!(ed.describe_key(&seq).unwrap().command, "evil-jump-backward");
}

// spec: input/evil#R16
#[test]
fn searches_and_matching_brackets_are_jumps() {
    let mut ed = evil("x (a)\nfind me", 0);
    feed(&mut ed, "/find\n");
    assert_eq!(ed.point(), 6);
    feed(&mut ed, "<C-o>");
    assert_eq!(ed.point(), 0);
    feed(&mut ed, "%");
    assert_eq!(ed.point(), 4);
    feed(&mut ed, "''");
    assert_eq!(ed.point(), 0);
}

// spec: input/evil#R45, input/evil#R47
#[test]
fn the_special_marks_are_kept() {
    let mut ed = evil("one\ntwo\nthree", 0);
    feed(&mut ed, "jAxy<ESC>");
    // `^`: where insert state was left; `.`: the last change.
    assert_eq!(ed.evil_mark(1, '^'), Some((1, 9)));
    assert_eq!(ed.evil_mark(1, '.'), Some((1, 8)));
    feed(&mut ed, "gg`.");
    assert_eq!(ed.point(), 8);
    // `[` and `]`: the bounds of the last yank.
    feed(&mut ed, "ggyj");
    assert_eq!(ed.evil_mark(1, '['), Some((1, 0)));
    assert_eq!(ed.evil_mark(1, ']'), Some((1, 9)));
    // `<` and `>`: the last selection.
    feed(&mut ed, "gglvl<ESC>");
    assert_eq!(ed.evil_mark(1, '<'), Some((1, 1)));
    assert_eq!(ed.evil_mark(1, '>'), Some((1, 2)));
    feed(&mut ed, "G`<");
    assert_eq!(ed.point(), 1);
}

// spec: input/evil#R48
#[test]
fn global_marks_go_to_their_file_and_survive_the_buffer() {
    let fs = files();
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    let a = ed.open_file("/home/me/a.txt").unwrap();
    feed(&mut ed, "jwmA");
    let b = ed.open_file("/home/me/b.txt").unwrap();
    assert_eq!(ed.current_buffer(), b);
    feed(&mut ed, "`A");
    assert_eq!(ed.current_buffer(), a);
    assert_eq!(ed.point(), 16);
    // Lowercase marks belong to their buffer.
    feed(&mut ed, "ma");
    ed.switch_to_buffer(b).unwrap();
    feed(&mut ed, "`a");
    assert_eq!(ed.current_buffer(), b);
    assert!(ed.message().unwrap().ends_with("Mark not set"));
    // The buffer goes: the mark keeps the file's line and column and opens it again.
    ed.remove_buffer(a).unwrap();
    assert_eq!(ed.find_file_buffer("/home/me/a.txt"), None);
    feed(&mut ed, "'A");
    let again = ed
        .find_file_buffer("/home/me/a.txt")
        .expect("visited again");
    assert_eq!(ed.current_buffer(), again);
    assert_eq!(ed.point(), 10);
    // `:marks` lists it with its line.
    ed.evil_ex_execute("marks A").unwrap();
    let listing = ed.message().unwrap().to_owned();
    assert!(listing.contains(" A      2"), "{listing}");
}

// spec: input/evil#R48
#[test]
fn marks_are_kept_in_the_session() {
    let fs = files();
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    ed.open_file("/home/me/a.txt").unwrap();
    feed(&mut ed, "jjwmBggma");
    let text = ed.session().to_text();
    assert!(text.contains("(marks"), "{text}");
    let session = edom_core::SavedSession::from_text(&text).unwrap();
    assert_eq!(session.marks.len(), 1);
    assert_eq!(session.marks[0].name, 'B');
    assert_eq!((session.marks[0].line, session.marks[0].col), (2, 6));

    // A new editor, as after a restart.
    let mut back = Editor::new();
    back.set_file_system(fs);
    back.set_evil(true);
    back.restore_session(&session);
    let a = back.find_file_buffer("/home/me/a.txt").unwrap();
    assert_eq!(back.evil_mark(a, 'a'), Some((a, 0)));
    let scratch = back.create_buffer("other");
    back.switch_to_buffer(scratch).unwrap();
    feed(&mut back, "`B");
    assert_eq!(back.current_buffer(), a);
    assert_eq!(back.point(), 26);
    // The restored mark follows edits in its buffer.
    insert(&mut back, 0, "new\n");
    assert_eq!(back.evil_mark(a, 'B'), Some((a, 30)));
}

// spec: input/evil#R64
#[test]
fn marks_are_deleted_by_name_range_or_all() {
    let mut ed = evil("abcdef", 0);
    feed(&mut ed, "malmblmclmdlmA");
    ed.evil_ex_execute("delm a").unwrap();
    assert_eq!(ed.evil_mark(1, 'a'), None);
    assert!(ed.evil_mark(1, 'b').is_some());
    ed.evil_ex_execute("delm b-c").unwrap();
    assert_eq!(ed.evil_mark(1, 'b'), None);
    assert_eq!(ed.evil_mark(1, 'c'), None);
    ed.evil_ex_execute("delm!").unwrap();
    assert_eq!(ed.evil_mark(1, 'd'), None);
    // A global mark is deleted only by name.
    assert!(ed.evil_mark(1, 'A').is_some());
    ed.evil_ex_execute("delm A").unwrap();
    assert_eq!(ed.evil_mark(1, 'A'), None);
    assert!(ed.evil_ex_execute("delm").is_err());
}
