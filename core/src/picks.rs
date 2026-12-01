//! What the owner picks from lists, remembered so that lists offer it first (decisions 0049
//! and 0200), as vertico's history sorting does (`vertico-sort-history-alpha`).
//!
//! Each kind of list has a name (`commands`, `file`, `variable`, `lsp:rust`, …): a prompt
//! has one by its category or history, or names it with [`crate::Prompt::sorted_by_use`]
//! (decision 0200); a popup uses [`Editor::record_pick`] and [`Editor::pick_order`]. A list
//! orders the candidates the owner picked before the rest, most recent first, then the rest
//! as the list has them. With input the match's tier comes before this, and the score after
//! it ([`crate::matching`]).
//!
//! The picks are kept in a file beside the session (`picks`), written in the background a
//! moment after a pick; a run without one keeps them in memory only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use edom_protocol::{Sexp, WireError};

use crate::editor::Editor;
use crate::fs::FileAccess;

/// A list remembers at most this many picks; the least recent go first.
pub const PER_LIST: usize = 200;
/// At most this many lists are remembered; the one picked from least recently goes.
pub const LISTS: usize = 100;
/// The list every file prompt shares, and every file opened is recorded in: absolute paths
/// (decision 0200).
pub const FILES: &str = "file";
/// A pick not repeated for this many days is forgotten.
pub const FORGET_DAYS: u64 = 365;
const DAY: u64 = 24 * 60 * 60;
const FILE_LIMIT: u64 = 16 * 1024 * 1024;
const VERSION: i64 = 1;
const WRITE_DELAY: Duration = Duration::from_secs(2);

/// One remembered pick.
#[derive(Debug, Clone, PartialEq)]
struct Pick {
    text: String,
    /// Orders picks in time: higher is more recent.
    seq: u64,
    /// When it was last picked, in seconds since 1970.
    last: u64,
    /// How many times it was picked. Kept in the file; the order is by recency alone.
    uses: u32,
}

/// The places of a list's remembered picks: text to place, 0 first.
pub type PickOrder = Arc<HashMap<String, u32>>;

#[derive(Default)]
pub(crate) struct Picks {
    lists: HashMap<String, Vec<Pick>>,
    seq: u64,
    file: Option<PathBuf>,
    /// The file could not be read: it is left as it is.
    keep_file: bool,
    writer: Option<Writer>,
}

impl Picks {
    fn record(&mut self, list: &str, text: &str, now: u64) {
        self.seq += 1;
        let seq = self.seq;
        if !self.lists.contains_key(list) && self.lists.len() >= LISTS {
            let oldest = self
                .lists
                .iter()
                .min_by_key(|(_, picks)| picks.iter().map(|p| p.seq).max().unwrap_or(0))
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                self.lists.remove(&oldest);
            }
        }
        let picks = self.lists.entry(list.to_owned()).or_default();
        match picks.iter_mut().find(|p| p.text == text) {
            Some(pick) => {
                pick.uses = pick.uses.saturating_add(1);
                pick.seq = seq;
                pick.last = now;
            }
            None => picks.push(Pick {
                text: text.to_owned(),
                seq,
                last: now,
                uses: 1,
            }),
        }
        prune(picks, now);
    }

    fn order(&self, list: &str, now: u64) -> HashMap<String, u32> {
        let Some(picks) = self.lists.get(list) else {
            return HashMap::new();
        };
        let mut by_recency: Vec<&Pick> = picks
            .iter()
            .filter(|p| now.saturating_sub(p.last) <= FORGET_DAYS * DAY)
            .collect();
        by_recency.sort_by_key(|p| std::cmp::Reverse(p.seq));
        by_recency
            .iter()
            .enumerate()
            .map(|(place, pick)| (pick.text.clone(), place as u32))
            .collect()
    }

    fn text(&self) -> String {
        let mut out =
            String::from(";; What the owner picked from lists (decision 0049). Written by edom.\n");
        out.push_str(&format!(
            "(edom-picks (version {VERSION}) (seq {})",
            self.seq
        ));
        let mut names: Vec<&String> = self.lists.keys().collect();
        names.sort();
        for name in names {
            let mut items = vec![Sexp::sym("list"), Sexp::str(name.as_str())];
            for pick in &self.lists[name] {
                items.push(Sexp::list([
                    Sexp::str(pick.text.as_str()),
                    Sexp::Int(pick.seq as i64),
                    Sexp::Int(pick.last as i64),
                    Sexp::Int(i64::from(pick.uses)),
                ]));
            }
            out.push_str("\n  ");
            out.push_str(&Sexp::list(items).to_string());
        }
        out.push_str(")\n");
        out
    }

    fn read(&mut self, text: &str, now: u64) -> Result<(), String> {
        let body: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with(";;"))
            .collect::<Vec<_>>()
            .join("\n");
        let sexp = Sexp::parse(&body).map_err(|e| e.to_string())?;
        let items = match sexp.as_list() {
            Some([head, rest @ ..]) if head.as_sym() == Some("edom-picks") => rest,
            _ => return Err("it does not start with (edom-picks".to_owned()),
        };
        let mut lists = HashMap::new();
        let mut seq = 0;
        for item in items {
            let Some([head, rest @ ..]) = item.as_list() else {
                continue;
            };
            match head.as_sym() {
                Some("version") => {
                    // Any version up to this build's, as the session and the history
                    // files are read.
                    match rest.first().and_then(Sexp::as_int) {
                        Some(version) if version <= VERSION => {}
                        Some(version) => {
                            return Err(format!(
                                "written by a newer version (format {version}, this build \
                                 reads {VERSION})"
                            ));
                        }
                        None => return Err("it has no version".to_owned()),
                    }
                }
                Some("seq") => seq = rest.first().and_then(Sexp::as_int).unwrap_or(0) as u64,
                Some("list") => {
                    let Some((name, picks)) = rest.split_first() else {
                        continue;
                    };
                    let Some(name) = name.as_str() else {
                        continue;
                    };
                    let mut list: Vec<Pick> = picks
                        .iter()
                        .filter_map(|p| match p.as_list()? {
                            [text, seq, last, uses] => Some(Pick {
                                text: text.as_str()?.to_owned(),
                                seq: u64::try_from(seq.as_int()?).ok()?,
                                last: u64::try_from(last.as_int()?).ok()?,
                                uses: u32::try_from(uses.as_int()?).ok()?,
                            }),
                            _ => None,
                        })
                        .collect();
                    prune(&mut list, now);
                    if !list.is_empty() {
                        lists.insert(name.to_owned(), list);
                    }
                }
                _ => {}
            }
        }
        let highest = lists
            .values()
            .flatten()
            .map(|p: &Pick| p.seq)
            .max()
            .unwrap_or(0);
        self.seq = seq.max(highest);
        self.lists = lists;
        Ok(())
    }
}

