//! Saves written off the editor's thread (FILES-0020).
//!
//! A save on the editor's thread cost 35 to 60 ms on APFS: the temporary file and the
//! directory are each flushed to the disk (`F_FULLFSYNC`) before the save returns. In the
//! owner's run ([`Editor::set_save_writer`]) a save takes the buffer's text (a rope, shared,
//! not copied), checks what can be checked at once (the file is a regular file and not
//! write-protected, the question of a file changed on disk), and hands the text to the
//! thread `edom-save`, which encodes it, writes it atomically and flushes it. The buffer is
//! saved when the file is: its modified flag clears, as of the text that was written, when
//! the thread's report is applied in [`Editor::poll_background`], and only then do "Wrote
//! ..." and what follows a save (the undo history, packages' after-save work) happen.
//!
//! While a buffer's save is being written, the watcher's reports about its file are not
//! taken for someone else's change, and a second save does not ask whether to write over
//! a file changed on disk: the change is the first save's. Saves are written in the order
//! they were made. Tests write on the caller's thread, as before.
//!
//! No wait for it lasts longer than [`SAVE_WAIT_LIMIT`]: a save to a volume that stopped
//! answering is left to finish, the operation that waited fails, and saves of other files
//! go to a thread of their own (spec/core/files.md#R86).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use edom_protocol::BufferId;

use crate::browse::BackgroundWaker;
use crate::fs::{FileAccess, FsError, Metadata};

/// A save handed to the thread.
#[derive(Clone)]
pub(crate) struct SaveJob {
    pub(crate) buffer: BufferId,
    pub(crate) path: PathBuf,
    pub(crate) rope: ropey::Rope,
    pub(crate) line_ending: crate::files::LineEnding,
    /// The buffer's undo state the text is of: saved when the write is done.
    pub(crate) state: Option<usize>,
}

/// What the thread reports of a save.
pub(crate) struct SaveDone {
    pub(crate) job: SaveJob,
    pub(crate) result: Result<SaveWritten, FsError>,
}

/// A save written: its lines, bytes and hash, and the file as it was right after.
pub(crate) struct SaveWritten {
    pub(crate) written: crate::files::Written,
    pub(crate) metadata: Option<Metadata>,
}

enum Job {
    Save(SaveJob),
    Flush(Sender<()>),
}

/// How long a save may take before it counts as stuck: a wait for it gives up then, and
/// later saves of other files go to a writer of their own (spec/core/files.md#R86).
pub(crate) const SAVE_WAIT_LIMIT: Duration = Duration::from_secs(2);

/// A save handed over and not reported, kept so that one never reported can be said
/// failed (R74) and one that takes too long can be named (R86).
struct InFlight {
    job: SaveJob,
    sent: Instant,
}

/// One writing thread and the saves handed to it, in order.
struct Lane {
    /// `None` once the lane takes no more saves (it is stuck, or finishing).
    jobs: Option<Sender<Job>>,
    /// In a mutex only so that the editor stays `Sync`.
    done: Mutex<Receiver<SaveDone>>,
    thread: Option<std::thread::JoinHandle<()>>,
    in_flight: VecDeque<InFlight>,
}

/// The threads that write saves, and the saves being written. Saves go to one thread, in
/// the order they are made; when one of its saves takes longer than [`SAVE_WAIT_LIMIT`]
/// (a network volume that stopped answering) that thread is left to finish it and a new
/// one takes the saves of other buffers.
pub(crate) struct SaveWriter {
    files: FileAccess,
    current: Lane,
    /// Lanes left with a save that does not finish; gone once it has.
    stuck: Vec<Lane>,
    waker: Arc<Mutex<Option<BackgroundWaker>>>,
    /// The saves of each buffer handed over and not yet applied.
    pending: HashMap<BufferId, usize>,
}

/// Why a save was not handed over.
pub(crate) enum Refused {
    /// The writing thread is gone.
    Gone,
    /// An earlier save of the buffer does not finish ([`SAVE_WAIT_LIMIT`]): a second one
    /// would race it.
    Stuck,
}

/// What a wait that gave up leaves: the reports that did come, and the paths still being
/// written.
pub(crate) struct StillWriting {
    pub(crate) done: Vec<SaveDone>,
    pub(crate) paths: Vec<PathBuf>,
}

