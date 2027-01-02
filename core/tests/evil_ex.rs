//! The ex command line (EV-0019): the prompt, ranges, and each command's effect, against
//! the in-memory file system.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    Editor, EvilState, FakePiped, KeyChord, KeyOutcome, KeySeq, MemFs, MemProcesses, Op, TxnSource,
};

fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = if inner == "lt" {
                    Some(KeyChord::char('<'))
                } else {
                    inner
                        .parse()
                        .ok()
                        .or_else(|| format!("<{inner}>").parse().ok())
                };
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

/// Type `:` and the line, then `RET`.
fn ex(ed: &mut Editor, line: &str) -> KeyOutcome {
    feed(ed, ":");
    assert!(ed.minibuffer().is_some(), "`:` opens the command line");
    for c in line.chars() {
        ed.handle_key(KeyChord::char(c));
    }
    feed(ed, "<RET>")
}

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

/// An editor over files in `/home/me/proj`, visiting `notes.txt`.
fn with_files() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\ngamma\n");
    fs.add_file("/home/me/proj/other.txt", "other\n");
    fs.add_file("/home/me/proj/insert.txt", "one\ntwo\n");
    fs.add_dir("/home/me/proj/sub");
    let mut ed = Editor::new();
    ed.set_file_system(fs.clone());
    ed.set_evil(true);
    ed.open_file("/home/me/proj/notes.txt").unwrap();
    (ed, fs)
}

fn file(fs: &MemFs, path: &str) -> String {
    String::from_utf8(fs.file(path).expect("the file exists")).unwrap()
}

fn message(ed: &Editor) -> String {
    ed.message().unwrap_or("").to_owned()
}

// ----- the prompt -------------------------------------------------------------------------------

// spec: input/evil#R60
#[test]
fn colon_is_evil_ex_and_reads_a_line_with_history_and_completion() {
    let mut ed = evil("one\ntwo\nthree", 0);
    let seq: KeySeq = ":".parse().unwrap();
    assert_eq!(ed.describe_key(&seq).unwrap().command, "evil-ex");
    ex(&mut ed, "2");
    assert_eq!(ed.point(), 4);
    ex(&mut ed, "3");
    // <up> brings back the last lines, newest first.
    feed(&mut ed, ":<up>");
    let input = |ed: &Editor| ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    assert_eq!(input(&ed), "3");
    feed(&mut ed, "<up>");
    assert_eq!(input(&ed), "2");
    feed(&mut ed, "<down><down>");
    assert_eq!(input(&ed), "");
    // TAB completes a command name.
    for c in "sor".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    feed(&mut ed, "<TAB>");
    assert_eq!(input(&ed), "sort");
    // ESC leaves; so does DEL on an empty line.
    feed(&mut ed, "<ESC>");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    feed(&mut ed, ":x<DEL>");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<DEL>");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.prompt_history("ex"), ["2", "3"]);
}

// spec: input/evil#R60, input/minibuffer#R20
#[test]
fn rret_runs_what_is_typed_not_the_first_completion() {
    let mut ed = evil("b\na", 0);
    // `so` is no command; the first completion, `sort`, is not run.
    ex(&mut ed, "so");
    assert_eq!(ed.text(), "b\na");
    assert!(
        message(&ed).contains("Not an editor command: so"),
        "{}",
        message(&ed)
    );
    ex(&mut ed, "frob");
    assert!(message(&ed).contains("Not an editor command: frob"));
}

// spec: input/evil#R60
#[test]
fn from_visual_state_the_line_starts_with_the_selection() {
    let mut ed = evil("a\nb\nc\nd", 2);
    feed(&mut ed, "Vj:");
    let input = ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    assert_eq!(input, "'<,'>");
    for c in "d".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    feed(&mut ed, "<RET>");
    assert_eq!(ed.text(), "a\nd");
    // A count gives a range of that many lines.
    let mut ed = evil("a\nb\nc\nd", 0);
    feed(&mut ed, "3:");
    let input = ed.buffer(ed.minibuffer().unwrap().buffer()).unwrap().text();
    assert_eq!(input, ".,.+2");
}

