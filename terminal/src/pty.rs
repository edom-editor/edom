//! A program on a pseudo-terminal.
//!
//! This is the spike's stand-in for what the core's process choke point will offer
//! (docs/design/decisions/terminal.md, TERM-0003): it opens a pty pair, starts the program with
//! the slave side as its controlling terminal, and hands back the master side as a file to
//! read the program's output from and write keys to. The system calls go through rustix;
//! the only code that needs `unsafe` is the step between `fork` and `exec`, in `sys`.

use std::fs::File;
use std::io::{self, Write};
use std::process::{Child, Command, ExitStatus, Stdio};

use rustix::fs::{Mode, OFlags};
use rustix::io::{fcntl_setfd, FdFlags};
use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
use rustix::termios::{tcsetwinsize, Winsize};

use crate::sys::lead_session_on_stdin;

/// The size a program is told its terminal has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
    /// Size of the whole grid in pixels; zero if unknown.
    pub width_px: u16,
    pub height_px: u16,
}

impl PtySize {
    pub fn cells(cols: u16, rows: u16) -> PtySize {
        PtySize {
            cols,
            rows,
            width_px: 0,
            height_px: 0,
        }
    }

    fn winsize(self) -> Winsize {
        Winsize {
            ws_row: self.rows,
            ws_col: self.cols,
            ws_xpixel: self.width_px,
            ws_ypixel: self.height_px,
        }
    }
}

/// A running program and the master side of its terminal.
pub struct Pty {
    master: File,
    child: Child,
}

impl Pty {
    /// Start `command` on a new pseudo-terminal of `size`. The program becomes the leader
    /// of a new session with the terminal as its controlling terminal, so job control
    /// works and a resize reaches it as `SIGWINCH`. Its three standard streams are the
    /// terminal; whatever else `command` says (arguments, environment, directory) holds.
    pub fn spawn(mut command: Command, size: PtySize) -> io::Result<Pty> {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
        // The master must not leak into this or any other child.
        fcntl_setfd(&master, FdFlags::CLOEXEC)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let name = ptsname(&master, Vec::new())?;
        let slave = rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        tcsetwinsize(&slave, size.winsize())?;

        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        lead_session_on_stdin(&mut command);
        let child = command.spawn()?;
        // `command` still holds the slave descriptors. Drop them, or the master would
        // never read end-of-file after the program exits.
        drop(command);
        Ok(Pty {
            master: File::from(master),
            child,
        })
    }

    /// A second handle on the master side, for a thread that reads the program's output.
    /// A read returns 0 or fails with `EIO` once the program and everything it started
    /// have closed the terminal.
    pub fn reader(&self) -> io::Result<File> {
        self.master.try_clone()
    }

    /// Write to the program's input: keys, pasted text, the terminal's replies.
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.master.write_all(bytes)
    }

    /// Tell the program its terminal changed size. The kernel sends `SIGWINCH` to the
    /// foreground process group.
    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        Ok(tcsetwinsize(&self.master, size.winsize())?)
    }

    /// The program's process id.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Wait for the program to exit.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// The exit status if the program has exited.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
}

/// A signal for the program on a pty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
    Hangup,
    Kill,
}

impl Signal {
    pub(crate) fn raw(self) -> rustix::process::Signal {
        match self {
            Signal::Interrupt => rustix::process::Signal::INT,
            Signal::Terminate => rustix::process::Signal::TERM,
            Signal::Hangup => rustix::process::Signal::HUP,
            Signal::Kill => rustix::process::Signal::KILL,
        }
    }
}

/// The side of a program on a pty that is not its input and output: size, signals, and
/// how it ended. Shared between the thread that reads the output (which waits for the
/// end) and the one that owns the session.
pub struct PtyControl {
    master: File,
    child: std::sync::Mutex<Child>,
    pid: u32,
}

fn lock_child(child: &std::sync::Mutex<Child>) -> std::sync::MutexGuard<'_, Child> {
    child
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Pty {
    /// Split into a reader of the program's output, a writer to its input, and the rest.
    pub fn into_parts(self) -> io::Result<(File, File, PtyControl)> {
        let reader = self.master.try_clone()?;
        let writer = self.master.try_clone()?;
        let pid = self.child.id();
        Ok((
            reader,
            writer,
            PtyControl {
                master: self.master,
                child: std::sync::Mutex::new(self.child),
                pid,
            },
        ))
    }

    /// Send `signal` to the terminal's foreground process group: whatever the shell is
    /// running now, or the shell.
    pub fn signal(&self, signal: Signal) -> io::Result<()> {
        signal_foreground(&self.master, self.child.id(), signal)
    }
}