/// Forget picks not repeated for [`FORGET_DAYS`], and the least recent beyond
/// [`PER_LIST`].
fn prune(picks: &mut Vec<Pick>, now: u64) {
    picks.retain(|p| now.saturating_sub(p.last) <= FORGET_DAYS * DAY);
    if picks.len() <= PER_LIST {
        return;
    }
    picks.sort_by_key(|p| std::cmp::Reverse(p.seq));
    picks.truncate(PER_LIST);
}

enum Job {
    Save(String),
    Flush(Sender<()>),
}

/// The thread that writes a file of the owner's (the picks; the minibuffer's histories,
/// [`crate::savehist`]) with owner-only permissions, a moment after the last change.
pub(crate) struct Writer {
    jobs: Sender<Job>,
}

impl Writer {
    /// Write `file` from now on; `what` names it in a failure's message and the thread's
    /// name (`edom-picks`).
    pub(crate) fn start(files: FileAccess, file: PathBuf, what: &'static str) -> Option<Writer> {
        let (jobs, inbox) = channel::<Job>();
        let write = move |text: &str| {
            if let Some(dir) = file.parent() {
                if files.metadata(dir).is_err() {
                    let _ = files.create_dir_all(dir);
                }
            }
            if let Err(error) = files.write_private_here(&file, text.as_bytes()) {
                // Shown in edom too, once a run (spec/shell/app.md#R115).
                edom_protocol::log::lost(
                    what,
                    format!(
                        "edom: cannot write the {what} to {}: {error}",
                        file.display()
                    ),
                    format!(
                        "The {what} are not being saved: cannot write {}: {error}",
                        file.display()
                    ),
                );
            }
        };
        std::thread::Builder::new()
            .name(format!("edom-{what}"))
            .spawn(move || {
                let mut waiting: Option<String> = None;
                loop {
                    let job = match waiting.is_some() {
                        true => match inbox.recv_timeout(WRITE_DELAY) {
                            Ok(job) => Some(job),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => {
                                if let Some(text) = waiting.take() {
                                    write(&text);
                                }
                                return;
                            }
                        },
                        false => match inbox.recv() {
                            Ok(job) => Some(job),
                            Err(_) => return,
                        },
                    };
                    match job {
                        Some(Job::Save(text)) => waiting = Some(text),
                        Some(Job::Flush(done)) => {
                            if let Some(text) = waiting.take() {
                                write(&text);
                            }
                            let _ = done.send(());
                        }
                        None => {
                            if let Some(text) = waiting.take() {
                                write(&text);
                            }
                        }
                    }
                }
            })
            .ok()
            .map(|_| Writer { jobs })
    }