// ----- ranges -----------------------------------------------------------------------------------

// spec: input/evil#R61
#[test]
fn ranges_take_numbers_dots_dollars_marks_patterns_and_offsets() {
    let text = "l1\nl2\nl3\nl4\nl5\nl6";
    let run = |point: usize, line: &str| {
        let mut ed = evil(text, point);
        ed.evil_ex_execute(line).unwrap();
        ed.text()
    };
    assert_eq!(run(0, "2,3d"), "l1\nl4\nl5\nl6");
    assert_eq!(run(3, ".,+1d"), "l1\nl4\nl5\nl6");
    assert_eq!(run(0, "$d"), "l1\nl2\nl3\nl4\nl5");
    assert_eq!(run(0, "%d"), "");
    assert_eq!(run(0, "/l4/,$d"), "l1\nl2\nl3");
    assert_eq!(run(15, "?l2?d"), "l1\nl3\nl4\nl5\nl6");
    assert_eq!(run(0, "2;+2d"), "l1\nl5\nl6");
    assert_eq!(run(0, "$-1,$d"), "l1\nl2\nl3\nl4");
    assert_eq!(run(0, "3,2d"), "l1\nl4\nl5\nl6");
    // Marks.
    let mut ed = evil(text, 6);
    feed(&mut ed, "majjmb");
    ed.evil_ex_execute("'a,'bd").unwrap();
    assert_eq!(ed.text(), "l1\nl2\nl6");
    // Out of range.
    let mut ed = evil(text, 0);
    let error = ed.evil_ex_execute("9d").unwrap_err();
    assert_eq!(error.message, "Invalid range");
    let error = ed.evil_ex_execute("'zd").unwrap_err();
    assert_eq!(error.message, "Mark not set");
}

// spec: input/evil#R63
#[test]
fn a_range_alone_goes_to_its_line_as_a_jump() {
    let mut ed = evil("one\n  two\nthree", 0);
    ex(&mut ed, "2");
    assert_eq!(ed.point(), 6);
    ex(&mut ed, "$");
    assert_eq!(ed.point(), 10);
    ex(&mut ed, "0");
    assert_eq!(ed.point(), 0);
    feed(&mut ed, "<C-o>");
    assert_eq!(ed.point(), 10);
}

// ----- files ------------------------------------------------------------------------------------

// spec: input/evil#R64
#[test]
fn write_saves_writes_copies_and_refuses_to_replace_without_bang() {
    let (mut ed, fs) = with_files();
    feed(&mut ed, "x");
    ex(&mut ed, "w");
    assert_eq!(file(&fs, "/home/me/proj/notes.txt"), "lpha\nbeta\ngamma\n");
    assert!(!ed.buffer_modified(ed.current_buffer()));
    // A copy elsewhere; the buffer still visits its file.
    ex(&mut ed, "w copy.txt");
    assert_eq!(file(&fs, "/home/me/proj/copy.txt"), "lpha\nbeta\ngamma\n");
    assert_eq!(
        ed.buffer_file(ed.current_buffer()),
        Some(Path::new("/home/me/proj/notes.txt"))
    );
    // An existing file only with !.
    ex(&mut ed, "w other.txt");
    assert!(message(&ed).contains("File exists (add ! to override)"));
    assert_eq!(file(&fs, "/home/me/proj/other.txt"), "other\n");
    ex(&mut ed, "w! other.txt");
    assert_eq!(file(&fs, "/home/me/proj/other.txt"), "lpha\nbeta\ngamma\n");
    // A range to a file.
    ex(&mut ed, "2,3w part.txt");
    assert_eq!(file(&fs, "/home/me/proj/part.txt"), "beta\ngamma\n");
    // A buffer without a file comes to visit the one it is written to.
    let scratch = ed.create_buffer("scratch");
    ed.switch_to_buffer(scratch).unwrap();
    feed(&mut ed, "ihi<ESC>");
    ex(&mut ed, "w");
    assert!(message(&ed).contains("No file name"));
    ex(&mut ed, "w new.txt");
    assert_eq!(file(&fs, "/home/me/proj/new.txt"), "hi");
    assert_eq!(
        ed.buffer_file(scratch),
        Some(Path::new("/home/me/proj/new.txt"))
    );
}