fn signal_foreground(master: &File, pid: u32, signal: Signal) -> io::Result<()> {
    let group = rustix::termios::tcgetpgrp(master)
        .ok()
        .or_else(|| rustix::process::Pid::from_raw(pid as i32));
    let Some(group) = group else {
        return Ok(());
    };
    Ok(rustix::process::kill_process_group(group, signal.raw())?)
}

/// The program in a terminal's foreground: the leader of its foreground process group
/// (`tcgetpgrp` on the master side), which for a job a shell started is the job's first
/// program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreground {
    pub pid: u32,
    /// The kernel's name for it: the file it executed, as `ps -c` shows it.
    pub name: String,
    /// The last part of the path of its executable, when that could be read.
    pub file: Option<String>,
}

impl Foreground {
    /// Whether the program is called `name`, by the kernel's name or its executable's.
    pub fn is(&self, name: &str) -> bool {
        self.name == name || self.file.as_deref() == Some(name)
    }
}

/// Whether the program reads a secret now: the terminal's echo is off with canonical
/// (line) input on, as `sudo`, `ssh`, `passwd`, `gpg` and `read -s` set it while they read
/// a password (spec/platform/terminals.md#R171). One `tcgetattr` on the master side, which
/// shares the slave's settings; `None` when it fails (the pty is gone).
pub fn reads_secret(master: &impl std::os::fd::AsFd) -> Option<bool> {
    let termios = rustix::termios::tcgetattr(master).ok()?;
    Some(secret_modes(termios.local_modes))
}

/// [`reads_secret`]'s test on the local modes: `ECHO` clear and `ICANON` set.
pub fn secret_modes(modes: rustix::termios::LocalModes) -> bool {
    use rustix::termios::LocalModes;
    !modes.contains(LocalModes::ECHO) && modes.contains(LocalModes::ICANON)
}

fn foreground(master: &File) -> Option<Foreground> {
    let group = rustix::termios::tcgetpgrp(master).ok()?;
    let pid = u32::try_from(group.as_raw_nonzero().get()).ok()?;
    let (name, file) = crate::sys::process_names(pid)?;
    Some(Foreground { pid, name, file })
}

impl Pty {
    /// The program in the terminal's foreground ([`PtyControl::foreground`]).
    pub fn foreground(&self) -> Option<Foreground> {
        foreground(&self.master)
    }

    /// Whether the program reads a secret now ([`reads_secret`]).
    pub fn reads_secret(&self) -> Option<bool> {
        reads_secret(&self.master)
    }
}

impl PtyControl {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        Ok(tcsetwinsize(&self.master, size.winsize())?)
    }

    pub fn signal(&self, signal: Signal) -> io::Result<()> {
        signal_foreground(&self.master, self.pid, signal)
    }

    /// The program in the terminal's foreground: what the shell runs now, or the shell.
    pub fn foreground(&self) -> Option<Foreground> {
        foreground(&self.master)
    }

    /// Whether the program reads a secret now ([`reads_secret`]): a system call, for a
    /// session's own threads, not the editor's.
    pub fn reads_secret(&self) -> Option<bool> {
        reads_secret(&self.master)
    }

    /// Stop the program: a hangup to its process group, as when a terminal closes, then
    /// a kill of the program itself. Returns at once.
    pub fn kill(&self) {
        if let Some(group) = rustix::process::Pid::from_raw(self.pid as i32) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::HUP);
        }
        let _ = lock_child(&self.child).kill();
    }

    /// The exit status if the program has ended, reaping it.
    pub fn try_wait(&self) -> Option<Option<i32>> {
        match lock_child(&self.child).try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }

    /// Wait for the program to end and reap it. Blocks; the lock is not held while
    /// waiting, so `kill` from another thread gets through.
    pub fn wait(&self) -> Option<i32> {
        let mut pause = std::time::Duration::from_micros(200);
        loop {
            if let Some(code) = self.try_wait() {
                return code;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(std::time::Duration::from_millis(20));
        }
    }
}
