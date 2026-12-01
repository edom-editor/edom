//! An in-process stand-in for the Lisp runtime, speaking docs/reference/protocol.md over a `UnixStream`.
//!
//! It registers one command, `upcase-word-at-point` on `C-c u`, and serves each `invoke` the way a real
//! command would: three queries (`point`, `point-max`, `buffer-substring`), one `ops` batch and a
//! `done`. Before touching the buffer it stays busy for a configurable delay, which stands for the
//! command's own compute time. The delay is spent polling the clock, not in `thread::sleep`:
//! the kernel may end a sleep late by a multiple of its length (a 1 ms sleep was measured at
//! 9 ms in a process at reduced priority), and the delay has to be what the case's label says. That isolates the protocol's cost (delay 0) and shows what a slow
//! command does to typing (delay above the invoke budget).

use std::collections::VecDeque;
use std::io;
use std::os::unix::net::UnixStream;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use edom_protocol::{
    error_kind, read_frame, write_frame, CoreToLisp, DecodeError, Effect, FrameError, Invoke,
    LispToCore, Op, Query, RequestId, SourceLoc, Value, WireError, PROTOCOL_VERSION,
};

/// The command the peer defines.
pub const COMMAND: &str = "upcase-word-at-point";
/// The key it binds the command to.
pub const KEY: &str = "C-c u";
/// The layer it binds in.
pub const LAYER: &str = "global";
/// How far around point the command looks for a word, in characters.
const WINDOW: u64 = 64;

#[derive(Debug, Clone)]
pub struct FakePeerConfig {
    /// Time spent busy at the start of every command, before its first request.
    pub delay: Duration,
    /// The runtime name sent in `hello`.
    pub runtime: String,
}

impl FakePeerConfig {
    pub fn with_delay(delay: Duration) -> FakePeerConfig {
        FakePeerConfig {
            delay,
            runtime: "edom-bench fake peer".to_owned(),
        }
    }
}

/// What the peer did before the connection closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PeerSummary {
    /// `invoke` messages answered with `done`.
    pub invokes: u64,
    /// Requests (`define-command`, `bind-key`, `query`, `ops`) sent.
    pub requests: u64,
}

/// Why the peer stopped.
#[derive(Debug)]
enum Stop {
    /// The core closed the connection. Normal at the end of a run.
    Closed,
    Error(String),
}

impl From<FrameError> for Stop {
    fn from(error: FrameError) -> Stop {
        match error {
            FrameError::Closed => Stop::Closed,
            FrameError::Io(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                Stop::Closed
            }
            other => Stop::Error(other.to_string()),
        }
    }
}

struct Peer {
    stream: UnixStream,
    config: FakePeerConfig,
    next_request: RequestId,
    /// Invokes that arrived while another command was running.
    queued: VecDeque<Invoke>,
    summary: PeerSummary,
}

impl Peer {
    fn send(&mut self, message: &LispToCore) -> Result<(), Stop> {
        Ok(write_frame(&mut self.stream, &message.to_sexp())?)
    }

    /// The next message from the core. Unknown tags are skipped, as the protocol requires.
    fn recv(&mut self) -> Result<CoreToLisp, Stop> {
        loop {
            let datum = read_frame(&mut self.stream)?;
            match CoreToLisp::from_sexp(&datum) {
                Ok(message) => return Ok(message),
                Err(DecodeError::UnknownTag(_)) => {}
                Err(other) => return Err(Stop::Error(format!("{other} in {datum}"))),
            }
        }
    }

