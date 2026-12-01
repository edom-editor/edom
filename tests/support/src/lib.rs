//! What edom's tests share (decision 0153).
//!
//! - [`manifest_dir!`] and [`repo_root!`]: the checkout a test runs in, checked against the
//!   one it was built for. Worktrees that share a target directory overwrite each other's
//!   test binaries; a binary built in one and run in another would read the other's files
//!   and pass or fail for the wrong reason, so it stops and says so instead.
//! - [`bin!`]: a program the crate builds (a fake runtime, the pty daemon), found beside the
//!   test binary that runs.
//! - [`skip`] and [`tool`]: one way to skip a test whose tool or GPU is missing, which
//!   `EDOM_REQUIRE` turns into a failure and `EDOM_SKIP_LOG` counts.
//! - [`TempDir`]: a directory of the test's own, removed when dropped; [`char_at`], a
//!   character position in a text.

//! - With the `editor` feature: [`keys`], [`type_str`], [`wait_until`] and
//!   [`EditorBuilder`], and [`boundary`]: the check that the core names no package.
//! - [`facade`]: the package API's rules, run by every package repository on its crate
//!   (decision 0182); [`edom_root`], the edom checkout a package repository builds against.

use std::path::{Path, PathBuf};
use std::time::Duration;

mod skip;
pub use skip::{required, skip, skip_log_line, tool, KINDS};

pub mod facade;

#[cfg(feature = "editor")]
pub mod boundary;

#[cfg(feature = "editor")]
mod editor;
#[cfg(feature = "editor")]
pub use editor::{keys, type_str, wait_until, wait_until_woken, woken, EditorBuilder, Woken};

/// The character position of the `nth` occurrence of `needle` in `text`, plus `offset`.
pub fn char_at(text: &str, needle: &str, nth: usize, offset: usize) -> usize {
    let byte = text.match_indices(needle).nth(nth).expect("found").0;
    text[..byte].chars().count() + offset
}

/// The calling crate's directory (its `Cargo.toml`'s), checked against the one cargo runs
/// the test in. See [`checked_manifest_dir`].
#[macro_export]
macro_rules! manifest_dir {
    () => {
        $crate::checked_manifest_dir(env!("CARGO_MANIFEST_DIR"))
    };
}

/// The root of the checkout the calling crate is in (where `Cargo.lock` is), checked as
/// [`manifest_dir!`] is.
#[macro_export]
macro_rules! repo_root {
    () => {
        $crate::workspace_root(&$crate::manifest_dir!())
    };
}

/// A program the calling crate builds, `bin!("edom-ptyd")`: the one beside the test binary
/// that runs (in the same target directory), else where cargo built it.
#[macro_export]
macro_rules! bin {
    ($name:literal) => {
        $crate::bin_near_test(env!(concat!("CARGO_BIN_EXE_", $name)))
    };
}

/// `compiled`, the crate directory a test binary was built for, when that is the one it
/// runs in. cargo (and nextest) set `CARGO_MANIFEST_DIR` when they run a test; when it
/// names another directory, the binary is another checkout's, left in a shared target
/// directory, and this panics rather than test the other checkout's files.
pub fn checked_manifest_dir(compiled: &str) -> PathBuf {
    let compiled = PathBuf::from(compiled);
    let Some(running) = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from) else {
        return compiled;
    };
    if same_dir(&compiled, &running) {
        return running;
    }
    panic!(
        "stale test binary: built for {}, run in {}. Another checkout sharing the target \
         directory rebuilt it; touch the crate's root (or tests/all.rs) and run again, or \
         give each checkout a target directory of its own.",
        compiled.display(),
        running.display()
    );
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// The edom checkout this crate is built from, whichever repository's test calls it: a
/// package repository's or a distribution's tests read edom's files (its Lisp, its docs)
/// from here (decision 0182).
pub fn edom_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the edom checkout exists")
}

/// The nearest directory at or above `dir` with a `Cargo.lock`: the workspace's root.
pub fn workspace_root(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|d| d.join("Cargo.lock").is_file())
        .unwrap_or_else(|| panic!("no Cargo.lock at or above {}", dir.display()))
        .canonicalize()
        .expect("the workspace root exists")
}