// spec: input/evil#R64
#[test]
fn quit_closes_the_window_and_from_the_last_asks_about_unsaved_changes() {
    let (mut ed, _fs) = with_files();
    ex(&mut ed, "sp");
    assert_eq!(ed.window_count(), 2);
    ex(&mut ed, "q");
    assert_eq!(ed.window_count(), 1);
    assert!(!ed.take_requests().quit);
    // The last window with nothing unsaved: it asks all the same.
    ex(&mut ed, "q");
    assert!(!ed.take_requests().quit);
    feed(&mut ed, "y");
    assert!(ed.take_requests().quit);
    // With unsaved changes it asks first.
    feed(&mut ed, "x");
    ex(&mut ed, "q");
    let prompt = ed.minibuffer().expect("a question").prompt().to_owned();
    assert!(prompt.contains("unsaved changes; quit anyway?"), "{prompt}");
    feed(&mut ed, "<C-g>");
    assert!(!ed.take_requests().quit);
    // `:q!` does not ask; neither does `:qa!`.
    ex(&mut ed, "q!");
    assert!(ed.take_requests().quit);
    ex(&mut ed, "qa!");
    assert!(ed.take_requests().quit);
    ex(&mut ed, "qa");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<C-g>");
}

// spec: input/evil#R64
#[test]
fn wq_and_x_write_then_quit() {
    let (mut ed, fs) = with_files();
    feed(&mut ed, "x");
    ex(&mut ed, "wq");
    assert_eq!(file(&fs, "/home/me/proj/notes.txt"), "lpha\nbeta\ngamma\n");
    feed(&mut ed, "y");
    assert!(ed.take_requests().quit);
    // `:x` writes only a modified buffer: the file changed on disk stays as it is.
    fs.add_file("/home/me/proj/notes.txt", "changed elsewhere\n");
    ex(&mut ed, "x");
    assert_eq!(file(&fs, "/home/me/proj/notes.txt"), "changed elsewhere\n");
    feed(&mut ed, "y");
    assert!(ed.take_requests().quit);
    // Now modified, over a file changed on disk: the save asks first (FILES-0016), and
    // quits only once it has written.
    feed(&mut ed, "x");
    ex(&mut ed, "x");
    assert!(ed.minibuffer().is_some());
    assert!(!ed.take_requests().quit);
    for c in "yes".chars() {
        ed.handle_key(KeyChord::char(c));
    }
    feed(&mut ed, "<RET>");
    assert_eq!(file(&fs, "/home/me/proj/notes.txt"), "pha\nbeta\ngamma\n");
}

// spec: input/evil#R64
#[test]
fn wall_writes_every_modified_buffer_and_wqall_quits() {
    let (mut ed, fs) = with_files();
    feed(&mut ed, "x");
    ex(&mut ed, "e other.txt");
    feed(&mut ed, "x");
    ex(&mut ed, "wa");
    assert_eq!(message(&ed), "2 buffers written");
    assert_eq!(file(&fs, "/home/me/proj/notes.txt"), "lpha\nbeta\ngamma\n");
    assert_eq!(file(&fs, "/home/me/proj/other.txt"), "ther\n");
    assert!(!ed.take_requests().quit);
    feed(&mut ed, "x");
    ex(&mut ed, "wqa");
    assert_eq!(file(&fs, "/home/me/proj/other.txt"), "her\n");
    assert!(ed.take_requests().quit);
    ex(&mut ed, "xa");
    assert!(ed.take_requests().quit);
}

