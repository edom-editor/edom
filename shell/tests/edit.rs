//! `edom-edit`, the real client, against the editor server (docs/design/decisions/terminal.md,
//! TERM-0025): it blocks until the buffer is finished, exits 0 when it is done and 1 when
//! it is cancelled or edom cannot be reached.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{Editor, KeySeq};

const WAIT: Duration = Duration::from_secs(10);

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("edom-ee-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn editor(socket: &Path) -> (Editor, Receiver<()>) {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    ed.start_edit_server(socket).unwrap();
    (ed, woken)
}

fn until(ed: &mut Editor, woken: &Receiver<()>, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > WAIT {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn key(ed: &mut Editor, keys: &str) {
    for chord in keys.parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
}

/// `edom-edit ARGS` in `cwd`, told of `socket`.
fn client(socket: &Path, cwd: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_edom-edit"))
        .args(args)
        .current_dir(cwd)
        .env("EDOM_EDIT_SOCKET", socket)
        .env_remove("EDOM_TERMINAL")
        .spawn()
        .unwrap()
}

fn exit_of(child: &mut Child) -> Option<i32> {
    let started = Instant::now();
    while started.elapsed() < WAIT {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

// spec: platform/terminals#R156
#[test]
fn ctrl_g_round_trips_the_pending_zsh_command_without_submitting_it() {
    use petra::edom_core::TerminalEditor;
    use std::os::unix::fs::PermissionsExt;

    let dir = dir("zle");
    let socket = dir.join("s");
    let (mut ed, woken) = editor(&socket);
    let shell = dir.join("zsh");
    // Use the real zsh and Edom shim, with the test's .zshrc as the user's startup file.
    std::fs::write(
        &shell,
        "#!/bin/sh\nexport EDOM_USER_ZDOTDIR=\"$(dirname \"$0\")\"\nexec /bin/zsh \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.join(".zshrc"), "PS1='test-prompt> '\nbindkey -e\n").unwrap();
    ed.set_terminal_shell(shell.to_str().unwrap());
    ed.set_terminal_editor(Some(TerminalEditor {
        client: env!("CARGO_BIN_EXE_edom-edit").into(),
        socket,
        zsh_shim: Some(dir.join("shim")),
    }));
    ed.run_command("terminal", None);
    let terminal = ed.current_buffer();
    assert!(until(&mut ed, &woken, |ed| ed
        .text()
        .contains("test-prompt>")));
    key(&mut ed, "e c h o SPC o n e C-g");
    let editing = |ed: &Editor| ed.is_edit_client_buffer(ed.current_buffer());
    assert!(until(&mut ed, &woken, editing));
    assert_eq!(ed.text().trim_end(), "echo one");
    key(&mut ed, "A SPC t w o ESC Z Z");
    assert_eq!(ed.current_buffer(), terminal);
    key(&mut ed, "C-g");
    assert!(until(&mut ed, &woken, editing));
    assert_eq!(ed.text().trim_end(), "echo one two");
    key(&mut ed, "d d Z Q");
    assert_eq!(ed.current_buffer(), terminal);
    ed.remove_buffer(terminal).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

// spec: platform/remote-control#R66, platform/remote-control#R67, platform/remote-control#R68
// spec: platform/remote-control#R69, platform/remote-control#R75
#[test]
fn the_client_blocks_until_the_buffer_is_finished() {
    let dir = dir("finish");
    let socket = dir.join("s");
    let (mut ed, woken) = editor(&socket);
    std::fs::write(dir.join("note.txt"), "a\nb\nc\n").unwrap();
    // A relative path, at line 3.
    let mut child = client(&socket, &dir, &["+3", "note.txt"]);
    let file = dir.join("note.txt");
    assert!(until(&mut ed, &woken, |ed| ed
        .find_file_buffer(&file)
        .is_some()));
    let buffer = ed.find_file_buffer(&file).unwrap();
    assert_eq!(ed.current_buffer(), buffer);
    assert_eq!(ed.buffer(buffer).unwrap().line_of(ed.point()), 2);
    std::thread::sleep(Duration::from_millis(200));
    assert!(child.try_wait().unwrap().is_none(), "the client waits");
    key(&mut ed, "x C-c C-c");
    assert_eq!(exit_of(&mut child), Some(0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\nb\n\n");

    // Cancelled: status 1, the file as it was.
    let mut child = client(&socket, &dir, &["note.txt"]);
    assert!(until(&mut ed, &woken, |ed| ed
        .find_file_buffer(&file)
        .is_some()));
    key(&mut ed, "d d Z Q");
    assert_eq!(exit_of(&mut child), Some(1));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\nb\n\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/remote-control#R75
#[test]
fn the_client_fails_without_edom() {
    let dir = dir("none");
    let mut child = client(&dir.join("nobody"), &dir, &["x"]);
    assert_eq!(exit_of(&mut child), Some(1));
    let mut child = Command::new(env!("CARGO_BIN_EXE_edom-edit"))
        .arg("x")
        .env_remove("EDOM_EDIT_SOCKET")
        .spawn()
        .unwrap();
    assert_eq!(exit_of(&mut child), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The client sends the server's token (SEC-0111): the one beside the socket, else the
/// one edom gave its terminal in `EDOM_EDIT_TOKEN`; without either, edom refuses it.
#[test]
// spec: platform/remote-control#R75
fn the_client_sends_the_token_from_beside_the_socket_or_its_terminal() {
    let dir = dir("token");
    let socket = dir.join("s");
    let (mut ed, woken) = editor(&socket);
    let token = ed.edit_server_token().unwrap().to_owned();
    let file = dir.join("t.txt");
    std::fs::write(&file, "t\n").unwrap();
    std::fs::remove_file(dir.join("edit.token")).unwrap();
    let run = |token: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_edom-edit"));
        command
            .arg("t.txt")
            .current_dir(&dir)
            .env("EDOM_EDIT_SOCKET", &socket)
            .env_remove("EDOM_TERMINAL")
            .env_remove("EDOM_EDIT_TOKEN");
        if let Some(token) = token {
            command.env("EDOM_EDIT_TOKEN", token);
        }
        command.spawn().unwrap()
    };
    // None, or a wrong one: refused, nothing opened.
    for wrong in [None, Some("0000")] {
        let mut child = run(wrong);
        let started = Instant::now();
        let code = loop {
            ed.poll_background();
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            assert!(started.elapsed() < WAIT);
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(code, Some(1), "{wrong:?}");
        assert!(ed.find_file_buffer(&file).is_none());
    }
    // The terminal's.
    let mut child = run(Some(&token));
    assert!(until(&mut ed, &woken, |ed| ed
        .find_file_buffer(&file)
        .is_some()));
    key(&mut ed, "Z Z");
    assert_eq!(exit_of(&mut child), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}
