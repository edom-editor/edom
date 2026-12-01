//! Finding and checking the owner's init files (decision 0035, SEC-0072):
//! `~/.edom/init.rkt` through a link, the checks on every file and directory, the digest
//! over every file the init may require, and the fallback to Application Support. On a
//! real file system under a fresh temporary directory standing for the home directory;
//! the real `~/.edom` is never read.

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use edom_core::{current_uid, find_owner_init};

/// A fresh directory standing for the home directory, removed when dropped.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!(
            "edom-init-loader-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        mode(&dir, 0o755);
        Home(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// Write `text` to `rel` below the home directory, directories 0755, the file 0644.
    fn file(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.0.join(rel);
        let mut dir = path.parent().unwrap().to_owned();
        std::fs::create_dir_all(&dir).unwrap();
        while dir.starts_with(&self.0) && dir != self.0 {
            mode(&dir, 0o755);
            dir = dir.parent().unwrap().to_owned();
        }
        std::fs::write(&path, text).unwrap();
        mode(&path, 0o644);
        path
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn names(files: &[(PathBuf, String)], dir: &Path) -> Vec<String> {
    files
        .iter()
        .map(|(file, _)| file.strip_prefix(dir).unwrap().display().to_string())
        .collect()
}

#[test]
fn no_init_file_is_none() {
    let home = Home::new("none");
    assert_eq!(find_owner_init(home.path(), current_uid()), Ok(None));
}

#[test]
fn edom_dir_through_a_link_with_every_file_checked_and_digested() {
    let home = Home::new("link");
    home.file(
        "dotfiles/edom/init.rkt",
        "#lang control\n(require \"keys.rkt\")\n",
    );
    home.file("dotfiles/edom/keys.rkt", "#lang control\n");
    home.file("dotfiles/edom/lib/more.rkt", "#lang control\n");
    // Not code edom loads: notes, compiled files, hidden directories.
    home.file("dotfiles/edom/README.md", "notes\n");
    home.file("dotfiles/edom/compiled/keys_rkt.zo", "zo\n");
    home.file("dotfiles/edom/.git/hook.rkt", "x\n");
    symlink(home.path().join("dotfiles/edom"), home.path().join(".edom")).unwrap();

    let owner = find_owner_init(home.path(), current_uid())
        .unwrap()
        .expect("found");
    let real = std::fs::canonicalize(home.path().join("dotfiles/edom")).unwrap();
    assert_eq!(owner.dir, real, "the link is resolved");
    assert_eq!(owner.init, real.join("init.rkt"));
    assert_eq!(owner.shown, home.path().join(".edom/init.rkt"));
    assert!(!owner.fallback);
    assert_eq!(
        names(&owner.files, &real),
        ["init.rkt", "keys.rkt", "lib/more.rkt"]
    );
    let digest = owner.digest();
    assert_eq!(digest.lines().count(), 3);
    assert!(digest.contains(&format!(
        "{}  keys.rkt\n",
        edom_core::sha256_hex(b"#lang control\n")
    )));

    // A change to a required file changes the digest, and only its line.
    home.file(
        "dotfiles/edom/keys.rkt",
        "#lang control\n(leader \"x\" undo)\n",
    );
    let again = find_owner_init(home.path(), current_uid())
        .unwrap()
        .unwrap();
    let changed: Vec<_> = digest
        .lines()
        .zip(again.digest().lines())
        .filter(|(a, b)| a != b)
        .map(|(_, b)| b.split_once("  ").unwrap().1.to_owned())
        .collect();
    assert_eq!(changed, ["keys.rkt"]);
}

#[test]
fn a_file_or_directory_others_can_write_refuses_the_whole_configuration() {
    let home = Home::new("perm");
    home.file(".edom/init.rkt", "#lang control\n");
    let keys = home.file(".edom/keys.rkt", "#lang control\n");
    assert!(find_owner_init(home.path(), current_uid())
        .unwrap()
        .is_some());

    // A required file the group can write.
    mode(&keys, 0o664);
    let why = find_owner_init(home.path(), current_uid()).unwrap_err();
    assert!(
        why.contains("keys.rkt can be changed by other users (mode 664)"),
        "{why}"
    );
    mode(&keys, 0o644);

    // A subdirectory others can write.
    let lib = home.file(".edom/lib/more.rkt", "#lang control\n");
    mode(lib.parent().unwrap(), 0o777);
    let why = find_owner_init(home.path(), current_uid()).unwrap_err();
    assert!(
        why.contains("can be changed by other users (mode 777)"),
        "{why}"
    );
    mode(lib.parent().unwrap(), 0o755);

    // The configuration's directory, and one between it and home, through the link.
    home.file("cfg/edom/init.rkt", "#lang control\n");
    std::fs::remove_dir_all(home.path().join(".edom")).unwrap();
    symlink(home.path().join("cfg/edom"), home.path().join(".edom")).unwrap();
    assert!(find_owner_init(home.path(), current_uid())
        .unwrap()
        .is_some());
    mode(&home.path().join("cfg"), 0o775);
    let why = find_owner_init(home.path(), current_uid()).unwrap_err();
    assert!(
        why.contains("cfg can be changed by other users (mode 775)"),
        "{why}"
    );
    mode(&home.path().join("cfg"), 0o755);

    // Another user's files are refused (uid 1 is not this user, and not root).
    if current_uid() != 0 {
        let why = find_owner_init(home.path(), current_uid() + 1).unwrap_err();
        assert!(why.contains("not to you"), "{why}");
    }
}

#[test]
fn application_support_is_the_fallback_only_without_edom() {
    let home = Home::new("fallback");
    home.file(
        "Library/Application Support/edom/init.rkt",
        "#lang control\n",
    );
    // edom's own data beside it is not walked.
    home.file("Library/Application Support/edom/themes/mine.rkt", "x\n");
    let owner = find_owner_init(home.path(), current_uid())
        .unwrap()
        .unwrap();
    assert!(owner.fallback);
    assert_eq!(names(&owner.files, &owner.dir), ["init.rkt"]);

    home.file(".edom/init.rkt", "#lang control\n");
    let owner = find_owner_init(home.path(), current_uid())
        .unwrap()
        .unwrap();
    assert!(!owner.fallback, "~/.edom wins");
    assert_eq!(owner.shown, home.path().join(".edom/init.rkt"));
}
