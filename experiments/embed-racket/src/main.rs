//! Experiment G: Racket CS embedded in a Rust process versus the subprocess transport.
//!
//! One binary, one probe per invocation (a process can boot Racket only once):
//!
//! ```text
//! embed-racket inproc  [N]   in-process call latency, startup time, RSS
//! embed-racket subproc [N]   `racket` child over a Unix socket, same operation
//! embed-racket gc            does a Racket GC stall another host thread?
//! embed-racket mem [sexp|native|native-minor]
//!                            does the embedded runtime collect garbage between short calls?
//! embed-racket sched [main] [noticker]
//!                            Racket green threads and `sleep` under racket_apply
//! embed-racket host          signal handlers and OS threads that racket_boot adds to the host
//! embed-racket raise         what happens when a Racket exception escapes racket_apply
//! embed-racket xthread       call into Racket from an OS thread other than the boot thread
//! ```
//!
//! See docs/experiments/embed-racket.md for the results.

use std::ffi::{c_char, c_int, c_void, CString};
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const RACKET_PREFIX: &str = env!("RACKET_PREFIX");
const RACKET_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/racket");

// ---------------------------------------------------------------------------------------------
// FFI

/// A Chez Scheme value (`ptr` in chezscheme.h). Only valid until the next call that runs Racket
/// code, unless locked with `Slock_object`.
type Ptr = *mut c_void;

extern "C" {
    // chezscheme.h
    fn Scons(car: Ptr, cdr: Ptr) -> Ptr;
    fn Sstring_utf8(s: *const c_char, len: isize) -> Ptr;
    fn Sstring_to_symbol(s: *const c_char) -> Ptr;
    fn Slock_object(p: Ptr);
    fn Sactivate_thread() -> c_int;
    fn Sdeactivate_thread();
    // racketcs.h
    fn racket_apply(proc_: Ptr, arg_list: Ptr) -> Ptr;
    fn racket_dynamic_require(module_path: Ptr, sym_or_false: Ptr) -> Ptr;
    fn racket_namespace_require(module_path: Ptr);
    // c/shim.c
    fn edom_racket_boot(
        petite: *const c_char,
        scheme: *const c_char,
        racket: *const c_char,
        exec_file: *const c_char,
        collects_dir: *const c_char,
        config_dir: *const c_char,
    );
    fn edom_declare_modules();
    fn edom_nil() -> Ptr;
    fn edom_car(p: Ptr) -> Ptr;
    fn edom_is_string(p: Ptr) -> c_int;
    fn edom_is_procedure(p: Ptr) -> c_int;
    fn edom_is_fixnum(p: Ptr) -> c_int;
    fn edom_fixnum(n: isize) -> Ptr;
    fn edom_fixnum_value(p: Ptr) -> isize;
    fn edom_string_length(s: Ptr) -> isize;
    fn edom_string_copy(s: Ptr, out: *mut u32, cap: isize) -> isize;
}

/// A booted Racket instance. Not `Send`: it stays on the thread that booted it.
struct Racket {
    /// Modules come from the image compiled into the executable, not from files.
    embedded_modules: bool,
    scratch: std::cell::RefCell<Vec<u32>>,
    _not_send: std::marker::PhantomData<*mut ()>,
}

/// A Racket procedure locked against the collector, so the pointer stays valid.
#[derive(Clone, Copy)]
struct Proc(Ptr);

struct BootTimes {
    boot: Duration,
    require_base: Duration,
}