// spec: input/evil#R64
#[test]
fn edit_visits_and_reverts() {
    let (mut ed, fs) = with_files();
    ex(&mut ed, "e other.txt");
    assert_eq!(ed.text(), "other\n");
    ex(&mut ed, "e notes.txt");
    assert_eq!(ed.text(), "alpha\nbeta\ngamma\n");
    feed(&mut ed, "x");
    ex(&mut ed, "e");
    assert!(message(&ed).contains("No write since last change (add ! to override)"));
    assert_eq!(ed.text(), "lpha\nbeta\ngamma\n");
    ex(&mut ed, "e!");
    assert_eq!(ed.text(), "alpha\nbeta\ngamma\n");
    // Reverting is one undo step.
    feed(&mut ed, "u");
    assert_eq!(ed.text(), "lpha\nbeta\ngamma\n");
    // Unmodified, `:e` reads the file again.
    ex(&mut ed, "e!");
    fs.add_file("/home/me/proj/notes.txt", "new\n");
    ex(&mut ed, "e");
    assert_eq!(ed.text(), "new\n");
}

// spec: input/evil#R64
#[test]
fn read_puts_a_file_below_the_line() {
    let (mut ed, _fs) = with_files();
    ex(&mut ed, "r insert.txt");
    assert_eq!(ed.text(), "alpha\none\ntwo\nbeta\ngamma\n");
    ex(&mut ed, "0r insert.txt");
    assert_eq!(ed.text(), "one\ntwo\nalpha\none\ntwo\nbeta\ngamma\n");
    ex(&mut ed, "$r insert.txt");
    assert!(ed.text().ends_with("gamma\n\none\ntwo"), "{:?}", ed.text());
}

// spec: input/evil#R64
#[test]
fn pwd_and_cd() {
    let (mut ed, _fs) = with_files();
    ex(&mut ed, "pwd");
    assert_eq!(message(&ed), "/home/me/proj");
    ex(&mut ed, "cd sub");
    assert_eq!(message(&ed), "/home/me/proj/sub");
    ex(&mut ed, "pwd");
    assert_eq!(message(&ed), "/home/me/proj/sub");
    ex(&mut ed, "cd nowhere");
    assert!(message(&ed).contains("Can't find directory"));
    ex(&mut ed, "cd");
    assert_eq!(message(&ed), "/home/me");
}

// ----- buffers and windows ----------------------------------------------------------------------

// spec: input/evil#R64
#[test]
fn buffers_by_name_next_previous_delete_and_list() {
    let (mut ed, _fs) = with_files();
    let notes = ed.current_buffer();
    ex(&mut ed, "e other.txt");
    let other = ed.current_buffer();
    ex(&mut ed, "b notes");
    assert_eq!(ed.current_buffer(), notes);
    ex(&mut ed, "b other.txt");
    assert_eq!(ed.current_buffer(), other);
    ex(&mut ed, "b zzz");
    assert!(message(&ed).contains("No matching buffer for zzz"));
    ex(&mut ed, "b .txt");
    assert!(message(&ed).contains("More than one match for .txt"));
    ex(&mut ed, "bn");
    let after_next = ed.current_buffer();
    ex(&mut ed, "bp");
    assert_eq!(ed.current_buffer(), other);
    assert_ne!(after_next, other);
    ex(&mut ed, "ls");
    let list = message(&ed);
    assert!(list.contains("%a   \"other.txt\" line 1"), "{list}");
    assert!(list.contains("\"notes.txt\""), "{list}");
    // `:bd` of a modified buffer asks; `:bd!` does not.
    feed(&mut ed, "x");
    ex(&mut ed, "bd");
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<C-g>");
    assert!(ed.buffer(other).is_some());
    ex(&mut ed, "bd!");
    assert!(ed.buffer(other).is_none());
    ex(&mut ed, "bd notes");
    assert!(ed.buffer(notes).is_none());
}

// spec: input/evil#R64
#[test]
fn splits_with_and_without_a_file() {
    let (mut ed, _fs) = with_files();
    ex(&mut ed, "sp");
    assert_eq!(ed.window_count(), 2);
    ex(&mut ed, "vs other.txt");
    assert_eq!(ed.window_count(), 3);
    assert_eq!(ed.text(), "other\n");
    ex(&mut ed, "new");
    assert_eq!(ed.window_count(), 4);
    assert_eq!(ed.text(), "");
    ex(&mut ed, "vnew");
    assert_eq!(ed.window_count(), 5);
    ex(&mut ed, "only");
    assert_eq!(ed.window_count(), 1);
    ex(&mut ed, "clo");
    assert_eq!(ed.window_count(), 1);
}

