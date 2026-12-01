//! `edom-askpass PROMPT`: ssh's askpass helper for edom's connections to hosts
//! (spec/platform/remote-files.md R16, R17). ssh runs it, with `SSH_ASKPASS_REQUIRE=force`,
//! for each question it would ask on a terminal: an unknown host key, a password, a
//! passphrase, a one-time code. It hands the question to the edom that started that ssh,
//! over the socket and with the token that edom put in `EDOM_ASKPASS_SOCKET` and
//! `EDOM_ASKPASS_TOKEN`, and prints the owner's answer. It exits 1, printing nothing, when
//! the owner said no or left the question, or when the socket is not one of this user's in
//! a private directory.

use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;

/// The longest prompt sent (the editor takes no more).
const PROMPT_MAX: usize = 4096;
/// The longest answer read.
const ANSWER_MAX: u64 = 64 * 1024;

/// Whether `socket` is a socket of this user's in a directory only this user may enter.
fn private_socket(socket: &Path, uid: u32) -> bool {
    let Some(dir) = socket.parent() else {
        return false;
    };
    let dir_ok = std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.file_type().is_dir() && m.uid() == uid && m.mode() & 0o077 == 0);
    let socket_ok = std::fs::symlink_metadata(socket)
        .is_ok_and(|m| m.file_type().is_socket() && m.uid() == uid);
    dir_ok && socket_ok
}

fn main() -> ExitCode {
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let (Some(socket), Some(token)) = (
        std::env::var_os("EDOM_ASKPASS_SOCKET"),
        std::env::var("EDOM_ASKPASS_TOKEN").ok(),
    ) else {
        eprintln!("edom-askpass: not run by edom");
        return ExitCode::FAILURE;
    };
    let socket = Path::new(&socket);
    let uid = rustix::process::getuid().as_raw();
    if !private_socket(socket, uid) {
        eprintln!("edom-askpass: the socket is not private");
        return ExitCode::FAILURE;
    }
    let kind = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let kind: String = kind.chars().filter(|c| !c.is_control()).take(64).collect();
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return ExitCode::FAILURE;
    };
    let mut message = Vec::with_capacity(token.len() + kind.len() + prompt.len() + 2);
    message.extend_from_slice(token.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(kind.as_bytes());
    message.push(b'\n');
    let prompt = prompt.as_bytes();
    message.extend_from_slice(&prompt[..prompt.len().min(PROMPT_MAX)]);
    if stream.write_all(&message).is_err() {
        return ExitCode::FAILURE;
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut reply = Vec::new();
    if (&stream).take(ANSWER_MAX).read_to_end(&mut reply).is_err() {
        return ExitCode::FAILURE;
    }
    let Some(answer) = reply.strip_prefix(b"ok\n") else {
        return ExitCode::FAILURE;
    };
    let mut out = std::io::stdout().lock();
    let printed = out
        .write_all(answer)
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    // Kept nowhere longer than it takes to print it.
    reply.iter_mut().for_each(|b| *b = 0);
    match printed {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
