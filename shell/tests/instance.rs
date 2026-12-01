//! One edom per user (decision 0036): two shells started with the same lock path, the
//! second hands its file to the first and exits 0 without touching its own state; and a
//! scripted run leaves the real lock alone.
//!
//! These open a window and need the window server, so they are ignored by default and are
//! not part of `just check`. `just test-web` runs them. The windows are never shown, and
//! each shell is watched to be sure (`support`, WV-0058); every path is under a temporary
//! directory: the owner's lock and state are never touched.

#![cfg(target_os = "macos")]

use crate::support;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        // Short: the lock and the paths in it stay well inside the socket path limit.
        let dir = std::env::temp_dir().join(format!("edom-inst-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shell() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_edom-shell"));
    command.args(["--no-lisp", "--no-activate", "--web-ephemeral", "--no-web"]);
    support::invisible(&mut command);
    command
}

/// Wait for `child` to end, at most `limit`; killed and `None` after that.
fn wait(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn output_of(child: &mut Child) -> (String, String) {
    let mut out = String::new();
    let mut err = String::new();
    if let Some(stdout) = child.stdout.as_mut() {
        let _ = stdout.read_to_string(&mut out);
    }
    if let Some(stderr) = child.stderr.as_mut() {
        let _ = stderr.read_to_string(&mut err);
    }
    (out, err)
}

/// The socket the lock's holder wrote, once it has.
fn socket_in(lock: &Path) -> Option<String> {
    let text = std::fs::read_to_string(lock).ok()?;
    let line = text.lines().next()?.trim().to_owned();
    (!line.is_empty()).then_some(line)
}

// spec: shell/app#R21, shell/app#R24, shell/app#R26
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_second_shell_hands_its_file_to_the_first_and_exits() {
    let dir = TempDir::new("two");
    let lock = dir.0.join("app").join("instance.lock");
    let file = dir.0.join("forwarded.txt");
    std::fs::write(&file, "handed over\n").unwrap();
    let script = dir.0.join("script.txt");
    std::fs::write(
        &script,
        "wait 60000 title forwarded.txt\nexpect text handed over\nprint message\nquit\n",
    )
    .unwrap();

    let mut first = shell()
        .current_dir(&dir.0)
        .arg("--instance-lock")
        .arg(&lock)
        .arg("--script")
        .arg(&script)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the first shell starts");
    let first_watch = support::Watch::start(&first);
    // The first holds the lock once it says where its server listens.
    let started = Instant::now();
    while socket_in(&lock).is_none() {
        if let Ok(Some(status)) = first.try_wait() {
            let (out, err) = output_of(&mut first);
            panic!("the first shell ended ({status}):\n{out}\n{err}");
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the first shell takes the lock"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The second: a relative file, its own session file, which it must not write.
    let second_session = dir.0.join("second").join("session.sexp");
    let mut second = shell()
        .current_dir(&dir.0)
        .arg("--instance-lock")
        .arg(&lock)
        .arg("--session-file")
        .arg(&second_session)
        .arg("forwarded.txt")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the second shell starts");
    let second_watch = support::Watch::start(&second);
    let status = wait(&mut second, Duration::from_secs(30));
    second_watch.check();
    let (_, err) = output_of(&mut second);
    assert!(
        status.is_some_and(|s| s.success()),
        "the second shell exits 0 at once ({status:?}): {err}"
    );
    assert!(err.contains("edom is running already"), "{err}");
    assert!(
        !dir.0.join("second").exists(),
        "the second shell touched no state"
    );

    let status = wait(&mut first, Duration::from_secs(90));
    first_watch.check();
    let (out, err) = output_of(&mut first);
    assert!(
        status.is_some_and(|s| s.success()),
        "the first shell's script passes ({status:?}):\n{out}\n{err}"
    );
    assert!(
        out.contains("Opened 1 item for another launch of edom"),
        "{out}"
    );
}

// spec: shell/app#R10
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_scripted_run_leaves_the_lock_alone() {
    let dir = TempDir::new("script");
    let lock = dir.0.join("instance.lock");
    // Held here, as if the owner's edom ran: a run that took it would wait for a socket
    // that never comes and fail.
    let held = std::fs::File::create(&lock).unwrap();
    held.try_lock().expect("the test takes the lock");
    let script = dir.0.join("script.txt");
    std::fs::write(&script, "quit\n").unwrap();
    let output = support::output(
        shell()
            .current_dir(&dir.0)
            .env("EDOM_INSTANCE_LOCK", &lock)
            .arg("--script")
            .arg(&script),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("script: quit"), "{stdout}");
    assert!(!stderr.contains("running already"), "{stderr}");
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "", "not written");
    drop(held);
}