    /// Write `text` a moment from now, unless newer text comes first.
    pub(crate) fn save(&self, text: String) {
        let _ = self.jobs.send(Job::Save(text));
    }

    /// Write what is waiting now, and return once it is written, waiting at most `max` (a quit's bounded steps,
    /// spec/shell/app.md#R112). Returns whether it was written.
    pub(crate) fn flush_within(&self, max: std::time::Duration) -> bool {
        let (done, wait) = channel();
        self.jobs.send(Job::Flush(done)).is_ok() && wait.recv_timeout(max).is_ok()
    }
}

impl Editor {
    /// Keep the picks in `file` (beside the session), reading what it holds; `None` keeps
    /// them in memory only. A file that cannot be read is left alone, and picks made now
    /// last until edom quits.
    pub fn set_picks_file(&mut self, file: Option<PathBuf>) -> Result<(), WireError> {
        self.picks_flush();
        self.picks.writer = None;
        self.picks.file = file.clone();
        self.picks.keep_file = false;
        let Some(file) = file else {
            return Ok(());
        };
        let text = match self.broker.files().read(&file, FILE_LIMIT) {
            Ok(bytes) => String::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_owned()),
            Err(error) if error.kind == crate::fs::FsErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.message),
        };
        let read = text.and_then(|text| match text.is_empty() {
            true => Ok(()),
            false => self.picks.read(&text, self.now()),
        });
        match read {
            Ok(()) => {
                self.picks.writer = Writer::start(self.broker.files().clone(), file, "picks");
                Ok(())
            }
            Err(why) => {
                self.picks.keep_file = true;
                Err(WireError::new(
                    crate::FILE_ERROR,
                    format!(
                        "The picks in {} were not read: {why}; the file is kept as it is",
                        file.display()
                    ),
                ))
            }
        }
    }

    /// Write the picks now if a write is waiting.
    pub fn picks_flush(&self) {
        self.picks_flush_within(crate::FLUSH_WAIT_MAX);
    }

    /// [`Editor::picks_flush`], waiting at most `max` (spec/shell/app.md#R112).
    pub fn picks_flush_within(&self, max: std::time::Duration) -> bool {
        self.picks
            .writer
            .as_ref()
            .is_none_or(|w| w.flush_within(max))
    }

    /// Remember that `text` was picked from the list `list`.
    pub fn record_pick(&mut self, list: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        let now = self.now();
        self.picks.record(list, text, now);
        if self.picks.keep_file {
            return;
        }
        if let Some(writer) = &self.picks.writer {
            let _ = writer.jobs.send(Job::Save(self.picks.text()));
        }
    }

    /// The places of the list `list`'s remembered picks, 0 first: what a list sorts its
    /// candidates by after the tier of their match.
    pub fn pick_order(&self, list: &str) -> PickOrder {
        Arc::new(self.picks.order(list, self.now()))
    }

    /// For each of `texts`, its place in [`Editor::pick_order`] (`u32::MAX` if never
    /// picked); empty if nothing was picked from `list`.
    pub fn picked_places<S: AsRef<str>>(&self, list: &str, texts: &[S]) -> Vec<u32> {
        let order = self.picks.order(list, self.now());
        places(&order, texts)
    }
}