impl Racket {
    /// Boots Racket CS on the current thread and instantiates `racket/base`.
    ///
    /// By default modules are found the way the `racket` executable finds them: through the
    /// installation's collection and configuration directories, with upcase.rkt loaded from its
    /// file. With `EDOM_EMBED_MODS=1` the collection path is left empty and every module comes
    /// from the `raco ctool --c-mods` image linked into this executable; only the three boot
    /// files are read from disk.
    fn boot() -> (Racket, BootTimes) {
        let embedded_modules = std::env::var_os("EDOM_EMBED_MODS").is_some();
        let c = |s: String| CString::new(s).unwrap();
        let petite = c(format!("{RACKET_PREFIX}/lib/racket/petite.boot"));
        let scheme = c(format!("{RACKET_PREFIX}/lib/racket/scheme.boot"));
        let racket = c(format!("{RACKET_PREFIX}/lib/racket/racket.boot"));
        let exec = c(std::env::args().next().unwrap_or_else(|| "embed-racket".into()));
        let collects = c(format!("{RACKET_PREFIX}/share/racket/collects"));
        let config = c(format!("{RACKET_PREFIX}/etc/racket"));
        let t0 = Instant::now();
        // SAFETY: all strings are NUL-terminated and outlive the call; called once per process.
        unsafe {
            let null = std::ptr::null();
            edom_racket_boot(
                petite.as_ptr(),
                scheme.as_ptr(),
                racket.as_ptr(),
                exec.as_ptr(),
                if embedded_modules { null } else { collects.as_ptr() },
                if embedded_modules { null } else { config.as_ptr() },
            );
            if embedded_modules {
                edom_declare_modules();
            }
        }
        let boot = t0.elapsed();
        let t1 = Instant::now();
        // SAFETY: Racket is booted on this thread.
        unsafe { racket_namespace_require(Sstring_to_symbol(c"racket/base".as_ptr())) };
        let require_base = t1.elapsed();
        let rt = Racket {
            embedded_modules,
            scratch: Default::default(),
            _not_send: std::marker::PhantomData,
        };
        (rt, BootTimes { boot, require_base })
    }

    /// `(dynamic-require '(file "<RACKET_DIR>/<file>") '<name>)`, locked. With embedded modules
    /// the module path is `'<file without .rkt>`, the name `raco ctool --c-mods` declares.
    fn require(&self, file: &str, name: &str) -> Proc {
        let path = CString::new(format!("{RACKET_DIR}/{file}")).unwrap();
        let name_c = CString::new(name).unwrap();
        // SAFETY: values built here are consumed by racket_dynamic_require before any other
        // Racket code runs; the result is locked before it is retained.
        unsafe {
            let module = if self.embedded_modules {
                let stem = CString::new(file.trim_end_matches(".rkt")).unwrap();
                let sym = Sstring_to_symbol(stem.as_ptr());
                Scons(Sstring_to_symbol(c"quote".as_ptr()), Scons(sym, edom_nil()))
            } else {
                let path_s = Sstring_utf8(path.as_ptr(), path.as_bytes().len() as isize);
                Scons(Sstring_to_symbol(c"file".as_ptr()), Scons(path_s, edom_nil()))
            };
            let results = racket_dynamic_require(module, Sstring_to_symbol(name_c.as_ptr()));
            let p = edom_car(results);
            assert!(edom_is_procedure(p) != 0, "{name} is not a procedure");
            Slock_object(p);
            Proc(p)
        }
    }

    /// Calls a string -> string procedure: marshals `arg` in as a fresh Racket string (UTF-8
    /// decoded by Chez) and copies the result's code points back out into a Rust `String`.
    fn call_str(&self, p: Proc, arg: &str) -> String {
        // SAFETY: the argument list is fresh and passed straight to racket_apply; the result is
        // copied out before any further Racket call.
        unsafe {
            let s = Sstring_utf8(arg.as_ptr().cast(), arg.len() as isize);
            let r = edom_car(racket_apply(p.0, Scons(s, edom_nil())));
            assert!(edom_is_string(r) != 0, "result is not a string");
            let len = edom_string_length(r);
            let mut buf = self.scratch.borrow_mut();
            buf.resize(len as usize, 0);
            edom_string_copy(r, buf.as_mut_ptr(), len);
            buf.iter().map(|&c| char::from_u32(c).unwrap_or('\u{fffd}')).collect()
        }
    }

    /// Calls a procedure taking fixnums and returning a fixnum.
    fn call_int(&self, p: Proc, args: &[isize]) -> isize {
        // SAFETY: as for call_str.
        unsafe {
            let mut list = edom_nil();
            for &a in args.iter().rev() {
                list = Scons(edom_fixnum(a), list);
            }
            let r = edom_car(racket_apply(p.0, list));
            assert!(edom_is_fixnum(r) != 0, "result is not a fixnum");
            edom_fixnum_value(r)
        }
    }

