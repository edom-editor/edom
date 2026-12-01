//! A front end with no window: drive an [`Engine`] with a scripted key sequence and write a
//! frame after every key that changed the picture. This is what a canvas host does, with image
//! files standing in for the canvas. It uses nothing but the engine's public API.
//!
//! usage: cargo run -p petra --example headless_frames -- <out-dir> [keys] [scale]
//!
//! `keys` is in key syntax, for example "h i RET C-x C-c". Frames are written as
//! `<out-dir>/frame-NNN.bmp`.

use std::path::PathBuf;

use petra::{Engine, Frame, KeySeq, Session};

const DEFAULT_KEYS: &str = "i h e l l o , SPC c a n v a s RET s e c o n d SPC l i n e ESC k v e";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir: PathBuf = args
        .next()
        .ok_or("usage: headless_frames <out-dir> [keys] [scale]")?
        .into();
    let keys: KeySeq = args
        .next()
        .unwrap_or_else(|| DEFAULT_KEYS.to_owned())
        .parse()?;
    let scale: f32 = args.next().map_or(Ok(2.0), |s| s.parse())?;
    std::fs::create_dir_all(&dir)?;

    // What a front end provides: a session, a size and scale, and a place to put pixels.
    let mut session = Session::headless(edom_dist::editor());
    session.editor.set_evil(true);
    let mut engine = Engine::new(session)?;
    engine.resize((480.0 * scale) as u32, (200.0 * scale) as u32, scale);
    let mut frame = Frame::new(0, 0);

    let mut written = 0;
    let mut draw = |engine: &mut Engine| -> Result<(), Box<dyn std::error::Error>> {
        if !engine.needs_redraw() {
            return Ok(());
        }
        let drawn = engine.render_to_frame(&mut frame)?;
        let path = dir.join(format!("frame-{written:03}.bmp"));
        std::fs::write(&path, frame.to_bmp())?;
        eprintln!("{}: {:?}", path.display(), drawn.render.total());
        written += 1;
        Ok(())
    };

    draw(&mut engine)?;
    for chord in keys.chords() {
        engine.key(*chord);
        // A session with Lisp would also call `engine.pump()` whenever its waker fires.
        draw(&mut engine)?;
        if engine.take_requests().quit {
            eprintln!("{chord} asked to quit");
            break;
        }
    }
    eprintln!(
        "{written} frames of {}x{} in {} on {}",
        frame.width,
        frame.height,
        dir.display(),
        engine.adapter_name()
    );
    Ok(())
}
