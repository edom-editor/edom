//! Files shared under a name of their own (WV-0056): when the core asks to share a file
//! under a name that is not the file's (a PDF from the web is kept as `7-paper.pdf` in a
//! temporary directory), the shell shares a copy with that name, made in a private
//! directory of its own, and removes the copy a while after the share is over and with
//! the directory when the shell ends.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a copy is kept after its share is over: a service may still be reading the
/// file when it says it is done.
pub const KEEP_AFTER: Duration = Duration::from_secs(120);

/// The copies of shared files.
#[derive(Debug)]
pub struct Staging {
    /// `$TMPDIR/edom-share-<pid>`, 0700, made on the first copy.
    dir: PathBuf,
    made: bool,
    /// The copy of each share under way, by the share's id.
    open: Vec<(u64, PathBuf)>,
    /// Copies whose share is over, and when they go.
    leaving: Vec<(Instant, PathBuf)>,
}

impl Staging {
    /// Copies in `dir`, which is made when first needed and removed with everything in it
    /// when the staging goes.
    pub fn new(dir: PathBuf) -> Staging {
        Staging {
            dir,
            made: false,
            open: Vec::new(),
            leaving: Vec::new(),
        }
    }

    /// The staging directory of this process, under the user's temporary directory.
    pub fn for_process() -> Staging {
        Staging::new(std::env::temp_dir().join(format!("edom-share-{}", std::process::id())))
    }

    /// The file to share for share `id`: `path` itself when its file name is `name`, or a
    /// copy of it named `name` (readable by this user only) in a directory of the share's
    /// own.
    pub fn stage(&mut self, id: u64, path: &Path, name: &str) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if path.file_name().is_some_and(|own| own == name) {
            return Ok(path.to_owned());
        }
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name:?} is no file name"),
            ));
        }
        if !self.made {
            let _ = std::fs::remove_dir_all(&self.dir);
            std::fs::DirBuilder::new().mode(0o700).create(&self.dir)?;
            self.made = true;
        }
        let dir = self.dir.join(id.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let copy = dir.join(name);
        std::fs::copy(path, &copy)?;
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600))?;
        self.open.push((id, dir));
        Ok(copy)
    }

    /// Share `id` is over: its copy, if it has one, goes [`KEEP_AFTER`] from `now`.
    pub fn ended(&mut self, id: u64, now: Instant) {
        if let Some(n) = self.open.iter().position(|(open, _)| *open == id) {
            let (_, dir) = self.open.remove(n);
            self.leaving.push((now + KEEP_AFTER, dir));
        }
    }

    /// The copies of the shares under way: their directories. For test scripts.
    pub fn staged(&self) -> Vec<&Path> {
        self.open.iter().map(|(_, dir)| dir.as_path()).collect()
    }

    /// When [`Staging::tick`] next has a copy to remove.
    pub fn deadline(&self) -> Option<Instant> {
        self.leaving.iter().map(|(at, _)| *at).min()
    }

    /// Remove the copies whose time has come.
    pub fn tick(&mut self, now: Instant) {
        self.leaving.retain(|(at, dir)| {
            let due = *at <= now;
            if due {
                let _ = std::fs::remove_dir_all(dir);
            }
            !due
        });
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if self.made {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("edom-share-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_named_as_asked_is_shared_itself() {
        let dir = temp("itself");
        let file = dir.join("paper.pdf");
        std::fs::write(&file, b"%PDF").unwrap();
        let mut staging = Staging::new(dir.join("staging"));
        assert_eq!(staging.stage(1, &file, "paper.pdf").unwrap(), file);
        assert!(!dir.join("staging").exists());
        drop(staging);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_is_named_as_asked_and_goes_after_the_share() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("copy");
        let file = dir.join("7-A Paper.pdf");
        std::fs::write(&file, b"%PDF-1.7").unwrap();
        let staging_dir = dir.join("staging");
        let mut staging = Staging::new(staging_dir.clone());
        let copy = staging.stage(7, &file, "A Paper.pdf").unwrap();
        assert_eq!(copy.file_name().unwrap(), "A Paper.pdf");
        assert_eq!(std::fs::read(&copy).unwrap(), b"%PDF-1.7");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&copy), 0o600);
        assert_eq!(mode(&staging_dir), 0o700);
        // Kept a while after the share is over, then removed.
        let now = Instant::now();
        assert_eq!(staging.deadline(), None);
        staging.ended(7, now);
        assert_eq!(staging.deadline(), Some(now + KEEP_AFTER));
        staging.tick(now);
        assert!(copy.exists());
        staging.tick(now + KEEP_AFTER);
        assert!(!copy.exists());
        assert_eq!(staging.deadline(), None);
        // The directory goes with the staging, with any copy still in it.
        let other = staging.stage(8, &file, "Other.pdf").unwrap();
        assert!(other.exists());
        drop(staging);
        assert!(!staging_dir.exists());
        assert!(file.exists(), "the original stays");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_that_are_no_file_names_are_refused() {
        let dir = temp("refused");
        let file = dir.join("1-a.pdf");
        std::fs::write(&file, b"x").unwrap();
        let mut staging = Staging::new(dir.join("staging"));
        for name in ["", "../x.pdf", ".hidden"] {
            assert!(staging.stage(1, &file, name).is_err(), "{name}");
        }
        drop(staging);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