    /// Calls a procedure taking fixnums and returning a string.
    fn call_int_str(&self, p: Proc, args: &[isize]) -> String {
        // SAFETY: as for call_str.
        unsafe {
            let mut list = edom_nil();
            for &a in args.iter().rev() {
                list = Scons(edom_fixnum(a), list);
            }
            let r = edom_car(racket_apply(p.0, list));
            assert!(edom_is_string(r) != 0, "result is not a string");
            let len = edom_string_length(r);
            let mut buf = vec![0u32; len as usize];
            edom_string_copy(r, buf.as_mut_ptr(), len);
            buf.iter().map(|&c| char::from_u32(c).unwrap_or('\u{fffd}')).collect()
        }
    }
}

// ---------------------------------------------------------------------------------------------
// A Racket runtime on its own OS thread, driven through a channel. This is the shape an embedded
// runtime would have in edom: the input loop never calls Racket directly.

type Job = Box<dyn FnOnce(&Racket) + Send>;

struct RacketThread {
    jobs: mpsc::Sender<Job>,
    times: BootTimes,
}

impl RacketThread {
    fn spawn() -> RacketThread {
        let (jobs, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("racket".into())
            .spawn(move || {
                let (rt, times) = Racket::boot();
                ready_tx.send(times).unwrap();
                for job in rx {
                    job(&rt);
                }
            })
            .unwrap();
        let times = ready_rx.recv().expect("racket thread died during boot");
        RacketThread { jobs, times }
    }

    /// Runs `f` on the Racket thread and waits for its result.
    fn run<T: Send + 'static>(&self, f: impl FnOnce(&Racket) -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        self.jobs.send(Box::new(move |rt| tx.send(f(rt)).unwrap())).unwrap();
        rx.recv().expect("racket thread died")
    }
}

// ---------------------------------------------------------------------------------------------
// Measurement helpers

struct Stats {
    n: usize,
    p50: f64,
    p99: f64,
    max: f64,
    mean: f64,
}

/// Summarises samples given in nanoseconds; results are in microseconds.
fn stats(samples: &mut [u64]) -> Stats {
    samples.sort_unstable();
    let n = samples.len();
    let at = |q: f64| samples[((n as f64 * q) as usize).min(n - 1)] as f64 / 1e3;
    Stats {
        n,
        p50: at(0.50),
        p99: at(0.99),
        max: samples[n - 1] as f64 / 1e3,
        mean: samples.iter().sum::<u64>() as f64 / n as f64 / 1e3,
    }
}

fn header() {
    println!("| {:<52} | {:>7} | {:>9} | {:>9} | {:>10} | {:>9} |", "case", "n", "p50 us", "p99 us", "max us", "mean us");
    println!("|{:-<54}|{:->9}|{:->11}|{:->11}|{:->12}|{:->11}|", "", "", "", "", "", "");
}

fn report(label: &str, samples: &mut [u64]) {
    let s = stats(samples);
    println!(
        "| {:<52} | {:>7} | {:>9.3} | {:>9.3} | {:>10.3} | {:>9.3} |",
        label, s.n, s.p50, s.p99, s.max, s.mean
    );
}

/// Times `f` `n` times after `warmup` unrecorded calls.
fn time_calls(n: usize, warmup: usize, mut f: impl FnMut()) -> Vec<u64> {
    for _ in 0..warmup {
        f();
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        f();
        out.push(t.elapsed().as_nanos() as u64);
    }
    out
}

/// Resident set size of a process in KiB, from `ps`.
fn rss_kib(pid: u32) -> u64 {
    let out = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
}

fn payloads() -> [(&'static str, String); 2] {
    [("11 B", "hello world".to_string()), ("4 KiB", "abcdefgh".repeat(512))]
}

/// `(upcase "text")` as protocol-style s-expression text (docs/reference/protocol.md section 3).
fn write_request(text: &str, out: &mut String) {
    out.clear();
    out.push_str("(upcase \"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push_str("\")");
}

/// Parses `(ok "TEXT")`. Only the escapes the request writer can cause are handled.
fn parse_reply(reply: &str) -> String {
    let body = reply
        .strip_prefix("(ok \"")
        .and_then(|r| r.strip_suffix("\")"))
        .unwrap_or_else(|| panic!("unexpected reply: {reply}"));
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next().expect("dangling escape") } else { c });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Probes

