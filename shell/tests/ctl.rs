//! `edom-ctl`, the real client, against remote control (decision 0070): it finds the
//! socket and the token in the directory, prints the results and says by its exit status
//! whether edom did what it asked.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use petra::edom_core::Value;
use petra::edom_lisp_host::Session;

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-ctl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// `edom-ctl ARGS` against `dir`, the session pumped until it exits.
fn ctl(session: &mut Session, dir: &Path, args: &[&str]) -> Output {
    ctl_in(session, dir, None, args)
}

/// [`ctl`], run in the directory `cwd`.
fn ctl_in(session: &mut Session, dir: &Path, cwd: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_edom-ctl"));
    command.args(args).env("EDOM_CTL_DIR", dir);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let _ = send.send(command.output().expect("edom-ctl runs"));
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        session.pump();
        if let Ok(output) = receive.try_recv() {
            return output;
        }
        assert!(Instant::now() < deadline, "edom-ctl did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// spec: packages/remote-control#R2, platform/remote-control#R76
#[test]
fn edom_ctl_round_trips() {
    let dir = dir("round");
    let mut session = Session::headless(edom_dist::editor());
    // The package is off by default (decision 0128), as an init file's
    // (use-package remote-control) turns it on.
    session.editor.package_enable("remote-control").unwrap();
    // Nothing listens yet: edom-ctl says so and exits 2.
    let output = ctl(&mut session, &dir, &["version"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("remote-control-mode"),
        "{}",
        stderr(&output)
    );

    session.editor.set_remote_control_dir(Some(dir.clone()));
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();

    let output = ctl(&mut session, &dir, &["version"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("\"api\":4"), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("\"reads\":false"),
        "{}",
        stdout(&output)
    );

    // Actions only, by default (SEC-0104): a query is refused, exit 1.
    let output = ctl(&mut session, &dir, &["query", "buffers"]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert!(stderr(&output).contains("reads-off"), "{}", stderr(&output));
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
    // open: a file relative to where edom-ctl runs, at FILE:LINE:COL; nothing printed.
    let work = dir.with_extension("work");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let file = work.join("out.txt");
    std::fs::write(&file, "first\nsecond\n").unwrap();
    let output = ctl_in(&mut session, &dir, Some(&work), &["open", "out.txt:2:3"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
    let opened = session.editor.current_buffer();
    assert_eq!(session.editor.find_file_buffer(&file), Some(opened));
    assert_eq!(session.editor.buffer(opened).unwrap().point(), 6 + 2);
    // +LINE FILE, as edom-edit takes it.
    let output = ctl_in(&mut session, &dir, Some(&work), &["open", "+1", "out.txt"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(session.editor.buffer(opened).unwrap().point(), 0);
    let output = ctl_in(&mut session, &dir, Some(&work), &["open", "nope.txt"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("file-error"),
        "{}",
        stderr(&output)
    );
    let _ = std::fs::remove_dir_all(&work);

    // The owner turns reads on: what follows reads.
    session
        .editor
        .package_set("remote-control", "reads", Value::Bool(true))
        .unwrap();
    let id = session.editor.create_buffer("*ctl*");
    session.editor.switch_to_buffer(id).unwrap();

    // watch: the events, one JSON line each, until it is stopped.
    let mut watch = Command::new(env!("CARGO_BIN_EXE_edom-ctl"))
        .args(["watch", "message"])
        .env("EDOM_CTL_DIR", &dir)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("edom-ctl runs");
    let out = watch.stdout.take().unwrap();
    let (send, lines) = channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut said = 0;
    let line = loop {
        session.pump();
        // Said again until the subscription is in place.
        said += 1;
        session
            .editor
            .set_message(format!("hello from edom {said}"));
        if let Ok(line) = lines.try_recv() {
            break line;
        }
        assert!(Instant::now() < deadline, "no event");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(line.starts_with("{\"event\":\"message\""), "{line}");
    assert!(line.contains("hello from edom"), "{line}");
    let _ = watch.kill();
    let _ = watch.wait();

    let output = ctl(&mut session, &dir, &["keys", "h i"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(session.editor.text(), "hi");

    let output = ctl(&mut session, &dir, &["run", "backward-char", "1"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let output = ctl(&mut session, &dir, &["query", "buffer", "buffer=*ctl*"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("\"text\":\"hi\""), "{text}");
    assert!(text.contains("\"point\":1"), "{text}");

    let output = ctl(&mut session, &dir, &["--json", "query", "buffers"]);
    assert!(
        stdout(&output).starts_with("{\"id\":1,\"ok\":true"),
        "{}",
        stdout(&output)
    );

    // Refused: exit 1 with the kind and the message.
    let output = ctl(&mut session, &dir, &["run", "no-such-command"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("unknown-command: no command no-such-command"));
    let output = ctl(&mut session, &dir, &["eval", "(+ 1 2)"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "no Lisp here: {}",
        stderr(&output)
    );
    // A usage error: 2.
    let output = ctl(&mut session, &dir, &["frob"]);
    assert_eq!(output.status.code(), Some(2));

    // A wrong token: refused.
    std::fs::write(dir.join("ctl.token"), "0".repeat(64)).unwrap();
    let output = ctl(&mut session, &dir, &["version"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("unauthorized"),
        "{}",
        stderr(&output)
    );
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}
