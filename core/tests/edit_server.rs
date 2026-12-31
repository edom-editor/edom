//! The editor server (docs/design/decisions/terminal.md, TERM-0025): a client in a terminal asks
//! for a file, the file is shown in the terminal's window, and the client is answered when
//! the buffer is finished. The client here is a thread on the socket; the real `edom-edit`
//! is tested in `shell/tests/edit.rs`. The zsh shim is tested with the system's zsh.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    BufferId, Editor, EvilState, FakeTerminal, KeySeq, MemProcesses, TerminalEditor,
    EDIT_CLIENT_LIMIT, EDIT_REQUEST_LIMIT, ZSH_SHIM,
};

const WAIT: Duration = Duration::from_secs(10);

fn dir(name: &str) -> PathBuf {
    // Short: a socket's path is at most 104 bytes on macOS.
    let dir = std::env::temp_dir().join(format!("edom-es-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An editor with evil, a fake shell, and the server listening in `dir`.
fn editor(dir: &Path) -> (Editor, Receiver<()>, Arc<MemProcesses>, PathBuf) {
    let mut ed = Editor::new();
    ed.set_evil(true);
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let processes = Arc::new(MemProcesses::new());
    processes.pty_program("fake-sh", |_| FakeTerminal::shell("$ "));
    ed.set_process_runner(processes.clone());
    ed.set_terminal_shell("fake-sh");
    let socket = dir.join("s");
    ed.start_edit_server(&socket).unwrap();
    ed.set_terminal_editor(Some(TerminalEditor {
        client: PathBuf::from("/opt/edom/edom-edit"),
        socket: socket.clone(),
        zsh_shim: Some(dir.join("zsh")),
    }));
    (ed, woken, processes, socket)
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

/// The token beside `socket` (SEC-0111).
fn token(socket: &Path) -> String {
    edom_core::read_edit_server_token(socket).expect("the server's token")
}

/// `request` (a JSON object on one line) with the server's token, unless it has one.
fn with_token(socket: &Path, request: &str) -> String {
    if request.contains("\"token\"") || !request.starts_with('{') {
        return request.to_owned();
    }
    format!("{{\"token\":{:?},{}", token(socket), &request[1..])
}

/// A client on a thread: sends `request` with the server's token, and returns what it was
/// answered.
fn client(socket: &Path, request: String) -> std::thread::JoinHandle<String> {
    raw_client(socket, with_token(socket, &request))
}

/// A client that sends `request` as it is.
fn raw_client(socket: &Path, request: String) -> std::thread::JoinHandle<String> {
    // Connected here, before the thread: clients made one after another reach the server
    // in that order (the listener's queue is first come, first served).
    let mut stream = UnixStream::connect(socket).unwrap();
    std::thread::spawn(move || {
        // A server that refuses a client answers and closes without reading: the write
        // can then fail (the peer is gone) while the answer is there to be read.
        let _ = stream.write_all(request.as_bytes());
        let mut answer = String::new();
        let _ = BufReader::new(stream).read_line(&mut answer);
        answer
    })
}

fn request(file: &Path, terminal: u64) -> String {
    format!(
        "{{\"files\":[{{\"path\":{:?},\"line\":2}}],\"terminal\":{terminal}}}\n",
        file.to_str().unwrap()
    )
}

/// The same, without a line.
fn request_at_start(file: &Path) -> String {
    format!(
        "{{\"files\":[{{\"path\":{:?}}}],\"terminal\":1}}\n",
        file.to_str().unwrap()
    )
}

/// A terminal in the left window and another buffer in the right one.
fn terminal_on_the_left(ed: &mut Editor, woken: &Receiver<()>) -> BufferId {
    let scratch = ed.current_buffer();
    ed.run_command("terminal", None);
    let term = ed.current_buffer();
    assert!(until(ed, woken, |ed| ed
        .buffer(term)
        .unwrap()
        .text()
        .starts_with('$')));
    key(ed, "C-c C-v");
    key(ed, "ESC");
    ed.switch_to_buffer(scratch).unwrap();
    assert_ne!(ed.current_buffer(), term);
    term
}

fn visiting(ed: &Editor, file: &Path) -> Option<BufferId> {
    ed.find_file_buffer(file)
}

#[test]
// spec: platform/remote-control#R74
// spec: platform/terminals#R12, platform/terminals#R13, platform/terminals#R14, platform/terminals#R155, platform/terminals#R156
fn terminals_are_given_the_client_as_editor() {
    let dir = dir("env");
    let (mut ed, _woken, processes, socket) = editor(&dir);
    ed.run_command("terminal", None);
    ed.open_terminal(None, Some("two")).unwrap();
    let spawned = processes.spawned();
    let env = |i: usize, name: &str| {
        spawned[i]
            .env
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    for name in ["EDITOR", "VISUAL", "EDOM_EDITOR"] {
        assert_eq!(
            env(0, name).as_deref(),
            Some("/opt/edom/edom-edit"),
            "{name}"
        );
    }
    assert_eq!(
        env(0, "EDOM_EDIT_SOCKET"),
        socket.to_str().map(str::to_owned)
    );
    assert_eq!(
        env(0, "EDOM_EDIT_TOKEN").as_deref(),
        ed.edit_server_token(),
        "the token, for edom-edit"
    );
    assert_eq!(env(0, "EDOM_EDIT_TOKEN"), Some(token(&socket)));
    assert_eq!(env(0, "EDOM_TERMINAL").as_deref(), Some("1"));
    assert_eq!(env(1, "EDOM_TERMINAL").as_deref(), Some("2"));
    // The shell is not zsh: no shim.
    assert_eq!(env(0, "ZDOTDIR"), None);
    // A zsh is started with ZDOTDIR at the shim.
    processes.pty_program("/bin/zsh", |_| FakeTerminal::shell("% "));
    ed.set_terminal_shell("/bin/zsh");
    ed.open_terminal(None, Some("zsh")).unwrap();
    let spawned = processes.spawned();
    let zdotdir = spawned[2].env.iter().find(|(n, _)| n == "ZDOTDIR");
    assert_eq!(
        zdotdir.map(|(_, v)| PathBuf::from(v)),
        Some(dir.join("zsh"))
    );
    let shim = dir.join("zsh/.zshenv");
    let written = || std::fs::read_to_string(&shim).ok();
    assert_eq!(
        written().as_deref(),
        Some(ZSH_SHIM[0].1),
        "the shim is there"
    );
    // A shim that has gone (macOS clears old files under $TMPDIR) is written again before
    // the next zsh starts, so that zsh still reads the user's startup files.
    std::fs::remove_file(&shim).unwrap();
    ed.open_terminal(None, Some("zsh again")).unwrap();
    assert_eq!(written().as_deref(), Some(ZSH_SHIM[0].1), "written again");
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/remote-control#R66, platform/remote-control#R67, platform/remote-control#R68
// spec: platform/remote-control#R69
#[test]
fn a_client_waits_until_its_buffer_is_finished_in_the_terminals_window() {
    let dir = dir("finish");
    let (mut ed, woken, _processes, socket) = editor(&dir);
    let term = terminal_on_the_left(&mut ed, &woken);
    let term_window = ed
        .windows()
        .into_iter()
        .find(|w| ed.window_buffer(*w) == Some(term))
        .unwrap();
    assert_ne!(ed.selected_window(), term_window);
    let file = dir.join("PROMPT.md");
    std::fs::write(&file, "first\nsecond\n").unwrap();

    let answer = client(&socket, request(&file, 1));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &file).is_some()));
    let buffer = visiting(&ed, &file).unwrap();
    // In the terminal's window, at line 2, in normal state.
    assert_eq!(ed.selected_window(), term_window);
    assert_eq!(ed.current_buffer(), buffer);
    assert!(ed.is_edit_client_buffer(buffer));
    ed.set_window_size(term_window, 20, 160).unwrap();
    assert_eq!(ed.window_margin(term_window), Some(0));
    assert_eq!(ed.evil_state(), Some(EvilState::Normal));
    let leaf = ed.buffer(buffer).unwrap();
    assert_eq!(leaf.line_of(ed.point()), 1);
    // The echo area names the file a program asked for (P-12).
    let said = ed.message().unwrap_or_default();
    assert!(
        said.starts_with("Editing ") && said.contains("PROMPT.md for a program"),
        "{said}"
    );
    // The client is still waiting.
    std::thread::sleep(Duration::from_millis(100));
    assert!(!answer.is_finished());
    let describe = ed.describe_key(&"C-c C-c".parse().unwrap()).unwrap();
    assert_eq!(describe.command, "server-edit");

    key(&mut ed, "A SPC m o r e ESC");
    key(&mut ed, "C-c C-c");
    assert_eq!(answer.join().unwrap().trim(), r#"{"ok":true}"#);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "first\nsecond more\n"
    );
    // The buffer is gone and the window shows the terminal again.
    assert!(ed.buffer(buffer).is_none());
    assert_eq!(ed.current_buffer(), term);
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/remote-control#R70, platform/remote-control#R72
#[test]
fn z_q_cancels_z_z_finishes_and_killing_the_buffer_finishes() {
    let dir = dir("cancel");
    let (mut ed, woken, _processes, socket) = editor(&dir);
    let term = terminal_on_the_left(&mut ed, &woken);
    let file = dir.join("msg");
    std::fs::write(&file, "one\n").unwrap();

    // Z Q: cancelled, nothing saved.
    let answer = client(&socket, request_at_start(&file));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &file).is_some()));
    key(&mut ed, "d d Z Q");
    let answer = answer.join().unwrap();
    assert!(answer.contains(r#""ok":false"#), "{answer}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
    assert_eq!(ed.current_buffer(), term);

    // Z Z: saved and done.
    let answer = client(&socket, request_at_start(&file));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &file).is_some()));
    key(&mut ed, "d d Z Z");
    assert_eq!(answer.join().unwrap().trim(), r#"{"ok":true}"#);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");

    // Killing the buffer: done, as emacsclient.
    let answer = client(&socket, request_at_start(&file));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &file).is_some()));
    let buffer = visiting(&ed, &file).unwrap();
    ed.remove_buffer(buffer).unwrap();
    assert_eq!(answer.join().unwrap().trim(), r#"{"ok":true}"#);

    // A buffer that already visited the file stays when it is finished.
    let mine = ed.open_file(&file).unwrap();
    let answer = client(&socket, request_at_start(&file));
    assert!(until(&mut ed, &woken, |ed| ed.is_edit_client_buffer(mine)));
    key(&mut ed, "C-c C-c");
    assert_eq!(answer.join().unwrap().trim(), r#"{"ok":true}"#);
    assert!(ed.buffer(mine).is_some());
    assert!(!ed.is_edit_client_buffer(mine));

    // A relative path or no files: refused at once.
    let answer = client(&socket, "{\"files\":[{\"path\":\"rel\"}]}\n".to_owned());
    assert!(answer.join().unwrap().contains("not absolute"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A second server on the same socket is refused while the first one listens.
/// Bounded (security plan P-12): a request over 64 KiB is refused unread, and so is a
/// client beyond the few that may wait at once.
// spec: platform/remote-control#R65
// spec: shell/app#R85
#[test]
fn a_long_request_and_one_client_too_many_are_refused() {
    let dir = dir("bounds");
    let (mut ed, woken, _processes, socket) = editor(&dir);
    let long = format!(
        "{{\"files\":[{{\"path\":\"/{}\"}}]}}\n",
        "a".repeat(EDIT_REQUEST_LIMIT)
    );
    let answer = client(&socket, long).join().unwrap();
    assert!(answer.contains("longer than 64 KiB"), "{answer}");

    let file = dir.join("waits.txt");
    std::fs::write(&file, "x\n").unwrap();
    let pending: Vec<_> = (0..EDIT_CLIENT_LIMIT)
        .map(|_| client(&socket, request_at_start(&file)))
        .collect();
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &file).is_some()));
    // Connected after all of them, so the server has counted them first.
    let refused = client(&socket, request_at_start(&file)).join().unwrap();
    assert!(refused.contains("clients are waiting already"), "{refused}");
    // The ones let in still wait for their buffer; they end with the test.
    assert!(pending.iter().all(|c| !c.is_finished()));
    let _ = std::fs::remove_dir_all(&dir);
}

// spec: platform/remote-control#R4, platform/remote-control#R64
#[test]
fn a_socket_in_use_is_refused() {
    let dir = dir("inuse");
    let (_ed, _woken, _processes, socket) = editor(&dir);
    let mut other = Editor::new();
    let error = other.start_edit_server(&socket).unwrap_err();
    assert!(error.message.contains("in use"), "{error:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a real login zsh says `EDITOR`, `VISUAL` and `ZDOTDIR` are, started as edom starts
/// it (`zsh -l`, interactive), with `home` as `HOME` and `env` added.
fn zsh_says(home: &Path, env: &[(&str, &str)]) -> String {
    let mut command = std::process::Command::new("/bin/zsh");
    command
        .args([
            "-l",
            "-i",
            "-c",
            r#"print -r -- "E=$EDITOR V=$VISUAL Z=${ZDOTDIR-unset}""#,
        ])
        .env("HOME", home)
        .env_remove("ZDOTDIR")
        .env_remove("__HM_SESS_VARS_SOURCED")
        .env_remove("__HM_ZSH_SESS_VARS_SOURCED")
        .stdin(std::process::Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let out = command.output().expect("zsh runs");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .rfind(|line| line.starts_with("E="))
        .unwrap_or("")
        .to_owned()
}

/// [`zsh_says`] for an interactive login zsh on a pty, as a terminal starts it: what it
/// prints for a command typed at its first prompt.
fn zsh_on_a_terminal_says(home: &Path, env: &[(&str, &str)]) -> String {
    let out = zsh_on_a_terminal(
        home,
        env,
        b"print -r -- \"E=$EDITOR V=$VISUAL Z=${ZDOTDIR-unset}\"; exit\n",
    );
    out.lines()
        .map(|line| line.trim_end_matches('\r'))
        .rfind(|line| line.starts_with("E="))
        .unwrap_or("")
        .to_owned()
}

/// Everything an interactive login zsh on a pty writes while it runs `input` typed at its
/// first prompt.
fn zsh_on_a_terminal(home: &Path, env: &[(&str, &str)], input: &[u8]) -> String {
    use std::io::Read;
    let mut command = std::process::Command::new("/bin/zsh");
    command
        .arg("-l")
        .env("HOME", home)
        .env("TERM", "dumb")
        .env("PS1", "> ")
        .env_remove("ZDOTDIR")
        .env_remove("__HM_SESS_VARS_SOURCED")
        .env_remove("__HM_ZSH_SESS_VARS_SOURCED");
    for (name, value) in env {
        command.env(name, value);
    }
    let mut pty =
        edom_terminal::Pty::spawn(command, edom_terminal::PtySize::cells(200, 24)).unwrap();
    let mut reader = pty.reader().unwrap();
    let (sender, received) = channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || sender.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    pty.write_all(input).unwrap();
    let mut out = Vec::new();
    let started = Instant::now();
    while started.elapsed() < WAIT {
        match received.recv_timeout(Duration::from_millis(100)) {
            Ok(bytes) => out.extend(bytes),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    let _ = pty.kill();
    let _ = pty.wait();
    String::from_utf8_lossy(&out).into_owned()
}

/// An interactive zsh started through the shim reports its directory (OSC 7) at its prompt
/// and after `cd`, the path percent-encoded, so a terminal's directory follows the shell.
// spec: platform/terminals#R39
#[test]
fn the_zsh_shim_reports_the_directory_after_cd() {
    if !Path::new("/bin/zsh").exists() {
        edom_test_support::skip("zsh", "no /bin/zsh");
        return;
    }
    let dir = dir("zsh-osc7");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let away = dir.join("a b");
    std::fs::create_dir_all(&away).unwrap();
    let shim = dir.join("shim");
    std::fs::create_dir_all(&shim).unwrap();
    for (name, text) in ZSH_SHIM {
        std::fs::write(shim.join(name), text).unwrap();
    }
    let away_path = std::fs::canonicalize(&away).unwrap();
    let input = format!("cd '{}'; print done; exit\n", away_path.display());
    let out = zsh_on_a_terminal(
        &home,
        &[("ZDOTDIR", shim.to_str().unwrap())],
        input.as_bytes(),
    );
    let encoded = away_path.display().to_string().replace(' ', "%20");
    assert!(
        out.contains("\x1b]7;file://") && out.contains(&format!("{encoded}\x07")),
        "{out:?}"
    );
}

/// TERM-0025: the owner's zsh sets `EDITOR` in its startup files (home-manager's session
/// variables in `.zshenv`; `.zshrc` sets it again inside Emacs). An inherited `EDITOR` loses;
/// with `ZDOTDIR` at the shim it wins, and `ZDOTDIR` is as it was once zsh has started.
// spec: platform/remote-control#R74
// spec: platform/terminals#R156
#[test]
fn the_zsh_shim_keeps_editor_past_the_users_startup_files() {
    if !Path::new("/bin/zsh").exists() {
        edom_test_support::skip("zsh", "no /bin/zsh");
        return;
    }
    let dir = dir("zsh");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // As home-manager writes them.
    std::fs::write(
        home.join(".zshenv"),
        "if [ -z \"${__HM_SESS_VARS_SOURCED-}\" ]; then\n  export __HM_SESS_VARS_SOURCED=1\n  \
         export EDITOR=\"emacsclient -t -a ''\" VISUAL=\"emacsclient -t -a ''\"\nfi\n",
    )
    .unwrap();
    std::fs::write(home.join(".zprofile"), "export ZPROFILE_RAN=1\n").unwrap();
    std::fs::write(
        home.join(".zshrc"),
        "if [[ -n \"$INSIDE_EMACS\" ]]; then export EDITOR=emacsclient VISUAL=emacsclient; fi\n\
         export ZSHRC_SAW_ZDOTDIR=${ZDOTDIR-unset}\n",
    )
    .unwrap();
    let shim = dir.join("shim");
    std::fs::create_dir_all(&shim).unwrap();
    for (name, text) in ZSH_SHIM {
        std::fs::write(shim.join(name), text).unwrap();
    }
    let client = "/opt/edom/edom-edit";
    let inherited = [
        ("EDITOR", client),
        ("VISUAL", client),
        ("EDOM_EDITOR", client),
    ];

    // Without the shim the user's files win.
    let said = zsh_says(&home, &inherited);
    assert_eq!(
        said,
        "E=emacsclient -t -a '' V=emacsclient -t -a '' Z=unset"
    );
    // With it, edom's client, and ZDOTDIR unset again as it was.
    let shim_dir = shim.to_str().unwrap();
    let mut with_shim = inherited.to_vec();
    with_shim.push(("ZDOTDIR", shim_dir));
    let said = zsh_says(&home, &with_shim);
    assert_eq!(said, format!("E={client} V={client} Z=unset"));
    // When .zshrc sets it (inside Emacs), it holds until the first prompt, before which
    // the shim sets it again: `-c` has no prompt, a shell on a terminal has.
    let mut inside_emacs = with_shim.clone();
    inside_emacs.push(("INSIDE_EMACS", "1"));
    let said = zsh_says(&home, &inside_emacs);
    assert_eq!(said, "E=emacsclient V=emacsclient Z=unset");
    assert_eq!(
        zsh_on_a_terminal_says(&home, &inside_emacs),
        format!("E={client} V={client} Z=unset")
    );
    // The user's files all ran, .zshrc with ZDOTDIR as the user has it (unset).
    let mut command = std::process::Command::new("/bin/zsh");
    let out = command
        .args([
            "-l",
            "-i",
            "-c",
            r#"print -r -- "P=$ZPROFILE_RAN R=$ZSHRC_SAW_ZDOTDIR""#,
        ])
        .env("HOME", &home)
        .envs(with_shim.iter().copied())
        .env_remove("__HM_SESS_VARS_SOURCED")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.lines().any(|l| l == "P=1 R=unset"), "{text}");
    // A user's own ZDOTDIR is kept and its files read.
    let own = dir.join("own");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(".zshenv"), "export EDITOR=vi OWN_RAN=1\n").unwrap();
    let mut with_own = with_shim.clone();
    with_own.push(("EDOM_USER_ZDOTDIR", own.to_str().unwrap()));
    let said = zsh_says(&home, &with_own);
    assert_eq!(said, format!("E={client} V={client} Z={}", own.display()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another launch of edom hands its files to the running one (decision 0036): they are
/// opened as find-file opens them, the answer comes at once, and the front end is asked to
/// bring the window forward. Only absolute paths and http(s) URLs are taken.
// spec: platform/remote-control#R73, shell/app#R26
#[test]
fn another_launch_forwards_its_files_and_asks_to_come_forward() {
    let dir = dir("fwd");
    let (mut ed, woken, _, socket) = editor(&dir);
    let file = dir.join("forwarded.txt");
    std::fs::write(&file, "from the second launch\n").unwrap();
    assert!(!ed.take_raise_request());

    let request = edom_core::Forwarded {
        files: vec![file.clone()],
        urls: Vec::new(),
        ..Default::default()
    };
    let sent = std::thread::spawn({
        let socket = socket.clone();
        move || edom_core::forward_to_running(&socket, &request)
    });
    assert!(until(&mut ed, &woken, |ed| ed.text()
        == "from the second launch\n"));
    assert_eq!(sent.join().unwrap(), Ok(()));
    assert_eq!(ed.buffer_file(ed.current_buffer()), Some(file.as_path()));
    assert!(
        !ed.is_edit_client_buffer(ed.current_buffer()),
        "nobody waits for it"
    );
    assert!(ed.take_raise_request());
    assert!(!ed.take_raise_request(), "asked once");
    assert_eq!(
        ed.message(),
        Some("Opened 1 item for another launch of edom")
    );

    // Nothing to open: only come forward.
    let empty = edom_core::Forwarded::default();
    assert_eq!(edom_core::forward_to_running(&socket, &empty), Ok(()));
    let started = Instant::now();
    loop {
        ed.poll_background();
        if ed.take_raise_request() {
            break;
        }
        assert!(started.elapsed() < WAIT, "the request arrives");
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }

    // Refused: a relative path, URLs of other schemes.
    for bad in [
        r#"{"open": {"files": ["relative.txt"]}}"#,
        r#"{"open": {"urls": ["file:///etc/passwd"]}}"#,
        r#"{"open": {"urls": ["javascript:alert(1)"]}}"#,
    ] {
        let answer = client(&socket, format!("{bad}\n")).join().unwrap();
        assert!(answer.contains("\"ok\":false"), "{bad}: {answer}");
    }
    ed.poll_background();
    assert!(!ed.take_raise_request());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `edom-shell --new-frame` (WIN-0019): the running edom opens another frame, which gets
/// the keyboard, and opens what was asked for there.
// spec: platform/remote-control#R73, shell/app#R25
#[test]
fn another_launch_can_ask_for_a_frame() {
    let dir = dir("frame");
    let (mut ed, woken, _, socket) = editor(&dir);
    let file = dir.join("in-frame.txt");
    std::fs::write(&file, "in the new frame\n").unwrap();
    assert_eq!(ed.frames().len(), 1);
    let first = ed.focused_frame();

    let request = edom_core::Forwarded {
        files: vec![file.clone()],
        frame: true,
        ..Default::default()
    };
    assert!(request.to_request_line("t").contains("\"frame\":true"));
    let sent = std::thread::spawn({
        let socket = socket.clone();
        move || edom_core::forward_to_running(&socket, &request)
    });
    assert!(until(&mut ed, &woken, |ed| ed.frames().len() == 2
        && ed.text() == "in the new frame\n"));
    assert_eq!(sent.join().unwrap(), Ok(()));
    assert_ne!(ed.focused_frame(), first, "the new frame has the keyboard");
    assert!(ed.take_raise_request());

    // Without the flag no frame is made; a frame that is not a boolean is refused.
    assert!(!edom_core::Forwarded::default()
        .to_request_line("t")
        .contains("frame"));
    let answer = client(&socket, "{\"open\": {\"frame\": 1}}\n".to_owned())
        .join()
        .unwrap();
    assert!(answer.contains("\"ok\":false"), "{answer}");
    ed.poll_background();
    assert_eq!(ed.frames().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A request that came before the front end set its waker (it does once its event loop
/// exists, after the server started) wakes the editor as soon as there is a waker.
// spec: platform/remote-control#R73
#[test]
fn a_request_before_the_waker_wakes_the_editor_when_it_is_set() {
    let dir = dir("early");
    let mut ed = Editor::new();
    let socket = dir.join("s");
    ed.start_edit_server(&socket).unwrap();
    let file = dir.join("early.txt");
    std::fs::write(&file, "early\n").unwrap();
    let request = edom_core::Forwarded {
        files: vec![file],
        urls: Vec::new(),
        ..Default::default()
    };
    assert_eq!(edom_core::forward_to_running(&socket, &request), Ok(()));
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    assert!(woken.recv_timeout(WAIT).is_ok(), "woken for the request");
    ed.poll_background();
    assert_eq!(ed.text(), "early\n");
    assert!(ed.take_raise_request());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Open `name` (with `text`) for a client and return its buffer, the client left waiting.
fn opened_for_a_client(
    ed: &mut Editor,
    woken: &Receiver<()>,
    socket: &Path,
    dir: &Path,
    name: &str,
    text: &str,
) -> (BufferId, std::thread::JoinHandle<String>) {
    let file = dir.join(name);
    std::fs::write(&file, text).unwrap();
    let answer = client(socket, request_at_start(&file));
    assert!(until(ed, woken, |ed| visiting(ed, &file).is_some()));
    (visiting(ed, &file).unwrap(), answer)
}

// spec: platform/remote-control#R71
#[test]
fn prose_for_a_client_is_markdown_with_the_owners_input_method_and_auto_fill() {
    use edom_core::{edom_syntax::Language, InputMethod};
    let dir = dir("modes");
    let (mut ed, woken, _processes, socket) = editor(&dir);
    // The owner names the method (decision 0152): his is the agda package's, here the TeX
    // method stands in.
    ed.set_setting(
        "edit-server-input-method",
        edom_core::Value::Str("TeX".into()),
    )
    .unwrap();
    // Claude Code's C-g writes its prompt to `claude-prompt-<id>.md` in the temporary
    // directory; a name with no extension, or one edom does not know, is prose too.
    for name in ["claude-prompt-0b1c.md", "PROMPT", "notes.prompt"] {
        let (buffer, answer) = opened_for_a_client(&mut ed, &woken, &socket, &dir, name, "Hello\n");
        assert_eq!(
            ed.buffer_language(buffer),
            Some(Language::Markdown),
            "{name}"
        );
        assert_eq!(ed.input_method_of(buffer), Some(InputMethod::TEX), "{name}");
        assert!(ed.auto_fill(buffer), "{name}");
        key(&mut ed, "C-c C-c");
        assert_eq!(answer.join().unwrap().trim(), r#"{"ok":true}"#);
    }
    // A commit message gets the input method, in Markdown since edom gives it no mode.
    let (commit, answer) = opened_for_a_client(
        &mut ed,
        &woken,
        &socket,
        &dir,
        "COMMIT_EDITMSG",
        "\n# Please enter the commit message\n",
    );
    assert_eq!(ed.buffer_language(commit), Some(Language::Markdown));
    assert_eq!(ed.input_method_of(commit), Some(InputMethod::TEX));
    key(&mut ed, "C-c C-c");
    answer.join().unwrap();
    // Code keeps its language and gets no input method.
    let (code, answer) =
        opened_for_a_client(&mut ed, &woken, &socket, &dir, "main.rs", "fn main() {}\n");
    assert_eq!(ed.buffer_language(code), Some(Language::Rust));
    assert_eq!(ed.input_method_of(code), None);
    assert!(!ed.auto_fill(code));
    key(&mut ed, "C-c C-c");
    answer.join().unwrap();
    // A file opened the ordinary way is left as its name says.
    let plain = dir.join("PLAIN");
    std::fs::write(&plain, "x\n").unwrap();
    let buffer = ed.open_file(&plain).unwrap();
    assert_eq!(ed.buffer_language(buffer), None);
    assert_eq!(ed.input_method_of(buffer), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The edit server wants its token (SEC-0111): written beside the socket for this user only
/// and new each start; a request without it, or with another, is refused and opens nothing.
// spec: platform/remote-control#R64, platform/remote-control#R67, platform/remote-control#R68
// spec: platform/remote-control#R69
#[test]
// spec: platform/remote-control#R66
// spec: shell/app#R85
fn a_request_without_the_token_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = dir("token");
    let (mut ed, _woken, _, socket) = editor(&dir);
    let file = dir.join("t.txt");
    std::fs::write(&file, "t\n").unwrap();
    let kept = edom_core::edit_server_token_file(&socket);
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(Some(token(&socket).as_str()), ed.edit_server_token());
    for request in [
        request_at_start(&file),
        format!("{{\"token\":\"00\",{}", &request_at_start(&file)[1..]),
        format!(
            "{{\"open\":{{\"files\":[{:?}]}}}}\n",
            file.to_str().unwrap()
        ),
    ] {
        let answer = raw_client(&socket, request).join().unwrap();
        assert!(answer.contains("refused: no token"), "{answer}");
    }
    ed.poll_background();
    assert!(visiting(&ed, &file).is_none());
    assert!(!ed.take_raise_request());
    // Another start, another token.
    let first = token(&socket);
    drop(ed);
    let _ = std::fs::remove_file(&socket);
    let (_again, _, _, socket) = editor(&dir);
    assert_ne!(token(&socket), first);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the edit server opens is held as remote control's `open` holds (SEC-0104,
/// SEC-0111): a program in a terminal, or another process of the owner's with the token,
/// runs no project code through it until the owner acts in edom. Then the buffer is his.
#[test]
// spec: platform/remote-control#R77
fn what_the_edit_server_opens_is_held_until_the_owner_acts() {
    let dir = dir("held");
    let (mut ed, woken, processes, socket) = editor(&dir);
    ed.trust_directory(&dir, false).unwrap();
    processes.piped_program("builder", |_| edom_core::FakePiped::cat());
    let project = dir.clone();
    let builds = move || edom_core::ProcessCommand::new("builder").runs_code_from(&project);
    let lsp = edom_core::Principal::Core("lsp");
    // Another launch's file.
    let forwarded = dir.join("forwarded.rs");
    std::fs::write(&forwarded, "fn main() {}\n").unwrap();
    let request = edom_core::Forwarded {
        files: vec![forwarded.clone()],
        ..Default::default()
    };
    assert_eq!(edom_core::forward_to_running(&socket, &request), Ok(()));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &forwarded).is_some()));
    let buffer = visiting(&ed, &forwarded).unwrap();
    assert!(ed.remote_control_holds(buffer), "held");
    let refused = ed.start_process(&builds(), &lsp).unwrap_err();
    assert!(
        refused.message.contains("waits for your next command"),
        "{refused:?}"
    );
    // The owner acts in it: his now.
    key(&mut ed, "j");
    assert!(!ed.remote_control_holds(buffer));

    // A program's file to edit.
    let edited = dir.join("edited.rs");
    std::fs::write(&edited, "fn main() {}\n").unwrap();
    let answer = client(&socket, request_at_start(&edited));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &edited).is_some()));
    let buffer = visiting(&ed, &edited).unwrap();
    assert!(ed.remote_control_holds(buffer), "held");
    let refused = ed.start_process(&builds(), &lsp).unwrap_err();
    assert!(
        refused.message.contains("waits for your next command"),
        "{refused:?}"
    );
    key(&mut ed, "Z Z");
    assert!(answer.join().unwrap().contains("\"ok\":true"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A forwarded launch's URL is opened by a command, which is not the owner's act: the
/// file it forwarded with it stays held.
// spec: platform/remote-control#R98
#[test]
fn a_url_in_a_forwarded_launch_does_not_end_the_hold() {
    let dir = dir("held-url");
    let (mut ed, woken, processes, socket) = editor(&dir);
    ed.trust_directory(&dir, false).unwrap();
    processes.piped_program("builder", |_| edom_core::FakePiped::cat());
    let project = dir.clone();
    let builds = edom_core::ProcessCommand::new("builder").runs_code_from(&project);
    let forwarded = dir.join("forwarded.rs");
    std::fs::write(&forwarded, "fn main() {}\n").unwrap();
    let request = edom_core::Forwarded {
        files: vec![forwarded.clone()],
        urls: vec!["https://example.invalid/".to_owned()],
        ..Default::default()
    };
    assert_eq!(edom_core::forward_to_running(&socket, &request), Ok(()));
    assert!(until(&mut ed, &woken, |ed| visiting(ed, &forwarded).is_some()));
    let buffer = visiting(&ed, &forwarded).unwrap();
    assert!(ed.remote_control_holds(buffer), "held");
    let refused = ed
        .start_process(&builds, &edom_core::Principal::Core("lsp"))
        .unwrap_err();
    assert!(
        refused.message.contains("waits for your next command"),
        "{refused:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An edit request or a forwarded launch names at most 64 items; more is refused whole.
// spec: platform/remote-control#R107
#[test]
fn a_request_of_more_than_64_items_is_refused() {
    let dir = dir("items");
    let (mut ed, _woken, _, socket) = editor(&dir);
    let files: Vec<String> = (0..65)
        .map(|n| format!("\"{}\"", dir.join(format!("f{n}.txt")).display()))
        .collect();
    let open = format!("{{\"open\": {{\"files\": [{}]}}}}\n", files.join(","));
    let answer = client(&socket, open).join().unwrap();
    assert!(answer.contains("\"ok\":false"), "{answer}");
    assert!(answer.contains("more than 64"), "{answer}");
    let edit: Vec<String> = (0..65)
        .map(|n| {
            format!(
                "{{\"path\": \"{}\"}}",
                dir.join(format!("f{n}.txt")).display()
            )
        })
        .collect();
    let edit = format!("{{\"files\": [{}]}}\n", edit.join(","));
    let answer = client(&socket, edit).join().unwrap();
    assert!(answer.contains("\"ok\":false"), "{answer}");
    assert!(answer.contains("more than 64"), "{answer}");
    ed.poll_background();
    assert!(!ed.take_raise_request());
    let _ = std::fs::remove_dir_all(&dir);
}