fn inproc(n: usize) {
    let pid = std::process::id();
    let rss_before = rss_kib(pid);
    let t0 = Instant::now();
    let racket = RacketThread::spawn();
    let load = racket.run(|rt| {
        let t = Instant::now();
        let _ = rt.require("upcase.rkt", "upcase");
        t.elapsed()
    });
    let first = racket.run(|rt| {
        let up = rt.require("upcase.rkt", "upcase");
        let t = Instant::now();
        assert_eq!(rt.call_str(up, "hello world"), "HELLO WORLD");
        t.elapsed()
    });
    let total = t0.elapsed();
    let rss_after = rss_kib(pid);
    println!(
        "in-process startup (Racket booted on a non-main thread, modules from {}):",
        if std::env::var_os("EDOM_EMBED_MODS").is_some() {
            "the image linked into the executable"
        } else {
            "the installation's collections and upcase.rkt's compiled file"
        }
    );
    println!("  racket_boot                      {:>9.3} ms", racket.times.boot.as_secs_f64() * 1e3);
    println!("  namespace-require racket/base    {:>9.3} ms", racket.times.require_base.as_secs_f64() * 1e3);
    println!("  dynamic-require upcase.rkt       {:>9.3} ms", load.as_secs_f64() * 1e3);
    println!("  first call                       {:>9.3} ms", first.as_secs_f64() * 1e3);
    println!("  thread spawn to first reply      {:>9.3} ms", total.as_secs_f64() * 1e3);
    println!("  RSS before boot {rss_before} KiB, after first call {rss_after} KiB");
    println!();
    header();
    let mut rss_log = Vec::new();

    // 1. Direct calls made on the Racket thread itself: the floor for crossing the boundary.
    for (size, text) in payloads() {
        let expect = text.to_uppercase();
        let t = text.clone();
        let mut native = racket.run(move |rt| {
            let up = rt.require("upcase.rkt", "upcase");
            time_calls(n, n / 10, || assert_eq!(rt.call_str(up, &t), expect))
        });
        report(&format!("in-process, direct, native string, {size}"), &mut native);
        rss_log.push(rss_kib(pid));

        let expect = text.to_uppercase();
        let t = text.clone();
        let mut sexp = racket.run(move |rt| {
            let handle = rt.require("upcase.rkt", "frame-text->reply-text");
            let mut req = String::new();
            time_calls(n, n / 10, || {
                write_request(&t, &mut req);
                assert_eq!(parse_reply(&rt.call_str(handle, &req)), expect);
            })
        });
        report(&format!("in-process, direct, s-expression text, {size}"), &mut sexp);
        rss_log.push(rss_kib(pid));
    }

    // 2. The realistic shape: another thread (the input loop) sends a job over a channel and
    //    blocks on the reply.
    for (size, text) in payloads() {
        let expect = text.to_uppercase();
        let (reply_tx, reply_rx) = mpsc::channel::<String>();
        let up = racket.run(|rt| rt.require("upcase.rkt", "upcase").0 as usize);
        let mut samples = time_calls(n, n / 10, || {
            let t = text.clone();
            let reply_tx = reply_tx.clone();
            racket
                .jobs
                .send(Box::new(move |rt| reply_tx.send(rt.call_str(Proc(up as Ptr), &t)).unwrap()))
                .unwrap();
            assert_eq!(reply_rx.recv().unwrap(), expect);
        });
        report(&format!("in-process, via channel from another thread, {size}"), &mut samples);
        rss_log.push(rss_kib(pid));
    }
    println!();
    println!("RSS in KiB after each case, in table order: {rss_log:?}");
}