// ----- editing ----------------------------------------------------------------------------------

// spec: input/evil#R65
#[test]
fn substitute_with_flags_groups_and_ranges() {
    let run = |text: &str, line: &str| {
        let mut ed = evil(text, 0);
        ed.evil_ex_execute(line).unwrap();
        ed.text()
    };
    assert_eq!(run("aaa\naaa", "s/a/b/"), "baa\naaa");
    assert_eq!(run("aaa\naaa", "s/a/b/g"), "bbb\naaa");
    assert_eq!(run("aaa\naaa", "%s/a/b/"), "baa\nbaa");
    assert_eq!(run("aaa\naaa", "%s/a/b/g"), "bbb\nbbb");
    // Smart case: a pattern without upper case ignores it; i and I say otherwise.
    assert_eq!(run("Abc abc", "s/abc/x/g"), "x x");
    assert_eq!(run("Abc abc", "s/Abc/x/g"), "x abc");
    assert_eq!(run("Abc abc", "s/abc/x/gI"), "Abc x");
    assert_eq!(run("Abc ABC", "s/Abc/x/gi"), "x x");
    // Groups, the whole match, case and line breaks in the replacement.
    assert_eq!(
        run("key=value", "s/\\(\\w+\\)=\\(\\w+\\)/\\2=\\1/"),
        "value=key"
    );
    assert_eq!(run("word", "s/word/[&]/"), "[word]");
    assert_eq!(run("word", "s/w/\\u&/"), "Word");
    assert_eq!(run("a,b", "s/,/\\n/"), "a\nb");
    assert_eq!(run("a/b", "s#/#-#"), "a-b");
    // `:s` again, `:&`, `:&&`, `~`.
    let mut ed = evil("a a\na a\na a", 0);
    ed.evil_ex_execute("s/a/b/g").unwrap();
    ed.evil_ex_execute("3&&").unwrap();
    assert_eq!(ed.text(), "b b\na a\nb b");
    ed.evil_ex_execute("2s").unwrap();
    assert_eq!(ed.text(), "b b\nb a\nb b");
    ed.evil_ex_execute("2s/a/~x/").unwrap();
    assert_eq!(ed.text(), "b b\nb bx\nb b");
    // One undo step, and point on the last line changed.
    let mut ed = evil("a\na\na", 0);
    ed.evil_ex_execute("%s/a/b/").unwrap();
    assert_eq!(ed.point(), 4);
    assert_eq!(ed.message(), Some("3 substitutions on 3 lines"));
    assert!(ed.undo());
    assert_eq!(ed.text(), "a\na\na");
    // Nothing found.
    let mut ed = evil("abc", 0);
    let error = ed.evil_ex_execute("s/x/y/").unwrap_err();
    assert_eq!(error.message, "Pattern not found: x");
    ed.evil_ex_execute("s/x/y/e").unwrap();
    // An empty pattern is the last search.
    let mut ed = evil("a.b axb", 0);
    feed(&mut ed, "/a.b<RET>");
    ed.evil_ex_execute("s//X/g").unwrap();
    assert_eq!(ed.text(), "X axb");
}

// spec: input/evil#R67
#[test]
fn substitute_with_c_asks_about_each_match() {
    let mut ed = evil("a a a a", 0);
    ex(&mut ed, "s/a/b/gc");
    let prompt = ed.minibuffer().expect("asks").prompt().to_owned();
    assert_eq!(prompt, "Replace with b (y/n/a/q/l)? ");
    feed(&mut ed, "y<RET>");
    feed(&mut ed, "n<RET>");
    feed(&mut ed, "y<RET>");
    feed(&mut ed, "q<RET>");
    assert!(ed.minibuffer().is_none());
    assert_eq!(ed.text(), "b a b a");
    // One undo step.
    assert!(ed.undo());
    assert_eq!(ed.text(), "a a a a");
    // `a` does the rest; `l` this one and stops.
    let mut ed = evil("a a a", 0);
    ex(&mut ed, "s/a/b/gc");
    feed(&mut ed, "n<RET>a<RET>");
    assert_eq!(ed.text(), "a b b");
    let mut ed = evil("a a a", 0);
    ex(&mut ed, "s/a/b/gc");
    feed(&mut ed, "l<RET>");
    assert_eq!(ed.text(), "b a a");
}

