//! Feed recorded terminal output to a libghostty-vt terminal, take a `GridSnapshot` after
//! each recording and draw it with the terminal grid pass, offscreen, writing a BMP per
//! frame. To look at what the pass draws without a window.
//!
//! usage: cargo run -p petra --example terminal_frames -- DIR [scale]
//!
//! The recordings are written out here, not captured from programs: what `ls --color`
//! prints, a full-screen redraw of the kind vim does (alternate screen, a box-drawn frame,
//! a status line in reverse video, a bar cursor), and a `yes`-style scroll.

use petra::edom_terminal::{GridSnapshot, Palette, Rgb, Terminal};
use petra::{Editor, Frame, Renderer};

const LS: &[u8] = b"\x1b[0m\x1b[01;34mbench\x1b[0m  \x1b[01;34mcore\x1b[0m  \
    \x1b[01;34mengine\x1b[0m  \x1b[01;32mrun.sh\x1b[0m  Cargo.toml  \x1b[01;36mlink\x1b[0m  \
    \x1b[01;31mold.tar.gz\x1b[0m\r\n\x1b[1;32mme@host\x1b[0m:\x1b[1;34m~/edom\x1b[0m$ ";

fn full_screen(cols: u16, rows: u16) -> Vec<u8> {
    let mut out = Vec::new();
    // Alternate screen, clear, home.
    out.extend_from_slice(b"\x1b[?1049h\x1b[2J\x1b[H");
    let inner = usize::from(cols) - 2;
    out.extend_from_slice(format!("┌{}┐\r\n", "─".repeat(inner)).as_bytes());
    let body = [
        "\x1b[38;5;214mfn\x1b[0m \x1b[1mmain\x1b[0m() {",
        "    \x1b[38;2;120;180;255mlet\x1b[0m grid = \x1b[4:3;58;5;196mGridSnapshot\x1b[0m::new(200, 60);",
        "    \x1b[3m// italic comment, \x1b[9mstruck\x1b[0m\x1b[3m, \x1b[2mfaint\x1b[0m",
        "    println!(\"日本語 🙂 e\u{301}\");",
        "}",
    ];
    for row in 1..usize::from(rows) - 2 {
        let text = body.get(row - 1).copied().unwrap_or("~");
        out.extend_from_slice(format!("│{text}\x1b[{cols}G│\r\n").as_bytes());
    }
    out.extend_from_slice(format!("└{}┘\r\n", "─".repeat(inner)).as_bytes());
    out.extend_from_slice(
        format!(
            "\x1b[7m NORMAL  main.rs {:>w$} \x1b[0m",
            "1:1",
            w = usize::from(cols) - 18
        )
        .as_bytes(),
    );
    // A bar cursor (DECSCUSR 6) on the `m` of `main`.
    out.extend_from_slice(b"\x1b[2;5H\x1b[6 q");
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = args.next().ok_or("usage: terminal_frames DIR [scale]")?;
    let scale: f32 = args.next().map_or(Ok(2.0), |s| s.parse())?;
    std::fs::create_dir_all(&dir)?;

    let mut renderer = Renderer::try_new()?;
    renderer.set_scale_factor(scale);
    let (cw, ch) = renderer.terminal_cell_size();
    let (cols, rows) = (80u16, 24u16);
    let size = (
        u32::from(cols) * cw + (20.0 * scale) as u32,
        u32::from(rows) * ch + 3 * ch,
    );
    let editor = Editor::new();
    let buffer = editor
        .window_buffer(editor.selected_window())
        .ok_or("no buffer")?;
    let palette = Palette::xterm(Rgb::new(0xDC, 0xDC, 0xDC), Rgb::new(0x1C, 0x1C, 0x24));

    let recordings: Vec<(&str, Vec<Vec<u8>>)> = vec![
        ("ls", vec![LS.to_vec()]),
        ("full-screen", vec![full_screen(cols, rows)]),
        (
            "yes",
            (0..40).map(|i| format!("y {i}\r\n").into_bytes()).collect(),
        ),
    ];
    for (name, chunks) in recordings {
        let mut term = Terminal::new(cols, rows)?;
        let mut snapshot = GridSnapshot::new(1, 1, palette.foreground, palette.background);
        let mut frame = Frame::new(0, 0);
        renderer.take_stats();
        for (i, chunk) in chunks.iter().enumerate() {
            term.feed(chunk);
            let dirty = term.take_dirty();
            snapshot.update_from(&term, &dirty, &palette);
            renderer.set_terminal_grid(buffer, &snapshot);
            frame.width = size.0;
            frame.height = size.1;
            renderer.try_render(&editor, &mut frame)?;
            let stats = renderer.take_stats().terminal;
            let path = format!("{dir}/{name}-{i:03}.bmp");
            std::fs::write(&path, frame.to_bmp())?;
            println!(
                "{path}: rows built {}, uploaded {}, glyphs rasterised {}, scrolls {}",
                stats.rows_built, stats.rows_uploaded, stats.glyphs_rasterised, stats.scrolls
            );
        }
        renderer.remove_terminal_grid(buffer);
    }
    let atlas = renderer.terminal_atlas();
    println!(
        "atlas {}x{} with {} glyphs; cell {cw}x{ch} px at scale {scale}",
        atlas.width, atlas.height, atlas.glyphs
    );
    Ok(())
}