fn subproc(n: usize) {
    let sock = std::env::temp_dir().join(format!("edom-embed-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).expect("bind");
    let t0 = Instant::now();
    let mut child = Command::new(format!("{RACKET_PREFIX}/bin/racket"))
        .arg(format!("{RACKET_DIR}/server.rkt"))
        .arg("--socket")
        .arg(&sock)
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn racket");
    // Poll so that a child that dies before connecting does not leave us blocked in accept.
    listener.set_nonblocking(true).unwrap();
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if let Some(status) = child.try_wait().unwrap() {
                    panic!("racket exited before connecting: {status}");
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(e) => panic!("accept: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    let connected = t0.elapsed();

    let mut req = String::new();
    let mut frame = Vec::new();
    let mut reply = Vec::new();
    let mut round_trip = |text: &str| -> String {
        write_request(text, &mut req);
        frame.clear();
        frame.extend_from_slice(&(req.len() as u32).to_be_bytes());
        frame.extend_from_slice(req.as_bytes());
        stream.write_all(&frame).unwrap();
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).unwrap();
        reply.resize(u32::from_be_bytes(len) as usize, 0);
        stream.read_exact(&mut reply).unwrap();
        parse_reply(std::str::from_utf8(&reply).unwrap())
    };

    assert_eq!(round_trip("hello world"), "HELLO WORLD");
    let first = t0.elapsed();
    println!("subprocess startup:");
    println!("  spawn to socket connect          {:>9.3} ms", connected.as_secs_f64() * 1e3);
    println!("  spawn to first reply             {:>9.3} ms", first.as_secs_f64() * 1e3);
    println!(
        "  RSS after first reply: child {} KiB, host {} KiB",
        rss_kib(child.id()),
        rss_kib(std::process::id())
    );
    println!();
    header();
    for (size, text) in payloads() {
        let expect = text.to_uppercase();
        let mut samples = time_calls(n, n / 10, || assert_eq!(round_trip(&text), expect));
        report(&format!("subprocess, Unix socket, s-expression frames, {size}"), &mut samples);
    }
    println!();
    println!("RSS at exit: child {} KiB, host {} KiB", rss_kib(child.id()), rss_kib(std::process::id()));
    drop(stream);
    let _ = child.wait();
    let _ = std::fs::remove_file(&sock);
}

/// Spins on the calling thread until `stop`, reading the clock. Returns every gap between two
/// consecutive reads longer than 50 us as (start, length), in ns since `epoch`. If something
/// stopped this thread (a stop-the-world pause that included it, or the OS descheduling it), the
/// stop shows up as a gap.
fn watch_gaps(stop: &AtomicBool, epoch: Instant) -> Vec<(u64, u64)> {
    let mut gaps = Vec::new();
    let mut last = epoch.elapsed().as_nanos() as u64;
    while !stop.load(Ordering::Relaxed) {
        let now = epoch.elapsed().as_nanos() as u64;
        if now - last > 50_000 {
            gaps.push((last, now - last));
        }
        last = now;
    }
    gaps
}

/// For each interval (start, end) on the Racket thread, the part of it during which the host
/// thread was not running (the overlap with its gaps), as a fraction; returns (median, max).
fn stalled_fraction(intervals: &[(u64, u64)], gaps: &[(u64, u64)]) -> (f64, f64) {
    let mut fr: Vec<f64> = intervals
        .iter()
        .map(|&(s, e)| {
            let lost: u64 = gaps
                .iter()
                .map(|&(gs, gl)| (gs + gl).min(e).saturating_sub(gs.max(s)))
                .sum();
            lost as f64 / (e - s).max(1) as f64
        })
        .collect();
    fr.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (fr[fr.len() / 2], fr[fr.len() - 1])
}

fn gap_summary(gaps: &[(u64, u64)]) -> String {
    let max = gaps.iter().map(|g| g.1).max().unwrap_or(0);
    let total: u64 = gaps.iter().map(|g| g.1).sum();
    format!(
        "gaps >50us: {}, >1ms: {}, largest {:.3} ms, total {:.3} ms",
        gaps.len(),
        gaps.iter().filter(|g| g.1 > 1_000_000).count(),
        max as f64 / 1e6,
        total as f64 / 1e6
    )
}

fn gc() {
    let racket = RacketThread::spawn();
    let pid = std::process::id();
    let epoch = Instant::now();

    // Control: the Racket thread is idle (blocked on its channel). Whatever gaps the host thread
    // sees here are the OS scheduler and other load on the machine.
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        s.store(true, Ordering::Relaxed);
    });
    let gaps = watch_gaps(&stop, epoch);
    println!("host thread, Racket idle for 3 s: {}", gap_summary(&gaps));

    for live in [200_000isize, 2_000_000] {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let (tx, rx) = mpsc::channel();
        racket
            .jobs
            .send(Box::new(move |rt| {
                let build = rt.require("upcase.rkt", "build-heap!");
                let major = rt.require("upcase.rkt", "gc-major");
                let minor = rt.require("upcase.rkt", "gc-minor");
                let churn = rt.require("upcase.rkt", "churn");
                let heap = rt.require("upcase.rkt", "heap-bytes");
                rt.call_int(build, &[live]);
                let heap_bytes = rt.call_int(heap, &[]);
                let mut major_at = Vec::new();
                let majors = time_calls(20, 2, || {
                    let s = epoch.elapsed().as_nanos() as u64;
                    rt.call_int(major, &[]);
                    major_at.push((s, epoch.elapsed().as_nanos() as u64));
                });
                let major_at = major_at.split_off(2); // drop the warm-up calls
                let minors = time_calls(200, 2, || {
                    rt.call_int(minor, &[]);
                });
                // Allocation-heavy calls with no explicit collection: the collector runs when
                // it decides to, so slow calls are GC pauses as a command would see them.
                let churns = time_calls(2000, 20, || {
                    rt.call_int(churn, &[20_000]);
                });
                s.store(true, Ordering::Relaxed);
                tx.send((heap_bytes, majors, major_at, minors, churns)).unwrap();
            }))
            .unwrap();
        let gaps = watch_gaps(&stop, epoch);
        let (heap_bytes, mut majors, major_at, mut minors, mut churns) = rx.recv().unwrap();
        println!();
        println!(
            "live heap: {live} retained entries, current-memory-use {:.1} MiB, process RSS {} KiB",
            heap_bytes as f64 / 1048576.0,
            rss_kib(pid)
        );
        header();
        report("(collect-garbage 'major), on Racket thread", &mut majors);
        report("(collect-garbage 'minor), on Racket thread", &mut minors);
        report("(churn 20000) allocating call, on Racket thread", &mut churns);
        println!("host thread meanwhile: {}", gap_summary(&gaps));
        // If a collection stopped the host thread, every major collection would be covered by
        // one gap at least as long as the collection. This comparison holds up on a busy
        // machine, where the scheduler alone produces many shorter gaps.
        let shortest_major = major_at.iter().map(|&(s, e)| e - s).min().unwrap();
        let longest_gap_in_major = gaps
            .iter()
            .filter(|&&(gs, gl)| major_at.iter().any(|&(s, e)| gs < e && gs + gl > s))
            .map(|g| g.1)
            .max()
            .unwrap_or(0);
        println!(
            "shortest major collection {:.3} ms; longest host-thread gap overlapping any major collection {:.3} ms",
            shortest_major as f64 / 1e6,
            longest_gap_in_major as f64 / 1e6
        );
        let (med, max) = stalled_fraction(&major_at, &gaps);
        println!(
            "share of each major collection during which the host thread was stopped: median {:.1}%, max {:.1}%",
            med * 100.0,
            max * 100.0
        );
    }
}

/// Does the embedded runtime collect garbage on its own when it is only entered through short
/// racket_apply calls? Compare with the child's RSS in `subproc`, which does the same work.
///
/// `mode`: "sexp" calls frame-text->reply-text (ports, reader, printer); "native" calls the
/// one-primitive `upcase`; "native-minor" is "native" plus an explicit minor collection every
/// 1000 calls.
fn mem(n: usize, mode: &str) {
    let racket = RacketThread::spawn();
    let pid = std::process::id();
    let text = "abcdefgh".repeat(512);
    let (sexp, minor_every) = match mode {
        "sexp" => (true, 0),
        "native" => (false, 0),
        "native-minor" => (false, 1000),
        _ => panic!("mem mode must be sexp, native or native-minor"),
    };
    println!("mode {mode}: rounds of {n} in-process calls with a 4 KiB payload");
    println!("| {:>5} | {:>12} | {:>22} | {:>24} |", "round", "RSS MiB", "current-memory-use MiB", "current-gc-milliseconds");
    for round in 0..=10 {
        let t = text.clone();
        let (heap, gc_ms) = racket.run(move |rt| {
            let handle = rt.require("upcase.rkt", "frame-text->reply-text");
            let up = rt.require("upcase.rkt", "upcase");
            let minor = rt.require("upcase.rkt", "gc-minor");
            let heap = rt.require("upcase.rkt", "heap-bytes");
            let gc_ms = rt.require("upcase.rkt", "gc-ms");
            let mut req = String::new();
            if round > 0 {
                for i in 0..n {
                    if sexp {
                        write_request(&t, &mut req);
                        rt.call_str(handle, &req);
                    } else {
                        rt.call_str(up, &t);
                    }
                    if minor_every > 0 && i % minor_every == 0 {
                        rt.call_int(minor, &[]);
                    }
                }
            }
            (rt.call_int(heap, &[]), rt.call_int(gc_ms, &[]))
        });
        println!(
            "| {:>5} | {:>12.1} | {:>22.1} | {:>24} |",
            round,
            rss_kib(pid) as f64 / 1024.0,
            heap as f64 / 1048576.0,
            gc_ms
        );
    }
    let (heap, gc_ms, took) = racket.run(|rt| {
        let major = rt.require("upcase.rkt", "gc-major");
        let heap = rt.require("upcase.rkt", "heap-bytes");
        let gc_ms = rt.require("upcase.rkt", "gc-ms");
        let t = Instant::now();
        rt.call_int(major, &[]);
        let took = t.elapsed();
        (rt.call_int(heap, &[]), rt.call_int(gc_ms, &[]), took)
    });
    println!(
        "after an explicit (collect-garbage 'major) taking {:.1} ms: RSS {:.1} MiB, current-memory-use {:.1} MiB, gc ms {}",
        took.as_secs_f64() * 1e3,
        rss_kib(pid) as f64 / 1024.0,
        heap as f64 / 1048576.0,
        gc_ms
    );
}

/// Racket-level scheduling under racket_apply. `on_main` boots Racket on the process's main
/// thread instead of a spawned one; `ticker` starts a second Racket (green) thread first.
fn sched(on_main: bool, ticker: bool) {
    // A call that never returns would otherwise hang the probe.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(5));
        println!("TIMEOUT: the step above had not returned from racket_apply after 5 s");
        std::process::exit(3);
    });
    let body = move |rt: &Racket| {
        let count = rt.require("upcase.rkt", "ticker-count");
        let spin = rt.require("upcase.rkt", "spin-ms");
        let sleep = rt.require("upcase.rkt", "sleep-ms");
        if ticker {
            let spawn = rt.require("upcase.rkt", "spawn-ticker!");
            rt.call_int(spawn, &[]);
            println!("spawned a green thread that ticks every 1 ms; count {}", rt.call_int(count, &[]));
        }
        std::thread::sleep(Duration::from_millis(300));
        println!("after 300 ms with the host outside racket_apply: count {}", rt.call_int(count, &[]));
        let t = Instant::now();
        rt.call_int(spin, &[300]);
        println!(
            "(spin-ms 300), a (sleep 0) loop inside racket_apply, took {:.1} ms: count {}",
            t.elapsed().as_secs_f64() * 1e3,
            rt.call_int(count, &[])
        );
        println!("calling (sleep 0.3) inside racket_apply ...");
        let t = Instant::now();
        rt.call_int(sleep, &[300]);
        println!(
            "(sleep 0.3) inside racket_apply took {:.1} ms: count {}",
            t.elapsed().as_secs_f64() * 1e3,
            rt.call_int(count, &[])
        );
    };
    println!(
        "Racket booted on {} thread, {} ticker thread",
        if on_main { "the main" } else { "a spawned" },
        if ticker { "with" } else { "without" }
    );
    if on_main {
        let (rt, _) = Racket::boot();
        body(&rt);
    } else {
        RacketThread::spawn().run(body);
    }
}

