//! ssh's questions, asked of the owner (spec/platform/remote-files.md R16 to R19): for an
//! owner's connect, ssh is given `edom-askpass` as its `SSH_ASKPASS`, with a socket of
//! this attempt's own in a fresh private directory and a token. The helper passes each
//! question here; the editor asks it in an owner-only prompt (a secret unless it is a
//! confirmation) and the answer goes back to that helper only. Nothing is kept: the
//! answer's bytes are overwritten once written (R19).

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::hub::Connection;
use crate::editor::Editor;

/// The most questions one attempt may ask (R16).
pub const ASKPASS_MAX: usize = 8;
/// The longest prompt taken (R16).
pub const PROMPT_MAX: usize = 4096;
/// How long a question waits for the owner before ssh is told no.
const ANSWER_WAIT: Duration = Duration::from_secs(10 * 60);

/// A question of ssh's, waiting to be asked.
pub(crate) struct Question {
    pub host: String,
    /// `SSH_ASKPASS_PROMPT`: `confirm` for a host key or a key's confirmation.
    pub confirm: bool,
    pub text: String,
    /// Where the answer goes; dropped unanswered (`C-g`), the helper is told no.
    pub answer: Sender<String>,
    /// Set when its attempt has ended: it is asked no more, and closed if open (R142).
    pub ended: Arc<AtomicBool>,
}

/// The socket of one attempt. Dropping it stops it and removes the socket.
pub(crate) struct Server {
    dir: PathBuf,
    socket: PathBuf,
    token: String,
    stop: Arc<AtomicBool>,
}

fn random_hex() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A fresh directory of mode 0700 under the temporary directory, for this attempt only.
fn fresh_dir() -> io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Short: a socket's path is at most 104 bytes on macOS.
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("edom-ap-{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no fresh directory for the askpass socket",
    ))
}

impl Server {
    /// Listen for `conn`'s attempt; `asking` is on while a question is open.
    pub(crate) fn start(conn: Arc<Connection>, asking: Arc<AtomicBool>) -> io::Result<Server> {
        let dir = fresh_dir()?;
        let socket = dir.join("s");
        let listener = match edom_terminal::bind_private_socket(&socket) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = std::fs::remove_dir(&dir);
                return Err(error);
            }
        };
        listener.set_nonblocking(true)?;
        let token = random_hex()?;
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (token, stop) = (token.clone(), stop.clone());
            std::thread::Builder::new()
                .name("edom-askpass".into())
                .stack_size(128 * 1024)
                .spawn(move || serve(listener, &token, stop, &conn, &asking))?;
        }
        Ok(Server {
            dir,
            socket,
            token,
            stop,
        })
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn serve(
    listener: UnixListener,
    token: &str,
    stop: Arc<AtomicBool>,
    conn: &Arc<Connection>,
    asking: &AtomicBool,
) {
    let mut asked = 0;
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if asked >= ASKPASS_MAX {
                    let _ = (&stream).write_all(b"no\n");
                    continue;
                }
                asked += 1;
                let _ = stream.set_nonblocking(false);
                let _ = answer_one(stream, token, conn, asking, &stop);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Whether two tokens are equal, comparing every byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// One helper's question: its peer of this uid, its token first, then its kind and prompt
/// (R16); the owner's answer, or no.
fn answer_one(
    mut stream: UnixStream,
    token: &str,
    conn: &Arc<Connection>,
    asking: &AtomicBool,
    stop: &Arc<AtomicBool>,
) -> io::Result<()> {
    if edom_terminal::peer_uid(&stream)? != edom_terminal::current_uid() {
        return Ok(());
    }
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut said = Vec::new();
    (&stream)
        .take((token.len() + 64 + PROMPT_MAX + 2) as u64)
        .read_to_end(&mut said)?;
    let mut parts = said.splitn(3, |b| *b == b'\n');
    let (Some(given), Some(kind), Some(prompt)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(());
    };
    if !same(given, token.as_bytes()) {
        return Ok(());
    }
    let confirm = kind == b"confirm";
    let text = String::from_utf8_lossy(&prompt[..prompt.len().min(PROMPT_MAX)]).into_owned();
    let (answer, answers) = channel();
    asking.store(true, Ordering::Release);
    conn.set_asking(true);
    if let Some(hub) = conn.hub() {
        let question = Question {
            host: conn.host().to_owned(),
            confirm,
            text,
            answer,
            ended: stop.clone(),
        };
        hub.post(Box::new(move |ed: &mut Editor| {
            ed.remote_queue_question(question)
        }));
    }
    // Waited for while its attempt lasts: once the attempt ends (ready, failed, timed
    // out, cleaned up), the question is withdrawn and nothing typed after is taken (R142).
    let deadline = std::time::Instant::now() + ANSWER_WAIT;
    let got = loop {
        match answers.recv_timeout(Duration::from_millis(100)) {
            Err(RecvTimeoutError::Timeout)
                if !stop.load(Ordering::Acquire) && std::time::Instant::now() < deadline => {}
            Err(RecvTimeoutError::Timeout) => {
                if let Some(hub) = conn.hub() {
                    hub.post(Box::new(Editor::remote_questions_ended));
                }
                break Err(RecvTimeoutError::Timeout);
            }
            got => break got,
        }
    };
    conn.set_asking(false);
    asking.store(false, Ordering::Release);
    match got {
        Ok(answer) => {
            let mut bytes = answer.into_bytes();
            let empty = bytes.is_empty();
            let reply = if confirm && empty {
                stream.write_all(b"no\n")
            } else {
                stream
                    .write_all(b"ok\n")
                    .and_then(|()| stream.write_all(&bytes))
            };
            // Kept nowhere past this write (R19).
            bytes.iter_mut().for_each(|b| *b = 0);
            reply
        }
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
            stream.write_all(b"no\n")
        }
    }
}