    /// Send a request and wait for its reply. Invokes that arrive meanwhile are queued; hooks
    /// are ignored.
    fn request(
        &mut self,
        make: impl FnOnce(RequestId) -> LispToCore,
    ) -> Result<Result<Value, WireError>, Stop> {
        let id = self.next_request;
        self.next_request += 1;
        self.send(&make(id))?;
        self.summary.requests += 1;
        loop {
            match self.recv()? {
                CoreToLisp::Reply { id: got, result } if got == id => return Ok(result),
                CoreToLisp::Reply { id: got, .. } => {
                    return Err(Stop::Error(format!(
                        "reply to request {got} while waiting for {id}"
                    )))
                }
                CoreToLisp::Invoke(invoke) => self.queued.push_back(invoke),
                CoreToLisp::Welcome { .. }
                | CoreToLisp::Hook { .. }
                | CoreToLisp::Event { .. }
                | CoreToLisp::Cancel { .. }
                | CoreToLisp::ProcessOutput { .. }
                | CoreToLisp::ProcessExit { .. }
                | CoreToLisp::Grant { .. }
                | CoreToLisp::Setting { .. }
                | CoreToLisp::AdviceState { .. }
                | CoreToLisp::LoadPackage { .. }
                | CoreToLisp::RunConfig { .. } => {}
            }
        }
    }

    fn handshake(&mut self) -> Result<(), Stop> {
        let hello = LispToCore::Hello {
            protocol: PROTOCOL_VERSION,
            runtime: self.config.runtime.clone(),
        };
        self.send(&hello)?;
        match self.recv()? {
            CoreToLisp::Welcome { protocol } if protocol == PROTOCOL_VERSION => {}
            other => return Err(Stop::Error(format!("expected welcome, got {other:?}"))),
        }
        let registered = [
            self.request(|id| LispToCore::DefineCommand {
                id,
                name: COMMAND.to_owned(),
                effect: Effect::Reversible,
                doc: "Convert the word at point to upper case (bench fake peer).".to_owned(),
                source: SourceLoc {
                    file: file!().to_owned(),
                    line: line!(),
                },
                package: None,
            })?,
            self.request(|id| LispToCore::BindKey {
                id,
                layer: LAYER.to_owned(),
                key: KEY.to_owned(),
                command: COMMAND.to_owned(),
                label: None,
                package: None,
                invoke: None,
            })?,
        ];
        for result in registered {
            if let Err(error) = result {
                return Err(Stop::Error(format!("registration refused: {error}")));
            }
        }
        self.send(&LispToCore::Ready)
    }

    /// A query whose answer must be an integer position.
    fn position(&mut self, buffer: u64, query: Query) -> Result<Result<u64, WireError>, Stop> {
        let reply = self.request(|id| LispToCore::Query {
            package: None,
            id,
            buffer,
            query,
            invoke: None,
        })?;
        Ok(reply.and_then(|value| match value {
            Value::Int(n) if n >= 0 => Ok(n as u64),
            other => Err(WireError::new(
                error_kind::BAD_MESSAGE,
                format!("expected a position, got {other:?}"),
            )),
        }))
    }

    /// Run one command. The outer error ends the session; the inner one goes into `done`.
    fn run(&mut self, invoke: &Invoke) -> Result<Result<(), WireError>, Stop> {
        let start = Instant::now();
        while start.elapsed() < self.config.delay {
            std::thread::yield_now();
        }
        if invoke.command != COMMAND {
            return Ok(Err(WireError::new(
                error_kind::UNKNOWN_COMMAND,
                format!("the fake peer does not define {}", invoke.command),
            )));
        }
        let buffer = invoke.buffer;
        // Ask for point instead of trusting `invoke.point`: after a delay the user may have
        // typed more.
        let point = match self.position(buffer, Query::Point)? {
            Ok(point) => point,
            Err(error) => return Ok(Err(error)),
        };
        let max = match self.position(buffer, Query::PointMax)? {
            Ok(max) => max,
            Err(error) => return Ok(Err(error)),
        };
        let start = point.saturating_sub(WINDOW);
        let end = (point + WINDOW).min(max);
        let text = match self.request(|id| LispToCore::Query {
            package: None,
            id,
            buffer,
            query: Query::BufferSubstring { start, end },
            invoke: None,
        })? {
            Ok(Value::Str(text)) => text,
            Ok(other) => {
                return Ok(Err(WireError::new(
                    error_kind::BAD_MESSAGE,
                    format!("expected a string, got {other:?}"),
                )))
            }
            Err(error) => return Ok(Err(error)),
        };
        let chars: Vec<char> = text.chars().collect();
        let ops = match word_around(&chars, (point - start) as usize) {
            Some((from, to)) => {
                let upper: String = chars[from..to]
                    .iter()
                    .flat_map(|c| c.to_uppercase())
                    .collect();
                let word_start = start + from as u64;
                // Point follows the edit by the protocol's marker rule: it stays after the
                // word, or moves to the word's end if it was inside.
                vec![
                    Op::Delete {
                        start: word_start,
                        end: start + to as u64,
                    },
                    Op::Insert {
                        pos: word_start,
                        text: upper,
                    },
                ]
            }
            None => vec![Op::SetPoint { pos: point }],
        };
        let reply = self.request(|id| LispToCore::Ops {
            package: None,
            id,
            invoke: Some(invoke.id),
            buffer,
            base: None,
            ops,
        })?;
        Ok(reply.map(|_| ()))
    }