/// `struct sigaction` on macOS (handler, 32-bit mask, flags).
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct SigAction {
    handler: usize,
    mask: u32,
    flags: c_int,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
}

/// What booting Racket changes in the host process: signal dispositions and OS threads.
#[cfg(target_os = "macos")]
fn host() {
    let dispositions = || -> Vec<SigAction> {
        (1..32)
            .map(|sig| {
                let mut old = SigAction::default();
                // SAFETY: a null `act` only queries the current disposition.
                unsafe { sigaction(sig, std::ptr::null(), &mut old) };
                old
            })
            .collect()
    };
    let threads = || {
        let out = Command::new("/bin/ps")
            .args(["-M", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout).lines().count().saturating_sub(1)
    };
    let before = dispositions();
    let threads_before = threads();
    let racket = RacketThread::spawn();
    let after = dispositions();
    println!(
        "OS threads: {threads_before} before racket_boot, {} after (one of them is the thread that booted Racket)",
        threads()
    );
    let mut changed = 0;
    for (i, (b, a)) in before.iter().zip(&after).enumerate() {
        if b != a {
            changed += 1;
            println!(
                "signal {:>2}: handler {:#x} -> {:#x}, flags {:#x} -> {:#x}",
                i + 1,
                b.handler,
                a.handler,
                b.flags,
                a.flags
            );
        }
    }
    println!("{changed} signal dispositions changed by racket_boot (handler 0 = default, 1 = ignore)");
    racket.run(|rt| {
        let major = rt.require("upcase.rkt", "gc-major");
        rt.call_int(major, &[]);
    });
    println!("OS threads after one major collection: {}", threads());
}

#[cfg(not(target_os = "macos"))]
fn host() {
    println!("host probe is macOS-only");
}

fn raise() {
    let racket = RacketThread::spawn();
    let msg = racket.run(|rt| {
        let safe = rt.require("upcase.rkt", "safe-div");
        rt.call_int_str(safe, &[1, 0])
    });
    println!("safe-div 1 0 (exception caught in Racket) returned: {msg:?}");
    println!("calling unsafe-div 1 0 (exception escapes racket_apply) ...");
    let r = racket.run(|rt| {
        let unsafe_div = rt.require("upcase.rkt", "unsafe-div");
        // SAFETY: deliberately violating "must not raise" to record what happens.
        unsafe {
            let args = Scons(edom_fixnum(1), Scons(edom_fixnum(0), edom_nil()));
            let r = racket_apply(unsafe_div.0, args);
            format!("racket_apply returned {r:?}")
        }
    });
    println!("{r}");
    let again = racket.run(|rt| {
        let up = rt.require("upcase.rkt", "upcase");
        rt.call_str(up, "still alive")
    });
    println!("next call after the escape returned: {again:?}");
}

fn xthread() {
    let racket = RacketThread::spawn();
    let up = racket.run(|rt| rt.require("upcase.rkt", "upcase").0 as usize);
    println!("calling racket_apply from a second OS thread after Sactivate_thread ...");
    let h = std::thread::spawn(move || {
        // SAFETY: deliberately outside the documented contract, to record what happens. The
        // boot thread is parked on its channel, so nothing else is running Racket code.
        unsafe {
            let was_new = Sactivate_thread();
            let text = "hello world";
            let mut ok = 0u32;
            for _ in 0..1000 {
                let s = Sstring_utf8(text.as_ptr().cast(), text.len() as isize);
                let r = edom_car(racket_apply(up as Ptr, Scons(s, edom_nil())));
                ok += u32::from(edom_is_string(r) != 0 && edom_string_length(r) == 11);
            }
            Sdeactivate_thread();
            (was_new, ok)
        }
    });
    match h.join() {
        Ok((was_new, ok)) => println!("Sactivate_thread returned {was_new}; {ok}/1000 calls returned an 11-char string"),
        Err(_) => println!("second thread panicked"),
    }
    let again = racket.run(move |rt| rt.call_str(Proc(up as Ptr), "boot thread still works"));
    println!("boot thread afterwards: {again:?}");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let n = |default: usize| args.get(2).and_then(|s| s.parse().ok()).unwrap_or(default);
    match args.get(1).map(String::as_str) {
        Some("inproc") => inproc(n(100_000)),
        Some("subproc") => subproc(n(100_000)),
        Some("gc") => gc(),
        Some("mem") => mem(20_000, args.get(2).map_or("sexp", String::as_str)),
        Some("sched") => sched(
            args.iter().any(|a| a == "main"),
            !args.iter().any(|a| a == "noticker"),
        ),
        Some("host") => host(),
        Some("raise") => raise(),
        Some("xthread") => xthread(),
        _ => {
            eprintln!("usage: embed-racket inproc|subproc|gc|mem|sched|host|raise|xthread [N]");
            std::process::exit(2);
        }
    }
}