/// The program `built` (a `CARGO_BIN_EXE_` path) as found in the target directory of the
/// test binary running: integration tests run from `<target>/<profile>/deps/`, and cargo
/// puts the crate's programs in `<target>/<profile>/`. Falls back to `built`.
pub fn bin_near_test(built: &str) -> PathBuf {
    let built = PathBuf::from(built);
    let near = std::env::current_exe().ok().and_then(|exe| {
        let profile = exe.parent()?.parent()?;
        let candidate = profile.join(built.file_name()?);
        candidate.is_file().then_some(candidate)
    });
    near.unwrap_or(built)
}

/// The full name libtest gives test `name` of the module `module` (`module_path!()`),
/// for running it alone with `--exact`: the module path without the crate's name.
pub fn test_name(module: &str, name: &str) -> String {
    match module.split_once("::") {
        Some((_, path)) => format!("{path}::{name}"),
        None => name.to_owned(),
    }
}

/// A check of how fast something was (a key under a flood, a budget kept to within a
/// margin): `timing_assert!(took < limit, "the key took {took:?}")`. How long a thing takes
/// depends on the machine and its load, so it fails the test only under `EDOM_TIMING=1`
/// (`just test-timing`, the advisory CI job); otherwise a miss is printed and the test goes
/// on to what does not depend on speed.
#[macro_export]
macro_rules! timing_assert {
    ($cond:expr, $($arg:tt)+) => {
        if !$cond {
            $crate::timing_missed(&format!($($arg)+));
        }
    };
}

/// Whether timing checks fail tests: `EDOM_TIMING` is set to something other than `0`.
pub fn timing_checked() -> bool {
    std::env::var("EDOM_TIMING").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// A timing check missed: a failure under `EDOM_TIMING=1`, else a line on stderr.
pub fn timing_missed(what: &str) {
    if timing_checked() {
        panic!("timing: {what}");
    }
    eprintln!("TIMING (advisory; EDOM_TIMING=1 makes it fail): {what}");
}

/// How long a wait for something that should happen may take before the test fails:
/// `EDOM_TEST_DEADLINE_SECS`, else 60 s. It bounds a hang; it is not a measure of speed.
pub fn deadline() -> Duration {
    std::env::var("EDOM_TEST_DEADLINE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map_or(Duration::from_secs(60), Duration::from_secs)
}

/// A directory under the system's temporary directory, removed when dropped. Its name has
/// the process, a counter and `tag`, so tests in one binary never share one.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("edom-test-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a fresh temporary directory");
        // Resolve links (the temporary directory is behind one on macOS) so that the path
        // is the one programs report.
        let path = path.canonicalize().expect("the directory exists");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, rest: impl AsRef<Path>) -> PathBuf {
        self.path.join(rest)
    }

    /// The names of the entries, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.path)
            .expect("the directory exists")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_dir_is_the_one_cargo_runs_the_test_in() {
        assert_eq!(manifest_dir!(), PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        assert!(repo_root!().join("Cargo.lock").is_file());
    }

    #[test]
    fn a_binary_run_in_another_checkout_says_it_is_stale() {
        let got = std::panic::catch_unwind(|| checked_manifest_dir("/elsewhere/core"));
        if std::env::var_os("CARGO_MANIFEST_DIR").is_none() {
            assert_eq!(got.unwrap(), PathBuf::from("/elsewhere/core"));
            return;
        }
        let message = got.unwrap_err();
        let message = message
            .downcast_ref::<String>()
            .expect("a formatted message");
        assert!(
            message.starts_with("stale test binary: built for /elsewhere/core, run in "),
            "{message}"
        );
    }

    #[test]
    fn test_names_drop_the_crate() {
        assert_eq!(test_name("all::terminal", "child"), "terminal::child");
        assert_eq!(test_name("all", "child"), "child");
    }

    #[test]
    fn temporary_directories_are_apart_and_removed() {
        let (a, b) = (TempDir::new("x"), TempDir::new("x"));
        assert_ne!(a.path(), b.path());
        let path = a.path().to_owned();
        std::fs::write(a.join("f"), "f").unwrap();
        assert_eq!(a.names(), ["f"]);
        drop(a);
        assert!(!path.exists());
    }
}