    fn serve(&mut self) -> Result<(), Stop> {
        self.handshake()?;
        loop {
            let invoke = match self.queued.pop_front() {
                Some(invoke) => invoke,
                None => match self.recv()? {
                    CoreToLisp::Invoke(invoke) => invoke,
                    // A reply nobody is waiting for, a second welcome or a hook: ignore.
                    _ => continue,
                },
            };
            let result = self.run(&invoke)?;
            self.send(&LispToCore::Done {
                id: invoke.id,
                result: result.map(|()| Value::nil()),
            })?;
            self.summary.invokes += 1;
        }
    }
}

/// The word containing or ending at index `at` of `chars`, or failing that the nearest word
/// before it. Returns a half-open index range.
fn word_around(chars: &[char], at: usize) -> Option<(usize, usize)> {
    let is_word = |i: usize| chars.get(i).is_some_and(|c| c.is_alphanumeric());
    let mut end = at.min(chars.len());
    if is_word(end) {
        while is_word(end) {
            end += 1;
        }
    } else {
        while end > 0 && !is_word(end - 1) {
            end -= 1;
        }
    }
    let mut start = end;
    while start > 0 && is_word(start - 1) {
        start -= 1;
    }
    (start < end).then_some((start, end))
}

/// Speak the protocol on `stream` until the core closes it. Blocks; see [`FakePeer::spawn`].
pub fn serve(stream: UnixStream, config: FakePeerConfig) -> Result<PeerSummary, String> {
    let mut peer = Peer {
        stream,
        config,
        next_request: 1,
        queued: VecDeque::new(),
        summary: PeerSummary::default(),
    };
    match peer.serve() {
        Ok(()) | Err(Stop::Closed) => Ok(peer.summary),
        Err(Stop::Error(why)) => Err(why),
    }
}

/// A fake peer running on its own thread.
pub struct FakePeer {
    handle: JoinHandle<Result<PeerSummary, String>>,
}

impl FakePeer {
    pub fn spawn(stream: UnixStream, config: FakePeerConfig) -> FakePeer {
        FakePeer {
            handle: std::thread::spawn(move || serve(stream, config)),
        }
    }