/// The questions waiting to be asked, and the editor's side of asking them.
#[derive(Default)]
pub(crate) struct Questions {
    pub(crate) waiting: Vec<Question>,
    /// The question open now: its prompt's serial, its host, and its attempt's end.
    open: Option<(u64, String, Arc<AtomicBool>)>,
}

impl Editor {
    /// An attempt ended with questions of its own waiting or open: they go (R142).
    pub(crate) fn remote_questions_ended(&mut self) {
        self.remote
            .questions
            .waiting
            .retain(|q| !q.ended.load(Ordering::Acquire));
        let Some((serial, host, ended)) = self.remote.questions.open.take() else {
            return;
        };
        if !ended.load(Ordering::Acquire) {
            self.remote.questions.open = Some((serial, host, ended));
            return;
        }
        if self.minibuffer().is_some_and(|m| m.serial() == serial) {
            self.abort_prompt();
            self.set_message(format!("{host}: the connection attempt ended"));
        }
        self.remote_ask_next();
    }

    /// A helper asked a question: it is asked between commands, when nothing else is.
    pub(crate) fn remote_queue_question(&mut self, question: Question) {
        self.remote.questions.waiting.push(question);
        self.remote_ask_next();
    }

    /// Ask the next of ssh's questions, if no prompt is open and no key sequence is half
    /// typed (R18): `HOST asks: TEXT`, the text cleaned and cut to 500 characters; a
    /// confirmation as `no` or `yes`, anything else as a secret.
    pub(crate) fn remote_ask_next(&mut self) {
        // A question of an attempt that has ended is never asked (R142).
        self.remote
            .questions
            .waiting
            .retain(|q| !q.ended.load(Ordering::Acquire));
        if self.remote.questions.waiting.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let question = self.remote.questions.waiting.remove(0);
        let ended = question.ended.clone();
        let host = crate::unicode::shown_name(&question.host, 200);
        let text = crate::unicode::shown_name(question.text.trim(), 500);
        let sender = Arc::new(Mutex::new(Some(question.answer)));
        let give = sender.clone();
        let (gone, gone_host) = (ended.clone(), host.clone());
        let prompt =
            crate::minibuffer::Prompt::call(format!("{host} asks: {text} "), move |ed, answer| {
                // Typed after its attempt ended: not an answer to anything (R142).
                if gone.load(Ordering::Acquire) {
                    ed.set_message(format!("{gone_host}: the connection attempt ended"));
                    return Ok(crate::minibuffer::AfterPrompt::Done);
                }
                if let Some(to) = give
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let _ = to.send(answer.to_owned());
                }
                Ok(crate::minibuffer::AfterPrompt::Done)
            });
        let prompt = if question.confirm {
            prompt
                .candidates(vec![
                    crate::minibuffer::Candidate::new("no"),
                    crate::minibuffer::Candidate::new("yes"),
                ])
                .owner_only()
        } else {
            prompt.secret()
        };
        if self.prompt(prompt).is_ok() {
            if let Some(serial) = self.minibuffer().map(|m| m.serial()) {
                self.remote.questions.open = Some((serial, host, ended));
            }
        } else {
            // Not asked now: put back, with its answer still waiting.
            if let Some(answer) = sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                self.remote.questions.waiting.insert(
                    0,
                    Question {
                        host: question.host,
                        confirm: question.confirm,
                        text: question.text,
                        answer,
                        ended,
                    },
                );
            }
        }
    }
}
