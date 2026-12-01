//! Links and files from other applications (WV-0057) through the real Apple event path: a
//! shell runs, and `osascript` (JavaScript for Automation, through its Objective-C bridge)
//! sends it a `GURL` event with a `javascript:` URL, which must be refused, and an `odoc`
//! event with a file, which must open.
//!
//! It opens a window, needs the window server, and macOS may ask once whether the terminal
//! may send Apple events (Automation). So it is ignored and not part of `just check`; run
//! it with `cargo test -p edom-shell --test all -- --ignored system_open::`. The window does not
//! take the keyboard, and it takes no instance lock (a scripted run), so it runs beside
//! the owner's edom; LaunchServices is not involved (the events go to the process by its
//! pid), so the owner's default browser is not touched.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Send an Apple event of `class`/`id` with direct object `direct` (a JavaScript
/// expression making a descriptor) to process `pid`, without waiting for a reply.
fn send_event(pid: u32, class: &str, id: &str, direct: &str) {
    let script = format!(
        r#"ObjC.import('Foundation');
        function code(s) {{ return ((s.charCodeAt(0) << 24) | (s.charCodeAt(1) << 16) | (s.charCodeAt(2) << 8) | s.charCodeAt(3)) >>> 0; }}
        const target = $.NSAppleEventDescriptor.descriptorWithProcessIdentifier({pid});
        const event = $.NSAppleEventDescriptor.appleEventWithEventClassEventIDTargetDescriptorReturnIDTransactionID(code('{class}'), code('{id}'), target, -1, 0);
        event.setParamDescriptorForKeyword({direct}, code('----'));
        const error = Ref();
        event.sendEventWithOptionsTimeoutError(1, 10, error);"#
    );
    let status = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .expect("osascript runs");
    assert!(status.success(), "osascript sent the event");
}

// spec: shell/app#R59
#[test]
#[ignore = "opens a window and sends Apple events; run by hand"]
fn apple_events_from_other_applications_are_refused_or_opened() {
    let dir = std::env::temp_dir().join(format!("edom-sysopen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file: PathBuf = dir.join("sent.txt");
    std::fs::write(&file, "from the finder\n").unwrap();
    let script = dir.join("script.txt");
    std::fs::write(
        &script,
        "wait 60000 message Refused to open for another application\n\
         wait 60000 title sent.txt\nexpect text from the finder\nprint message\nquit\n",
    )
    .unwrap();
    let mut shell = Command::new(env!("CARGO_BIN_EXE_edom-shell"))
        .args(["--no-lisp", "--no-activate", "--web-ephemeral", "--no-web"])
        .arg("--session-file")
        .arg(dir.join("session.sexp"))
        .arg("--script")
        .arg(&script)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the shell starts");
    // Let it launch; an event sent before is held for it by the system.
    std::thread::sleep(Duration::from_secs(5));
    let pid = shell.id();
    send_event(
        pid,
        "GURL",
        "GURL",
        "$.NSAppleEventDescriptor.descriptorWithString('javascript:alert(1)')",
    );
    let list = format!(
        "(function () {{ const l = $.NSAppleEventDescriptor.listDescriptor; \
         l.insertDescriptorAtIndex($.NSAppleEventDescriptor.descriptorWithFileURL($.NSURL.fileURLWithPath('{}')), 1); \
         return l; }})()",
        file.display()
    );
    send_event(pid, "aevt", "odoc", &list);
    let started = Instant::now();
    let status = loop {
        if let Ok(Some(status)) = shell.try_wait() {
            break Some(status);
        }
        if started.elapsed() > Duration::from_secs(120) {
            let _ = shell.kill();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let output = shell.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    let err = String::from_utf8_lossy(&output.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        status.is_some_and(|s| s.success()),
        "the script passes ({status:?}):\n{out}\n{err}"
    );
    assert!(
        out.contains("Opened 1 file for another application"),
        "{out}"
    );
}