// spec: input/evil#R66
#[test]
fn global_runs_a_command_on_matching_lines() {
    let run = |text: &str, line: &str| {
        let mut ed = evil(text, 0);
        ed.evil_ex_execute(line).unwrap();
        ed.text()
    };
    assert_eq!(run("x1\ny\nx2\nx3\nz", "g/x/d"), "y\nz");
    assert_eq!(run("x1\ny\nx2\nz", "v/x/d"), "x1\nx2");
    assert_eq!(run("x1\ny\nx2\nz", "g!/x/d"), "x1\nx2");
    assert_eq!(run("x1\ny\nx2", "g/x/s/[0-9]/N/"), "xN\ny\nxN");
    assert_eq!(run("x1\ny\nx2\nx3", "2,$g/x/d"), "x1\ny");
    // :normal on each line, one undo step.
    let mut ed = evil("a\nb\na", 0);
    ex(&mut ed, "g/a/normal A!");
    assert_eq!(ed.text(), "a!\nb\na!");
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    assert!(ed.undo());
    assert_eq!(ed.text(), "a\nb\na");
    // Without a command, the lines are shown.
    let mut ed = evil("x1\ny\nx2", 0);
    ed.evil_ex_execute("g/x/").unwrap();
    assert_eq!(ed.message(), Some("x1\nx2"));
}

// spec: input/evil#R64
#[test]
fn normal_types_keys_on_each_line_of_the_range() {
    let mut ed = evil("a\nb\nc", 0);
    ex(&mut ed, "%norm Ax");
    assert_eq!(ed.text(), "ax\nbx\ncx");
    assert!(ed.undo());
    assert_eq!(ed.text(), "a\nb\nc");
    ex(&mut ed, "2normal dd");
    assert_eq!(ed.text(), "a\nc");
}

// spec: input/evil#R64
#[test]
fn sort_and_its_flags() {
    let run = |text: &str, line: &str| {
        let mut ed = evil(text, 0);
        ed.evil_ex_execute(line).unwrap();
        ed.text()
    };
    assert_eq!(run("c\na\nb", "sort"), "a\nb\nc");
    assert_eq!(run("c\na\nb", "sort!"), "c\nb\na");
    assert_eq!(run("B\na\nC", "sort"), "B\nC\na");
    assert_eq!(run("B\na\nC", "sort i"), "a\nB\nC");
    assert_eq!(run("x10\nx9\nx100", "sort n"), "x9\nx10\nx100");
    assert_eq!(run("b\na\nb\na", "sort u"), "a\nb");
    assert_eq!(run("z\nc\na\nb", "2,$sor"), "z\na\nb\nc");
}

