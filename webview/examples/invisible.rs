//! Run a program invisibly and watched, as edom's windowed tests run the shell
//! (`shell/tests/support`, WV-0058): with `EDOM_TEST_INVISIBLE=1` in its environment, and
//! killed at once if one of its windows is on the screen, it becomes the active
//! application, or it has a window and an activation policy other than prohibited. The
//! demo (`scripts/demo.py`, spec/shell/film.md#R11) runs each shot through it.
//!
//! Run: `cargo run -p edom-webview --example invisible -- PROGRAM [ARGS...]`. Standard
//! input, output and error are the program's. Exits with the program's status, or 3 if
//! it was seen (and killed), 2 if it could not be started.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("invisible: macOS only");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
fn main() {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    let mut args = std::env::args_os().skip(1);
    let Some(program) = args.next() else {
        eprintln!("usage: invisible PROGRAM [ARGS...]");
        std::process::exit(2);
    };
    let mut child = match Command::new(&program)
        .args(args)
        .env("EDOM_TEST_INVISIBLE", "1")
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("invisible: {}: {error}", program.to_string_lossy());
            std::process::exit(2);
        }
    };
    let pid = child.id() as i32;
    let stop = Arc::new(AtomicBool::new(false));
    let seen: Arc<Mutex<Option<String>>> = Arc::default();
    let watch = {
        let (stop, seen) = (stop.clone(), seen.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let windows = edom_webview::windows_of_process(pid);
                if let Some(problem) = edom_webview::visibility_problem(pid, &windows) {
                    // Out of sight at once.
                    let _ = Command::new("/bin/kill")
                        .args(["-9", &pid.to_string()])
                        .status();
                    *seen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(problem);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })
    };
    let status = child.wait();
    stop.store(true, Ordering::Relaxed);
    let _ = watch.join();
    if let Some(problem) = seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        eprintln!("invisible: the program (pid {pid}) was seen and was killed: {problem}");
        std::process::exit(3);
    }
    match status {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("invisible: {error}");
            std::process::exit(1);
        }
    }
}
