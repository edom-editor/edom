//! A `GridSnapshot` filled from a terminal: colours resolved, only changed rows copied.

use edom_terminal::snapshot::{CursorShape, UnderlineStyle};
use edom_terminal::{GridSnapshot, Palette, Rgb, Terminal};

fn fill(term: &mut Terminal, snapshot: &mut GridSnapshot, palette: &Palette) {
    let dirty = term.take_dirty();
    snapshot.update_from(term, &dirty, palette);
}

#[test]
fn a_snapshot_has_resolved_colours_attributes_and_the_cursor() {
    let mut term = Terminal::new(20, 4).expect("terminal");
    let palette = Palette::default();
    let mut snapshot = GridSnapshot::new(1, 1, palette.foreground, palette.background);
    term.feed(b"\x1b[31mr\x1b[38;2;1;2;3;48;5;196mx\x1b[0m \x1b[1;4:3mb\x1b[0m\r\n\x1b[7m\xe6\x97\xa5\x1b[0m");
    term.feed(b"\x1b[6 q");
    fill(&mut term, &mut snapshot, &palette);
    assert_eq!((snapshot.cols, snapshot.rows), (20, 4));
    assert!(snapshot.dirty_rows.iter().all(|dirty| *dirty));
    let r = snapshot.cell(0, 0).unwrap();
    assert_eq!(
        (r.ch, r.fg, r.bg),
        ('r', palette.colors[1], palette.background)
    );
    let x = snapshot.cell(1, 0).unwrap();
    assert_eq!((x.fg, x.bg), (Rgb::new(1, 2, 3), Rgb::new(255, 0, 0)));
    assert!(snapshot.cell(2, 0).unwrap().is_blank());
    let b = snapshot.cell(3, 0).unwrap();
    assert!(b.bold && b.underline == UnderlineStyle::Curly);
    let wide = snapshot.cell(0, 1).unwrap();
    assert!(wide.wide && wide.inverse && wide.ch == '日');
    assert!(snapshot.cell(1, 1).unwrap().wide_spacer);
    let cursor = snapshot.cursor.expect("cursor in view");
    assert_eq!((cursor.col, cursor.row), (2, 1));
    assert_eq!(cursor.shape, CursorShape::Bar);
    assert!(!cursor.blink);
}

#[test]
fn an_update_copies_only_the_rows_that_changed() {
    let mut term = Terminal::new(10, 5).expect("terminal");
    let palette = Palette::default();
    let mut snapshot = GridSnapshot::new(10, 5, palette.foreground, palette.background);
    term.feed(b"one\r\ntwo\r\nthree");
    fill(&mut term, &mut snapshot, &palette);
    let generation = snapshot.generation;
    let cells = snapshot.cells.as_ptr();

    // Typing on the last line written dirties that row alone.
    term.feed(b"!");
    fill(&mut term, &mut snapshot, &palette);
    assert_eq!(snapshot.generation, generation + 1);
    assert_eq!(snapshot.dirty().collect::<Vec<_>>(), [2]);
    assert_eq!(snapshot.cell(5, 2).unwrap().ch, '!');
    assert_eq!(snapshot.cell(0, 0).unwrap().ch, 'o');
    assert_eq!(cells, snapshot.cells.as_ptr(), "the allocation is reused");

    // Nothing fed: nothing dirty.
    fill(&mut term, &mut snapshot, &palette);
    assert_eq!(snapshot.dirty().count(), 0);

    // Combining marks stay in the cell with their base.
    term.feed(b"\r\ne\xcc\x81");
    fill(&mut term, &mut snapshot, &palette);
    let cell = snapshot.cell(0, 3).unwrap();
    assert_eq!((cell.ch, cell.extra.as_deref()), ('e', Some("\u{301}")));
}
