//! Finding the repository root, where `lisp/` lives.

use std::path::{Path, PathBuf};

/// Environment variable naming the repository root. The Nix dev shell sets it.
pub const ROOT_ENV: &str = "EDOM_ROOT";

/// The repository root: `$EDOM_ROOT` if set, otherwise the nearest directory containing
/// `lisp/runtime` above the executable. Never the directory edom was started from: a
/// binary installed elsewhere and started inside a hostile tree would run that tree's
/// `lisp/runtime` (security review F-27, plan P-13). Tests run from `target/` inside the
/// checkout, or in the dev shell, which sets `EDOM_ROOT`.
pub fn find_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os(ROOT_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(root));
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| root_above(&exe))
}

/// Where Lisp comes from for this run. Inside an application bundle that carries its own
/// compiled Lisp (`Contents/Resources/lisp`, copied and signed by `scripts/make-app.sh`),
/// that copy, whatever `$EDOM_ROOT` says, unless `dev_lisp` (`--dev-lisp`) asks for the
/// checkout's (SEC-0058, SEC-0073). Elsewhere, [`find_root`].
pub fn find_lisp_root(dev_lisp: bool) -> Option<PathBuf> {
    if !dev_lisp {
        if let Some(resources) = std::env::current_exe()
            .ok()
            .and_then(|exe| bundle_root(&exe))
        {
            return Some(resources);
        }
    }
    find_root()
}

/// The `Contents/Resources` directory of the application bundle `exe` is the executable
/// of (`X.app/Contents/MacOS/exe`), if it holds `lisp/runtime`.
pub fn bundle_root(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    if contents.file_name()? != "Contents" || exe.parent()?.file_name()? != "MacOS" {
        return None;
    }
    let resources = contents.join("Resources");
    resources
        .join("lisp")
        .join("runtime")
        .is_dir()
        .then_some(resources)
}

/// The nearest ancestor of `start` (or `start` itself) that contains `lisp/runtime`.
pub fn root_above(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("lisp").join("runtime").is_dir())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: shell/app#R18
    #[test]
    fn finds_the_repository_from_inside_it() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = root_above(&here.join("src").join("lib.rs")).expect("repo root");
        assert_eq!(root, here.parent().unwrap());
        assert!(root.join("lisp").join("runtime").is_dir());
    }

    // spec: shell/app#R18
    #[test]
    fn gives_up_outside_a_repository() {
        assert_eq!(root_above(Path::new("/")), None);
    }

    // spec: shell/app#R18
    #[test]
    fn a_bundle_runs_its_own_lisp() {
        let dir = std::env::temp_dir().join(format!("edom-bundle-test-{}", std::process::id()));
        let app = dir.join("edom.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        let exe = app.join("MacOS/edom-shell");
        assert_eq!(bundle_root(&exe), None, "no Lisp in the bundle yet");
        std::fs::create_dir_all(app.join("Resources/lisp/runtime")).unwrap();
        assert_eq!(bundle_root(&exe), Some(app.join("Resources")));
        // Not a bundle's executable: no bundle root.
        assert_eq!(bundle_root(&app.join("Resources/edom-shell")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