// spec: input/evil#R64
#[test]
fn line_commands_delete_yank_put_join_move_copy_shift() {
    let mut ed = evil("one\ntwo\nthree\nfour", 0);
    ed.evil_ex_execute("2d").unwrap();
    assert_eq!(ed.text(), "one\nthree\nfour");
    ed.evil_ex_execute("1pu").unwrap();
    assert_eq!(ed.text(), "one\ntwo\nthree\nfour");
    ed.evil_ex_execute("1,2y").unwrap();
    ed.evil_ex_execute("$pu").unwrap();
    assert_eq!(ed.text(), "one\ntwo\nthree\nfour\none\ntwo");
    ed.evil_ex_execute("5d 2").unwrap();
    assert_eq!(ed.text(), "one\ntwo\nthree\nfour");
    ed.evil_ex_execute("1m$").unwrap();
    assert_eq!(ed.text(), "two\nthree\nfour\none");
    ed.evil_ex_execute("$m0").unwrap();
    assert_eq!(ed.text(), "one\ntwo\nthree\nfour");
    ed.evil_ex_execute("1t$").unwrap();
    assert_eq!(ed.text(), "one\ntwo\nthree\nfour\none");
    ed.evil_ex_execute("1,2j").unwrap();
    assert_eq!(ed.text(), "one two\nthree\nfour\none");
    ed.evil_ex_execute("2>").unwrap();
    assert_eq!(ed.text(), "one two\n    three\nfour\none");
    ed.evil_ex_execute("2,3>>").unwrap();
    assert_eq!(ed.text(), "one two\n            three\n        four\none");
    ed.evil_ex_execute("%<").unwrap();
    assert_eq!(ed.text(), "one two\n        three\n    four\none");
}

// spec: input/evil#R64
#[test]
fn undo_redo_nohlsearch_set_registers_and_help() {
    let mut ed = evil("abc", 0);
    feed(&mut ed, "x");
    ex(&mut ed, "undo");
    assert_eq!(ed.text(), "abc");
    ex(&mut ed, "red");
    assert_eq!(ed.text(), "bc");
    ex(&mut ed, "u");
    assert_eq!(ed.text(), "abc");
    // nohlsearch drops the match count of the last search.
    feed(&mut ed, "/b<RET>");
    assert!(ed.search_status(1, ed.point()).is_some());
    ex(&mut ed, "noh");
    assert!(ed.search_status(1, ed.point()).is_none());
    ex(&mut ed, "set sw?");
    assert_eq!(message(&ed), "shiftwidth=4");
    ex(&mut ed, "set sw=2");
    ex(&mut ed, "set");
    assert_eq!(message(&ed), "shiftwidth=2");
    ex(&mut ed, "set number");
    assert!(message(&ed).contains("Unknown option: number"));
    feed(&mut ed, "yl");
    ex(&mut ed, "reg");
    assert!(message(&ed).contains("\"\"   b"), "{}", message(&ed));
    ex(&mut ed, "h evil-write");
    assert!(ed
        .help_text()
        .unwrap()
        .starts_with("evil-write is a native command"));
    ed.run_command("describe-mode", None);
    ex(&mut ed, "h :w");
    assert!(ed
        .help_text()
        .unwrap()
        .starts_with("evil-write is a native command"));
    ex(&mut ed, "help zzz");
    assert!(message(&ed).contains("Sorry, no help for zzz"));
}

// ----- the shell --------------------------------------------------------------------------------

