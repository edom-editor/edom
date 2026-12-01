//! `edom-ptyd`: the daemon of edom's terminal sessions (docs/design/decisions/terminal.md,
//! TERM-0026 to TERM-0033). It owns the programs' ptys and a libghostty terminal for
//! each, so that they keep running when edom quits or crashes; edom attaches to them
//! again. edom starts it when it first needs it; it exits on its own once no session
//! runs and nobody is connected.
//!
//! ```text
//! edom-ptyd [--dir DIR] [--idle-exit SECONDS]   serve (until idle, or asked to stop)
//! edom-ptyd [--dir DIR] --stdio                 carry one connection over standard
//!                                               input and output, starting the daemon
//!                                               if none runs
//! edom-ptyd [--dir DIR] --mux                   carry many, multiplexed (what edom runs
//!                                               through ssh, TERM-0035)
//! edom-ptyd --version
//! ```
//!
//! `DIR` is `~/Library/Application Support/edom/ptyd` on macOS and
//! `~/.local/state/edom/ptyd` elsewhere unless given.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use edom_terminal::ptyd::{self, Client, Server, ServerOptions, StartError};

const USAGE: &str =
    "usage: edom-ptyd [--dir DIR] [--idle-exit SECONDS | --stdio | --mux[=VERSION]] | --version";

fn main() -> ExitCode {
    // Each session is a pty and a connection or two (spec/platform/processes.md#R78).
    let _ = edom_terminal::raise_open_file_limit();
    let mut dir: Option<PathBuf> = None;
    let mut idle_exit = Some(ptyd::server::IDLE_EXIT);
    let mut stdio = false;
    let mut mux: Option<u16> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--dir") => match args.next() {
                Some(value) => dir = Some(value.into()),
                None => return usage(),
            },
            Some("--idle-exit") => {
                match args
                    .next()
                    .and_then(|v| v.to_str().and_then(|v| v.parse::<f64>().ok()))
                {
                    Some(secs) if secs.is_finite() && secs > 0.0 => {
                        idle_exit = Some(Duration::from_secs_f64(secs));
                    }
                    Some(_) => idle_exit = None,
                    None => return usage(),
                }
            }
            Some("--stdio") => stdio = true,
            // The editor says the highest mux version it reads (R133).
            Some(flag) if ptyd::mux::mux_version_asked(flag).is_some() => {
                mux = ptyd::mux::mux_version_asked(flag);
            }
            Some("--version") => {
                println!(
                    "edom-ptyd {} (protocol {})",
                    env!("CARGO_PKG_VERSION"),
                    ptyd::PROTOCOL_VERSION
                );
                return ExitCode::SUCCESS;
            }
            _ => return usage(),
        }
    }
    let Some(dir) = dir.or_else(ptyd::default_dir) else {
        eprintln!("edom-ptyd: no --dir and no HOME");
        return ExitCode::from(2);
    };
    if let Some(version) = mux {
        return mux_relay(&dir, idle_exit, version);
    }
    if stdio {
        return relay(&dir, idle_exit);
    }
    let mut options = ServerOptions::new(&dir);
    options.idle_exit = idle_exit;
    match Server::start(options) {
        Ok(server) => {
            server.wait();
            ExitCode::SUCCESS
        }
        // Started twice at once: the other one serves.
        Err(StartError::Running) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("edom-ptyd: {}: {error}", dir.display());
            ExitCode::FAILURE
        }
    }
}

/// Carry the channels of the edom at the other end of standard input and output, each to
/// a connection of its own to the daemon of `dir` (TERM-0035).
fn mux_relay(dir: &std::path::Path, idle_exit: Option<Duration>, version: u16) -> ExitCode {
    let daemon = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("edom-ptyd: {error}");
            return ExitCode::FAILURE;
        }
    };
    let input = Box::new(std::io::stdin());
    let output = Box::new(std::io::stdout());
    match ptyd::mux::relay(dir, &daemon, idle_exit, version, input, output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("edom-ptyd: {}: {error}", dir.display());
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Copy standard input to the daemon's socket and the socket to standard output, until
/// either ends: `ssh host edom-ptyd --stdio` reaches the host's daemon (TERM-0032).
fn relay(dir: &std::path::Path, idle_exit: Option<Duration>) -> ExitCode {
    let daemon = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("edom-ptyd: {error}");
            return ExitCode::FAILURE;
        }
    };
    // Make sure one runs, then open a connection of our own to carry.
    let client = match Client::connect_or_start(dir, &daemon, idle_exit) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("edom-ptyd: {}: {error}", dir.display());
            return ExitCode::FAILURE;
        }
    };
    // Checked as the client checks (R117) before the token goes to it (R139).
    let stream = match ptyd::connect_checked(dir) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("edom-ptyd: {error}");
            return ExitCode::FAILURE;
        }
    };
    drop(client);
    // The hello carried goes on with the daemon's token (SEC-0083).
    let token = match ptyd::read_token(dir) {
        Ok(token) => token,
        Err(error) => {
            eprintln!("edom-ptyd: {error}");
            return ExitCode::FAILURE;
        }
    };
    let Ok(mut to_daemon) = stream.try_clone() else {
        return ExitCode::FAILURE;
    };
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut buf = vec![0u8; 64 * 1024];
        let greeted = ptyd::wire::relay_hello(&mut input, &mut to_daemon, &token);
        loop {
            if !matches!(greeted, Ok(true)) {
                break;
            }
            match input.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to_daemon.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = to_daemon.shutdown(std::net::Shutdown::Write);
    });
    let mut from_daemon = stream;
    let mut output = std::io::stdout().lock();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match from_daemon.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if output.write_all(&buf[..n]).is_err() || output.flush().is_err() {
                    break;
                }
            }
        }
    }
    ExitCode::SUCCESS
}