impl std::fmt::Debug for SaveWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaveWriter")
            .field("pending", &self.pending)
            .field("stuck", &self.stuck.len())
            .finish_non_exhaustive()
    }
}

impl Lane {
    fn start(files: FileAccess, wake: Arc<Mutex<Option<BackgroundWaker>>>) -> Option<Lane> {
        let (jobs, inbox) = channel::<Job>();
        let (report, done) = channel::<SaveDone>();
        let thread = std::thread::Builder::new()
            .name("edom-save".to_owned())
            .spawn(move || {
                while let Ok(job) = inbox.recv() {
                    match job {
                        Job::Save(job) => {
                            // A panic in one save is that save's failure, and the writer
                            // goes on to the next (spec/core/files.md#R74).
                            let written =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    crate::files::write_rope_to(
                                        &files,
                                        &job.rope,
                                        &job.path,
                                        job.line_ending,
                                    )
                                }))
                                .unwrap_or_else(|_| {
                                    Err(FsError::new(
                                        crate::fs::FsErrorKind::Other,
                                        "an internal error (logged)",
                                    ))
                                });
                            let result = written.map(|written| SaveWritten {
                                written,
                                metadata: files.metadata(&job.path).ok(),
                            });
                            if report.send(SaveDone { job, result }).is_err() {
                                return;
                            }
                            let waker = wake.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(waker) = waker.as_ref() {
                                waker();
                            }
                        }
                        Job::Flush(answer) => {
                            let _ = answer.send(());
                        }
                    }
                }
            })
            .ok()?;
        Some(Lane {
            jobs: Some(jobs),
            done: Mutex::new(done),
            thread: Some(thread),
            in_flight: VecDeque::new(),
        })
    }

    fn gone(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// The reports that came, in order; with the thread gone, every save it was handed and
    /// never reported is reported failed (spec/core/files.md#R74).
    fn take_done(&mut self) -> Vec<SaveDone> {
        let gone = self.gone();
        let mut done: Vec<SaveDone> = self
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .try_iter()
            .collect();
        for _ in &done {
            self.in_flight.pop_front();
        }
        if gone {
            done.extend(self.in_flight.drain(..).map(|lost| SaveDone {
                job: lost.job,
                result: Err(FsError::new(
                    crate::fs::FsErrorKind::Other,
                    "the save writer stopped before writing it",
                )),
            }));
        }
        done
    }

    /// The oldest save not reported has been written for longer than the limit.
    fn stuck(&self, now: Instant) -> bool {
        self.in_flight
            .front()
            .is_some_and(|first| now.saturating_duration_since(first.sent) >= SAVE_WAIT_LIMIT)
    }

    fn writing(&self, buffer: BufferId) -> bool {
        self.in_flight.iter().any(|f| f.job.buffer == buffer)
    }
}

impl SaveWriter {
    pub(crate) fn start(files: FileAccess, waker: Option<BackgroundWaker>) -> Option<SaveWriter> {
        let waker = Arc::new(Mutex::new(waker));
        let current = Lane::start(files.clone(), waker.clone())?;
        Some(SaveWriter {
            files,
            current,
            stuck: Vec::new(),
            waker,
            pending: HashMap::new(),
        })
    }