/// Poll until `done` or two seconds have gone.
fn wait(ed: &mut Editor, done: impl Fn(&Editor) -> bool) {
    let start = Instant::now();
    while !done(ed) && start.elapsed() < Duration::from_secs(2) {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// spec: input/evil#R64, platform/processes#R28, security/grants-trust#R28
#[test]
fn bang_runs_a_shell_command_only_in_a_trusted_directory() {
    let (mut ed, _fs) = with_files();
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("/bin/sh", |command| {
        let out = match command.args.get(1).map(String::as_str) {
            Some("echo hi") => "hi\n",
            _ => "line one\nline two\n",
        };
        let mut piped = FakePiped::new(|_| Default::default());
        piped.start = out.as_bytes().to_vec();
        piped
    });
    ed.set_process_runner(processes.clone());
    ex(&mut ed, "!echo hi");
    assert!(message(&ed).contains("is not trusted"), "{}", message(&ed));
    assert_eq!(processes.pipe_count(), 0);
    // The question about trust is asked when the editor is next idle.
    ed.poll_background();
    assert!(ed.minibuffer().is_some());
    feed(&mut ed, "<C-g>");
    ed.trust_directory(Path::new("/home/me/proj"), false)
        .unwrap();
    ex(&mut ed, "!echo hi");
    wait(&mut ed, |ed| ed.message() == Some("hi"));
    assert_eq!(ed.message(), Some("hi"));
    ex(&mut ed, "!ls");
    wait(&mut ed, |ed| {
        ed.message().is_some_and(|m| m.contains("output in"))
    });
    let out = ed
        .find_buffer("*Shell Command Output*")
        .expect("an output buffer");
    assert_eq!(ed.buffer(out).unwrap().text(), "line one\nline two");
}

// ----- bounds (spec/input/evil.md R94 to R96) -----------------------------------------------

// spec: input/evil#R94
#[test]
fn an_ex_line_past_64_kib_runs_nothing() {
    let mut ed = evil("a\nb", 0);
    let long = format!("s/a/{}/", "x".repeat(64 * 1024));
    let error = ed.evil_ex_execute(&long).unwrap_err();
    assert_eq!(error.kind, "ex-error");
    assert_eq!(error.message, "the line is too long");
    assert_eq!(ed.text(), "a\nb");
    // At the bound it runs.
    let fits = format!("s/a/{}/", "x".repeat(64 * 1024 - 6));
    ed.evil_ex_execute(&fits).unwrap();
    assert_eq!(ed.text().len(), 64 * 1024 - 6 + 2);
}

// spec: input/evil#R95
#[test]
fn a_substitution_that_would_grow_past_64_mib_changes_nothing() {
    // 2048 lines, each `a` made into 32 KiB and one more byte: 64 MiB and 2 KiB more.
    let text = "a\n".repeat(2048);
    let mut ed = evil(&text, 0);
    let rev = ed.buffer(1).unwrap().rev();
    let with = "y".repeat(32 * 1024);
    let error = ed.evil_ex_execute(&format!("%s/a/{with}&&/")).unwrap_err();
    assert_eq!(error.kind, "ex-error");
    assert_eq!(
        error.message,
        "the substitution would make more than 64 MiB"
    );
    assert_eq!(ed.text(), text);
    assert_eq!(ed.buffer(1).unwrap().rev(), rev);
}

// spec: input/evil#R96
#[test]
fn global_matches_at_most_100000_lines_and_does_not_nest() {
    let text = "x\n".repeat(100_001);
    let mut ed = evil(&text, 0);
    let error = ed.evil_ex_execute("g/x/d").unwrap_err();
    assert_eq!(error.message, "`:g` matched more than 100000 lines");
    assert_eq!(ed.text(), text);
    // :g inside :g is refused, as Vim refuses it.
    let mut ed = evil("x\ny\nx", 0);
    let error = ed.evil_ex_execute("g/x/g/y/d").unwrap_err();
    assert_eq!(error.message, "Cannot do :global recursive");
    assert_eq!(ed.text(), "x\ny\nx");
    // And :g works again after.
    ed.evil_ex_execute("g/x/d").unwrap();
    assert_eq!(ed.text(), "y");
}

// spec: input/evil#R96
#[test]
fn normal_running_normal_stops_at_depth_8() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut ed = evil("a\nb", 0);
    // `Q` runs `:normal Q`: without a bound, a recursion until the stack overflows.
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = runs.clone();
    ed.define_command_with(
        edom_core::CommandSpec {
            name: "normal-q-again".into(),
            effect: edom_core::Effect::Reversible,
            doc: "Run `:normal Q`.".into(),
            source: edom_core::here!(),
        },
        edom_core::Handler::Native(Arc::new(move |ed, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            ed.evil_ex_execute("normal Qx")
                .map(|()| edom_core::Value::nil())
        })),
    );
    ed.bind_key_str(edom_core::evil::EVIL_NORMAL_LAYER, "Q", "normal-q-again")
        .unwrap();
    ex(&mut ed, "normal Qx");
    // Eight levels of `:normal` type `Q`, each one more run; the ninth `:normal` is refused
    // and the `x`s after the `Q`s stay untyped.
    assert_eq!(runs.load(Ordering::SeqCst), 8);
    assert_eq!(ed.text(), "a\nb");
    assert!(message(&ed).contains("deep"), "{}", message(&ed));
    // A later :normal runs as usual.
    ex(&mut ed, "normal x");
    assert_eq!(ed.text(), "\nb");
}
