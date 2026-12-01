//! What runs before the first frame, timed with no window: the Lisp runtime started and its
//! init files loaded, the renderer made (GPU device, fonts, the style engine), the first
//! frame built and drawn. One line per phase, in milliseconds since `main` began
//! (docs/performance.md). Run it several times in a row: the first run after a build or
//! a reboot is the cold one.
//!
//! usage: cargo run --release -p petra --example startup_bench -- [--no-lisp]
//!        [--init-home DIR]
//!
//! With `--init-home DIR` the runtime also loads `DIR/.edom/init.rkt` (decision 0035), as
//! the app does from the home directory, and the line says when the init's keys were
//! bound: the init is loaded before the runtime says it is ready.
//!
//! The window's own work (the window, its surface, the web view host, session restore) is
//! not here; `EDOM_TRACE_STARTUP=1 edom-shell ...` prints those phases (shell/src/app.rs).

use std::time::Instant;

use petra::{Engine, HostConfig, Renderer, Session};

fn main() {
    let began = Instant::now();
    let ms = |at: Instant| at.duration_since(began).as_secs_f64() * 1e3;
    let args: Vec<String> = std::env::args().collect();
    let no_lisp = args.iter().any(|a| a == "--no-lisp");
    let init_home = args
        .iter()
        .position(|a| a == "--init-home")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let session = if no_lisp {
        Session::headless(edom_dist::editor())
    } else {
        let mut config = HostConfig::new(&root);
        if let Some(home) = &init_home {
            match petra::edom_core::find_owner_init(home, petra::edom_core::current_uid()) {
                Ok(Some(owner)) => config = config.with_owner_init(&owner),
                Ok(None) => eprintln!("startup_bench: no init under {}", home.display()),
                Err(why) => eprintln!("startup_bench: init refused: {why}"),
            }
        }
        match Session::with_lisp(&config, edom_dist::editor()) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("startup_bench: no Lisp: {error}");
                Session::headless(edom_dist::editor())
            }
        }
    };
    let lisp = Instant::now();
    if init_home.is_some() {
        let mut session = session;
        session.editor.set_evil(true);
        let key: petra::KeySeq = "SPC b y".parse().expect("a key");
        let personal = session.editor.describe_key(&key).map(|d| d.command);
        println!(
            "personal keys ready {:.1} (SPC b y runs {})",
            ms(lisp),
            personal.as_deref().unwrap_or("nothing")
        );
        return run(session, began, lisp);
    }
    run(session, began, lisp)
}

fn run(session: Session, began: Instant, lisp: Instant) {
    let ms = |at: Instant| at.duration_since(began).as_secs_f64() * 1e3;
    let renderer = match Renderer::try_new() {
        Ok(renderer) => renderer,
        Err(error) => {
            eprintln!("no GPU: {error}");
            return;
        }
    };
    let made = Instant::now();
    let mut engine = Engine::with_renderer(session, renderer);
    engine.resize(2400, 1800, 2.0);
    let built = engine.submit_offscreen().expect("a frame");
    let submitted = Instant::now();
    engine.wait_for_gpu().expect("the GPU");
    let first = Instant::now();
    engine.submit_offscreen().expect("a frame");
    engine.wait_for_gpu().expect("the GPU");
    let second = Instant::now();
    println!(
        "lisp ready {:.1} | renderer {:.1} (+{:.1}) | first frame submitted {:.1} (scene {:.1}) | \
         first frame done {:.1} | second frame done {:.1} (+{:.1})",
        ms(lisp),
        ms(made),
        ms(made) - ms(lisp),
        ms(submitted),
        built.render.scene.as_secs_f64() * 1e3,
        ms(first),
        ms(second),
        ms(second) - ms(first),
    );
}
