//! A stand-in for `racket lisp/runtime/main.rkt`, used to test the host's child-process path
//! (and usable by the bench to measure the host without Racket). Point `HostConfig::racket` at
//! this binary. It takes the runtime's command line:
//!
//! ```text
//! edom-fake-runtime <main.rkt> --socket <path> [--init <directive>]...
//! ```
//!
//! With no directive it connects and serves `upcase-word-at-point` on `C-c u` and `upcase-two-words`,
//! which is built on `run-command`, on `C-c U` (`edom_lisp_host::testing::run_reference`),
//! and registers `fake-runtime-info`, whose doc
//! string reports the arguments and environment it was started with. Directives:
//!
//! - `pidfile:<path>`: write the process id to `<path>` first.
//! - `mode:exit`: exit with status 3 without connecting.
//! - `mode:stall`: never connect.
//! - `mode:mute`: connect and say nothing.
//! - `mode:bad-version`: send `hello` with protocol 999.

use std::path::PathBuf;
use std::process::ExitCode;

use edom_core::Effect;
use edom_lisp_host::testing::{self, FakePeer, PeerError};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut socket = None;
    let mut mode = String::from("serve");
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--socket" => socket = rest.next().map(PathBuf::from),
            "--init" => {
                let directive = rest.next().map(String::as_str).unwrap_or_default();
                if let Some(path) = directive.strip_prefix("pidfile:") {
                    // Written beside it and renamed into place, so that a test waiting for
                    // the file to exist never reads it half written.
                    let partial = format!("{path}.partial");
                    let written = std::fs::write(&partial, std::process::id().to_string())
                        .and_then(|()| std::fs::rename(&partial, path));
                    if let Err(error) = written {
                        eprintln!("fake runtime: cannot write {path}: {error}");
                        return ExitCode::from(2);
                    }
                } else if let Some(name) = directive.strip_prefix("mode:") {
                    name.clone_into(&mut mode);
                }
            }
            _ => {}
        }
    }
    println!("fake runtime starting in mode {mode}");
    match mode.as_str() {
        "exit" => return ExitCode::from(3),
        "stall" => loop {
            std::thread::park();
        },
        _ => {}
    }
    let Some(socket) = socket else {
        eprintln!("fake runtime: --socket is required");
        return ExitCode::from(2);
    };
    let peer = match FakePeer::connect(&socket) {
        Ok(peer) => peer,
        Err(error) => {
            eprintln!(
                "fake runtime: cannot connect to {}: {error}",
                socket.display()
            );
            return ExitCode::from(2);
        }
    };
    match run(peer, &mode, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake runtime: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(mut peer: FakePeer, mode: &str, args: &[String]) -> Result<(), PeerError> {
    match mode {
        "mute" => {
            peer.wait_closed();
            Ok(())
        }
        "bad-version" => {
            peer.hello(999)?;
            peer.wait_closed();
            Ok(())
        }
        _ => {
            // Its requests are the default init's, as the real runtime's are while it
            // loads it: the owner's code (spec/security/principals.md#R57).
            peer.as_package(Some(edom_lisp_host::DEFAULT_INIT));
            peer.handshake()?;
            testing::register_upcase(&mut peer)?;
            testing::register_upcase_two(&mut peer)?;
            let env = |name: &str| std::env::var(name).unwrap_or_default();
            let info = format!(
                "PLTCOLLECTS={}\nEDOM_ROOT={}\nargs={}",
                env("PLTCOLLECTS"),
                env("EDOM_ROOT"),
                args.join(" ")
            );
            peer.define_command(
                "fake-runtime-info",
                Effect::Pure,
                &info,
                "lisp-host/src/bin/edom-fake-runtime.rs",
                1,
            )?
            .map_err(PeerError::Rejected)?;
            peer.ready()?;
            testing::serve_invokes(peer)
        }
    }
}