impl Editor {
    /// How a file answer is remembered in [`FILES`]: its absolute path, without a final
    /// `/`, the input expanded against `dir`. `None` for a remote name, which is kept as
    /// the prompt shows it nowhere.
    pub(crate) fn file_pick_text(&self, answer: &str, dir: &Path) -> Option<String> {
        let path = self.local_completion_dir(answer, dir)?;
        let text = path.to_str()?.trim_end_matches('/');
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// For each of `candidates` (entries of the directory the input's `base` names, from
    /// `dir`), its place among the files picked at file prompts and opened ([`FILES`]) in
    /// that directory, most recent first; empty when none was.
    pub(crate) fn file_pick_places(
        &self,
        dir: &Path,
        base: &str,
        candidates: &[crate::Candidate],
    ) -> Vec<u32> {
        let Some(listed) = self.local_completion_dir(base, dir) else {
            return Vec::new();
        };
        let order = self.picks.order(FILES, self.now());
        let here: HashMap<&str, u32> = order
            .iter()
            .filter_map(|(text, place)| {
                let path = Path::new(text);
                let name = path.file_name()?.to_str()?;
                (path.parent()? == listed).then_some((name, *place))
            })
            .collect();
        if here.is_empty() {
            return Vec::new();
        }
        candidates
            .iter()
            .map(|c| {
                let name = c.text.trim_end_matches('/');
                here.get(name).copied().unwrap_or(u32::MAX)
            })
            .collect()
    }

    /// `typed` expanded against `dir` when it names a path here, `None` for a remote name.
    fn local_completion_dir(&self, typed: &str, dir: &Path) -> Option<PathBuf> {
        let start = &typed[crate::remote::name::typed_start(typed)..];
        if crate::remote::FileName::looks_remote(start) || Editor::remote_base_len(start).is_some()
        {
            return None;
        }
        Some(self.expand_path(typed, dir))
    }
}

/// For each of `texts`, its place in `order`; empty when `order` is.
pub(crate) fn places<S: AsRef<str>>(order: &HashMap<String, u32>, texts: &[S]) -> Vec<u32> {
    if order.is_empty() {
        return Vec::new();
    }
    texts
        .iter()
        .map(|t| order.get(t.as_ref()).copied().unwrap_or(u32::MAX))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn order(picks: &Picks, list: &str, now: u64) -> Vec<String> {
        let mut all: Vec<(String, u32)> = picks.order(list, now).into_iter().collect();
        all.sort_by_key(|(_, place)| *place);
        all.into_iter().map(|(text, _)| text).collect()
    }

    // spec: core/session#R25, input/minibuffer#R32
    #[test]
    fn the_most_recent_come_first_however_often_the_others_were_picked() {
        let mut picks = Picks::default();
        for _ in 0..5 {
            picks.record("commands", "often", NOW);
        }
        for name in ["a", "b", "c", "d", "e", "f"] {
            picks.record("commands", name, NOW);
        }
        picks.record("commands", "g", NOW);
        // Newest first: `often`, picked five times before the rest, comes last.
        assert_eq!(
            order(&picks, "commands", NOW),
            ["g", "f", "e", "d", "c", "b", "a", "often"]
        );
        picks.record("commands", "often", NOW);
        assert_eq!(order(&picks, "commands", NOW)[0], "often");
        assert!(order(&picks, "themes", NOW).is_empty(), "lists are apart");
    }

    // spec: core/session#R25, input/minibuffer#R32
    #[test]
    fn old_picks_are_forgotten() {
        let mut picks = Picks::default();
        for _ in 0..4 {
            picks.record("files", "old", NOW - 120 * DAY);
        }
        picks.record("files", "new", NOW);
        assert_eq!(order(&picks, "files", NOW), ["new", "old"]);
        // A year without a pick: not offered first, even before the list is pruned.
        assert_eq!(order(&picks, "files", NOW + 300 * DAY), ["new"]);
        picks.record("files", "now", NOW + 400 * DAY);
        assert_eq!(order(&picks, "files", NOW + 400 * DAY), ["now"]);
    }

    // spec: core/session#R25, input/minibuffer#R32
    #[test]
    fn a_list_keeps_at_most_its_share() {
        let mut picks = Picks::default();
        for _ in 0..10 {
            picks.record("x", "often", NOW);
        }
        for i in 0..PER_LIST + 50 {
            picks.record("x", &format!("p{i}"), NOW);
        }
        let list = &picks.lists["x"];
        assert_eq!(list.len(), PER_LIST);
        assert!(
            !list.iter().any(|p| p.text == "often"),
            "the least recent goes, however often it was picked"
        );
        assert!(list.iter().any(|p| p.text == format!("p{}", PER_LIST + 49)));
        for i in 0..LISTS + 3 {
            picks.record(&format!("list{i}"), "a", NOW);
        }
        assert_eq!(picks.lists.len(), LISTS);
        assert!(
            !picks.lists.contains_key("x"),
            "the least recently used list goes"
        );
    }

    // spec: core/session#R25
    #[test]
    fn the_file_reads_back_what_was_written() {
        let mut picks = Picks::default();
        picks.record("commands", "find-file", NOW);
        picks.record("commands", "a \"quoted\" name", NOW);
        picks.record("lsp:rust", "println!", NOW);
        let text = picks.text();
        let mut again = Picks::default();
        again.read(&text, NOW).unwrap();
        assert_eq!(again.seq, picks.seq);
        assert_eq!(
            order(&again, "commands", NOW),
            order(&picks, "commands", NOW)
        );
        assert_eq!(order(&again, "lsp:rust", NOW), ["println!"]);
        assert!(again.read("(something-else)", NOW).is_err());
    }

    #[test]
    // spec: core/session#R33
    fn a_picks_file_of_this_version_or_older_is_read_and_a_newer_one_is_not() {
        let mut picks = Picks::default();
        assert!(picks.read("(edom-picks (version 0) (seq 3))", NOW).is_ok());
        assert_eq!(picks.seq, 3);
        assert!(picks.read("(edom-picks (version 1) (seq 4))", NOW).is_ok());
        let newer = picks
            .read("(edom-picks (version 2) (seq 5))", NOW)
            .unwrap_err();
        assert!(newer.contains("newer version"), "{newer}");
    }
}