    pub(crate) fn set_waker(&self, waker: BackgroundWaker) {
        *self.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker);
    }

    /// Leave the current lane to its stuck save and start another (R86).
    fn retire_if_stuck(&mut self, now: Instant) {
        if !self.current.stuck(now) {
            return;
        }
        let Some(fresh) = Lane::start(self.files.clone(), self.waker.clone()) else {
            return;
        };
        let mut old = std::mem::replace(&mut self.current, fresh);
        // It takes no more saves; its thread ends once the stuck one is done.
        old.jobs = None;
        self.stuck.push(old);
    }

    /// Hand a save over, unless the thread is gone or an earlier save of the buffer does
    /// not finish.
    pub(crate) fn send(&mut self, job: SaveJob) -> Result<(), Refused> {
        let now = Instant::now();
        self.retire_if_stuck(now);
        if self.stuck.iter().any(|lane| lane.writing(job.buffer)) {
            return Err(Refused::Stuck);
        }
        let Some(jobs) = self.current.jobs.as_ref() else {
            return Err(Refused::Gone);
        };
        let buffer = job.buffer;
        let kept = job.clone();
        match jobs.send(Job::Save(job)) {
            Ok(()) => {
                *self.pending.entry(buffer).or_default() += 1;
                self.current.in_flight.push_back(InFlight {
                    job: kept,
                    sent: now,
                });
                Ok(())
            }
            Err(_) => Err(Refused::Gone),
        }
    }

    /// Whether a save of `buffer` is being written.
    pub(crate) fn writing(&self, buffer: BufferId) -> bool {
        self.pending.contains_key(&buffer)
    }

    /// The paths whose saves have taken longer than [`SAVE_WAIT_LIMIT`] so far.
    pub(crate) fn stuck_paths(&self, now: Instant) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for lane in self.stuck.iter().chain(std::iter::once(&self.current)) {
            for f in &lane.in_flight {
                if now.saturating_duration_since(f.sent) >= SAVE_WAIT_LIMIT
                    && !paths.contains(&f.job.path)
                {
                    paths.push(f.job.path.clone());
                }
            }
        }
        paths
    }

    /// The saves written since last asked (and those a thread that is gone never wrote,
    /// as failures), in the order they were made.
    pub(crate) fn take_done(&mut self) -> Vec<SaveDone> {
        let mut done = Vec::new();
        for lane in &mut self.stuck {
            done.extend(lane.take_done());
        }
        // A stuck lane whose save finished has nothing more to do.
        self.stuck.retain(|lane| !lane.in_flight.is_empty());
        done.extend(self.current.take_done());
        if self.current.gone() {
            // Saves are written here from now on, or by a new thread.
            self.current.jobs = None;
        }
        for d in &done {
            self.forget(d.job.buffer);
        }
        done
    }

    fn forget(&mut self, buffer: BufferId) {
        if let Some(n) = self.pending.get_mut(&buffer) {
            *n -= 1;
            if *n == 0 {
                self.pending.remove(&buffer);
            }
        }
    }

    /// Wait at most `limit` until every save handed over is written, and take their
    /// reports; a save that does not finish by then (or one left on a stuck thread) is a
    /// [`StillWriting`], whose reports are still to be applied (R86).
    pub(crate) fn wait(&mut self, limit: Duration) -> Result<Vec<SaveDone>, StillWriting> {
        if self.pending.is_empty() {
            return Ok(self.take_done());
        }
        let until = Instant::now() + limit;
        if !self.current.in_flight.is_empty() {
            if let Some(jobs) = self.current.jobs.as_ref() {
                let (answer, answered) = channel();
                if jobs.send(Job::Flush(answer)).is_ok() {
                    let _ = answered.recv_timeout(limit);
                }
            }
        }
        let mut done = Vec::new();
        loop {
            done.extend(self.take_done());
            let paths = self.in_flight_paths();
            if paths.is_empty() {
                return Ok(done);
            }
            if Instant::now() >= until {
                return Err(StillWriting { done, paths });
            }
            // What is left is on a stuck lane, or the flush's answer was missed.
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Every path a save is being written to.
    fn in_flight_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for lane in self.stuck.iter().chain(std::iter::once(&self.current)) {
            for f in &lane.in_flight {
                if !paths.contains(&f.job.path) {
                    paths.push(f.job.path.clone());
                }
            }
        }
        paths
    }

    /// Wait at most `limit` for the saves handed over and stop the threads. A thread still
    /// writing is left to the process's end; the reports of what it was writing are not
    /// had, and the buffers' auto-save data stays (R86).
    pub(crate) fn finish(mut self, limit: Duration) -> Vec<SaveDone> {
        let done = match self.wait(limit) {
            Ok(done) => done,
            Err(still) => still.done,
        };
        let finished = self.current.in_flight.is_empty();
        self.current.jobs = None;
        if finished {
            if let Some(thread) = self.current.thread.take() {
                let _ = thread.join();
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FileSystem, MemFs};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A file system whose writes under `/Volumes/stuck` wait until `release` is set: a
    /// network volume that stopped answering.
    struct Stalls {
        inner: Arc<MemFs>,
        release: Arc<AtomicBool>,
    }

    impl Stalls {
        fn hold(&self, path: &Path) {
            if path.starts_with("/Volumes/stuck") {
                while !self.release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    impl FileSystem for Stalls {
        fn metadata(&self, path: &Path) -> Result<Metadata, FsError> {
            self.inner.metadata(path)
        }
        fn read(&self, path: &Path, max_len: u64) -> Result<Vec<u8>, FsError> {
            self.inner.read(path, max_len)
        }
        fn read_dir(
            &self,
            path: &Path,
            max_entries: usize,
        ) -> Result<Vec<crate::fs::DirEntry>, FsError> {
            self.inner.read_dir(path, max_entries)
        }
        fn canonicalize(&self, path: &Path) -> Result<PathBuf, FsError> {
            self.inner.canonicalize(path)
        }
        fn create_new(&self, path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), FsError> {
            self.hold(path);
            self.inner.create_new(path, bytes, mode)
        }
        fn rename(&self, from: &Path, to: &Path) -> Result<(), FsError> {
            self.inner.rename(from, to)
        }
        fn remove_file(&self, path: &Path) -> Result<(), FsError> {
            self.inner.remove_file(path)
        }
        fn sync_dir(&self, path: &Path) -> Result<(), FsError> {
            self.inner.sync_dir(path)
        }
        fn home_dir(&self) -> Option<PathBuf> {
            self.inner.home_dir()
        }
        fn current_dir(&self) -> Option<PathBuf> {
            self.inner.current_dir()
        }
    }

    fn job(buffer: BufferId, path: &str) -> SaveJob {
        SaveJob {
            buffer,
            path: PathBuf::from(path),
            rope: ropey::Rope::from_str("text\n"),
            line_ending: crate::files::LineEnding::Lf,
            state: None,
        }
    }

    // spec: core/files#R74
    #[test]
    fn saves_a_writer_that_is_gone_never_wrote_are_reported_failed() {
        let (_report, done) = channel::<SaveDone>();
        let thread = std::thread::spawn(|| {});
        while !thread.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut lane = Lane {
            jobs: None,
            done: Mutex::new(done),
            thread: Some(thread),
            in_flight: VecDeque::from([InFlight {
                job: job(7, "/p/a.txt"),
                sent: Instant::now(),
            }]),
        };
        let reported = lane.take_done();
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].job.buffer, 7);
        let error = reported[0].result.as_ref().err().expect("a failure");
        assert!(error.message.contains("stopped"), "{}", error.message);
        assert!(lane.in_flight.is_empty());
    }

    // spec: core/files#R86
    #[test]
    fn a_save_that_does_not_finish_holds_up_neither_a_wait_nor_other_files() {
        let inner = Arc::new(MemFs::new());
        inner.add_dir("/Volumes/stuck");
        inner.add_dir("/home");
        let release = Arc::new(AtomicBool::new(false));
        let fs = Stalls {
            inner: inner.clone(),
            release: release.clone(),
        };
        let files = FileAccess::new(Arc::new(fs));
        let mut writer = SaveWriter::start(files, None).unwrap();
        assert!(writer.send(job(1, "/Volumes/stuck/a.txt")).is_ok());
        let started = Instant::now();
        let still = writer
            .wait(Duration::from_millis(200))
            .err()
            .expect("still being written");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(still.paths, vec![PathBuf::from("/Volumes/stuck/a.txt")]);
        // Once it has taken longer than the limit, other files' saves go on without it.
        std::thread::sleep(SAVE_WAIT_LIMIT);
        assert_eq!(
            writer.stuck_paths(Instant::now()),
            vec![PathBuf::from("/Volumes/stuck/a.txt")]
        );
        assert!(writer.send(job(2, "/home/b.txt")).is_ok());
        // A second save of the stuck buffer would race the first.
        assert!(matches!(
            writer.send(job(1, "/Volumes/stuck/a.txt")),
            Err(Refused::Stuck)
        ));
        let mut wrote_b = false;
        for _ in 0..400 {
            if writer
                .take_done()
                .iter()
                .any(|d| d.job.buffer == 2 && d.result.is_ok())
            {
                wrote_b = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wrote_b, "b.txt was held up by a.txt");
        assert_eq!(
            inner.file("/home/b.txt").as_deref(),
            Some(b"text\n".as_slice())
        );
        // The volume answers again: a.txt is written and reported.
        release.store(true, Ordering::SeqCst);
        let done = writer.wait(Duration::from_secs(10));
        let done = match done {
            Ok(done) => done,
            Err(still) => panic!("still writing {:?}", still.paths),
        };
        assert!(done.iter().all(|d| d.result.is_ok()));
        assert!(!writer.writing(1) && !writer.writing(2));
    }
}