    /// Wait up to `timeout` for the peer to see the connection close. `None` if it is still
    /// running, in which case the thread is left detached.
    pub fn finish(self, timeout: Duration) -> Option<Result<PeerSummary, String>> {
        let deadline = Instant::now() + timeout;
        while !self.handle.is_finished() {
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Some(
            self.handle
                .join()
                .unwrap_or_else(|_| Err("the fake peer panicked".to_owned())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use edom_core::{CommandSpec, Editor, Handler, KeyChord, TxnSource};
    use edom_protocol::Sexp;
    use std::io::Read;

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// The core's side of the socket, driven by hand: just enough of a host to check the peer.
    struct MiniHost {
        stream: UnixStream,
        editor: Editor,
        requests: Vec<LispToCore>,
    }

    impl MiniHost {
        fn connect(delay: Duration) -> (MiniHost, FakePeer) {
            let (ours, theirs) = UnixStream::pair().unwrap();
            ours.set_read_timeout(Some(TIMEOUT)).unwrap();
            let peer = FakePeer::spawn(theirs, FakePeerConfig::with_delay(delay));
            let host = MiniHost {
                stream: ours,
                editor: Editor::new(),
                requests: Vec::new(),
            };
            (host, peer)
        }

        fn recv(&mut self) -> LispToCore {
            let datum = read_frame(&mut self.stream).expect("a frame from the peer");
            LispToCore::from_sexp(&datum).expect("a well-formed message")
        }

        fn send(&mut self, message: &CoreToLisp) {
            write_frame(&mut self.stream, &message.to_sexp()).unwrap();
        }

        /// Answer one request the way the core would.
        fn answer(&mut self, message: LispToCore) {
            let id = message.request_id().expect("a request");
            let result = match &message {
                LispToCore::Query { buffer, query, .. } => self.editor.query(*buffer, query),
                LispToCore::Ops {
                    invoke,
                    buffer,
                    ops,
                    ..
                } => self
                    .editor
                    .apply_ops(*buffer, ops, TxnSource::Lisp, *invoke)
                    .map(|rev| Value::List(vec![Value::Int(rev as i64), Value::nil()])),
                LispToCore::DefineCommand {
                    name,
                    effect,
                    doc,
                    source,
                    ..
                } => {
                    let spec = CommandSpec {
                        name: name.clone(),
                        effect: *effect,
                        doc: doc.clone(),
                        source: source.clone(),
                    };
                    self.editor.define_command_with(spec, Handler::Remote);
                    Ok(Value::Bool(true))
                }
                LispToCore::BindKey {
                    layer,
                    key,
                    command,
                    ..
                } => self
                    .editor
                    .bind_key_str(layer, key, command)
                    .map(|()| Value::Bool(true)),
                other => panic!("not a request: {other:?}"),
            };
            self.requests.push(message);
            self.send(&CoreToLisp::Reply { id, result });
        }

        fn handshake(&mut self) {
            match self.recv() {
                LispToCore::Hello { protocol, runtime } => {
                    assert_eq!(protocol, PROTOCOL_VERSION);
                    assert!(!runtime.is_empty());
                }
                other => panic!("expected hello, got {other:?}"),
            }
            self.send(&CoreToLisp::Welcome {
                protocol: PROTOCOL_VERSION,
            });
            loop {
                match self.recv() {
                    LispToCore::Ready => return,
                    request => self.answer(request),
                }
            }
        }

        fn invoke(&mut self, id: u64) {
            let invoke = Invoke {
                id,
                command: COMMAND.to_owned(),
                args: Vec::new(),
                buffer: self.editor.current_buffer(),
                point: self.editor.point() as u64,
                point_max: 0,
                rev: 0,
                focus: 1,
                prefix_arg: None,
                deadline_ms: 4,
                request: None,
                advice: Vec::new(),
                chain: Vec::new(),
                function: false,
            };
            self.send(&CoreToLisp::Invoke(invoke));
        }

        /// Serve requests until the next `done`.
        fn until_done(&mut self) -> (u64, Result<(), WireError>) {
            loop {
                match self.recv() {
                    LispToCore::Done { id, result } => return (id, result.map(|_| ())),
                    request => self.answer(request),
                }
            }
        }

        fn type_text(&mut self, text: &str) {
            for c in text.chars() {
                self.editor.handle_key(crate::workload::chord_for(c));
            }
        }
    }

    #[test]
    fn the_first_frame_is_a_length_prefixed_hello() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(TIMEOUT)).unwrap();
        let peer = FakePeer::spawn(theirs, FakePeerConfig::with_delay(Duration::ZERO));
        let mut header = [0u8; 4];
        ours.read_exact(&mut header).unwrap();
        let mut payload = vec![0u8; u32::from_be_bytes(header) as usize];
        ours.read_exact(&mut payload).unwrap();
        let text = String::from_utf8(payload).unwrap();
        assert_eq!(
            text,
            r#"(hello (protocol 29) (runtime "edom-bench fake peer"))"#
        );
        assert!(Sexp::parse(&text).is_ok());
        // Closing before `welcome` ends the peer without an error.
        drop(ours);
        assert_eq!(peer.finish(TIMEOUT), Some(Ok(PeerSummary::default())));
    }

    #[test]
    fn handshake_defines_and_binds_the_command_before_ready() {
        let (mut host, _peer) = MiniHost::connect(Duration::ZERO);
        host.handshake();
        assert!(matches!(
            &host.requests[..],
            [
                LispToCore::DefineCommand { id: 1, .. },
                LispToCore::BindKey { id: 2, .. }
            ]
        ));
        let description = host.editor.describe_key(&KEY.parse().unwrap()).unwrap();
        assert_eq!(description.command, COMMAND);
        let spec = description.spec.expect("the command is defined");
        assert_eq!(spec.effect, Effect::Reversible);
        assert!(spec.source.file.ends_with("fake_peer.rs"));
        // The key now reaches the core as a remote invocation.
        host.editor.handle_key(KeyChord::ctrl('c'));
        assert!(matches!(
            host.editor.handle_key(KeyChord::char('u')),
            edom_core::KeyOutcome::Remote(inv) if inv.command == COMMAND
        ));
    }

    #[test]
    fn invoke_upcases_the_word_in_one_undo_step_and_sends_one_done() {
        let (mut host, peer) = MiniHost::connect(Duration::ZERO);
        host.handshake();
        host.type_text("hello wörld");
        host.requests.clear();
        host.invoke(7);
        assert_eq!(host.until_done(), (7, Ok(())));
        assert_eq!(host.editor.text(), "hello WÖRLD");
        assert_eq!(host.editor.point(), 11);
        // Three queries, then one batch tagged with the invoke id.
        assert!(matches!(
            &host.requests[..],
            [
                LispToCore::Query {
                    query: Query::Point,
                    ..
                },
                LispToCore::Query {
                    query: Query::PointMax,
                    ..
                },
                LispToCore::Query {
                    query: Query::BufferSubstring { start: 0, end: 11 },
                    ..
                },
                LispToCore::Ops {
                    invoke: Some(7),
                    ..
                },
            ]
        ));
        let ids: Vec<u64> = host
            .requests
            .iter()
            .filter_map(LispToCore::request_id)
            .collect();
        assert_eq!(ids, [3, 4, 5, 6], "request ids are unique and increasing");
        assert!(host.editor.undo());
        assert_eq!(host.editor.text(), "hello wörld");

        drop(host);
        let summary = peer
            .finish(TIMEOUT)
            .expect("the peer stops on close")
            .unwrap();
        assert_eq!(
            summary,
            PeerSummary {
                invokes: 1,
                requests: 6
            }
        );
    }

    #[test]
    fn point_inside_or_after_a_word_and_empty_buffers() {
        let (mut host, _peer) = MiniHost::connect(Duration::ZERO);
        host.handshake();
        // Empty buffer: nothing to upcase, still one `done (ok)`.
        host.invoke(1);
        assert_eq!(host.until_done(), (1, Ok(())));
        assert_eq!(host.editor.text(), "");
        // Point after trailing punctuation: the word before it.
        host.type_text("one two. ");
        host.invoke(2);
        assert_eq!(host.until_done(), (2, Ok(())));
        assert_eq!(host.editor.text(), "one TWO. ");
        // Point inside a word: the whole word.
        host.type_text("three");
        host.editor.handle_key(KeyChord::ctrl('b'));
        host.invoke(3);
        assert_eq!(host.until_done(), (3, Ok(())));
        assert_eq!(host.editor.text(), "one TWO. THREE");
        assert_eq!(
            host.editor.point(),
            14,
            "point moved to the end of the word"
        );
    }

    #[test]
    fn invokes_arriving_mid_command_are_queued_and_the_delay_is_applied() {
        let delay = Duration::from_millis(15);
        let (mut host, _peer) = MiniHost::connect(delay);
        host.handshake();
        host.type_text("ab cd");
        let started = Instant::now();
        // Both invokes are on the wire before the first command's first request.
        host.invoke(1);
        host.invoke(2);
        assert_eq!(host.until_done(), (1, Ok(())));
        assert_eq!(host.until_done(), (2, Ok(())));
        assert!(started.elapsed() >= 2 * delay, "{:?}", started.elapsed());
        assert_eq!(host.editor.text(), "ab CD");
    }

    #[test]
    fn unknown_commands_and_refused_batches_end_in_done_error() {
        let (mut host, _peer) = MiniHost::connect(Duration::ZERO);
        host.handshake();
        host.send(&CoreToLisp::Invoke(Invoke {
            id: 9,
            command: "no-such-command".to_owned(),
            args: Vec::new(),
            buffer: 1,
            point: 0,
            point_max: 0,
            rev: 0,
            focus: 1,
            prefix_arg: None,
            deadline_ms: 4,
            request: None,
            advice: Vec::new(),
            chain: Vec::new(),
            function: false,
        }));
        let (id, result) = host.until_done();
        assert_eq!(id, 9);
        assert_eq!(result.unwrap_err().kind, error_kind::UNKNOWN_COMMAND);
        // A buffer the core does not know: the query's error is passed on.
        host.send(&CoreToLisp::Invoke(Invoke {
            id: 10,
            command: COMMAND.to_owned(),
            args: Vec::new(),
            buffer: 99,
            point: 0,
            point_max: 0,
            rev: 0,
            focus: 1,
            prefix_arg: None,
            deadline_ms: 4,
            request: None,
            advice: Vec::new(),
            chain: Vec::new(),
            function: false,
        }));
        let (id, result) = host.until_done();
        assert_eq!(id, 10);
        assert_eq!(result.unwrap_err().kind, error_kind::UNKNOWN_BUFFER);
    }

    #[test]
    fn hooks_and_unknown_tags_are_tolerated() {
        let (mut host, _peer) = MiniHost::connect(Duration::ZERO);
        host.handshake();
        host.type_text("word");
        write_frame(
            &mut host.stream,
            &Sexp::parse("(future-thing (x 1))").unwrap(),
        )
        .unwrap();
        host.send(&CoreToLisp::Hook {
            event: "after-change".to_owned(),
            txn: edom_protocol::TxnSummary {
                buffer: 1,
                rev: 4,
                source: TxnSource::User,
                changes: 1,
                ..Default::default()
            },
            handlers: None,
            run: None,
        });
        host.invoke(3);
        assert_eq!(host.until_done(), (3, Ok(())));
        assert_eq!(host.editor.text(), "WORD");
    }

    #[test]
    fn a_wrong_protocol_version_stops_the_peer_with_an_error() {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(TIMEOUT)).unwrap();
        let peer = FakePeer::spawn(theirs, FakePeerConfig::with_delay(Duration::ZERO));
        read_frame(&mut ours).unwrap();
        write_frame(&mut ours, &CoreToLisp::Welcome { protocol: 99 }.to_sexp()).unwrap();
        let result = peer.finish(TIMEOUT).expect("the peer stops");
        assert!(result.unwrap_err().contains("expected welcome"));
    }

    #[test]
    fn word_lookup() {
        let chars = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(word_around(&chars("foo bar"), 7), Some((4, 7)));
        assert_eq!(word_around(&chars("foo bar"), 5), Some((4, 7)));
        assert_eq!(word_around(&chars("foo bar"), 4), Some((4, 7)));
        assert_eq!(word_around(&chars("foo bar"), 3), Some((0, 3)));
        assert_eq!(word_around(&chars("foo, "), 5), Some((0, 3)));
        assert_eq!(word_around(&chars("  "), 2), None);
        assert_eq!(word_around(&chars(""), 0), None);
        assert_eq!(word_around(&chars("x"), 99), Some((0, 1)));
    }
}
