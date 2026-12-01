//! What an app is made of (decision 0182, design §8.2): the core's own package
//! (remote-control, the switch for edom-ctl's socket) and the native packages a
//! distribution names. A distribution is a crate of its own whose `main.rs` is one line,
//!
//! ```ignore
//! edom_dist::main!(edom_vc, edom_magit, edom_majutsu, edom_lsp);
//! ```
//!
//! naming each package crate, which hands its `package()` to the shell. The core registers
//! the list after the packages each needs ([`Editor::register_packages`]), so the order
//! does not matter. edom's own binary is the core alone: [`core_packages`].

use edom_core::{Editor, NativePackage};

pub use edom_api;
pub use edom_remote_control;

/// The packages of the core itself, in every app: remote-control (design §8.1).
pub fn core_packages() -> Vec<NativePackage> {
    vec![edom_api::host::native(edom_remote_control::package())]
}

/// The core's packages and then `list`, a distribution's, as the core registers them.
pub fn packages(list: Vec<edom_api::package::NativePackage>) -> Vec<NativePackage> {
    let mut all = core_packages();
    all.extend(list.into_iter().map(edom_api::host::native));
    all
}

/// Register the core's packages and `list` with `ed`; each is enabled unless its manifest
/// or the owner says otherwise.
pub fn register(ed: &mut Editor, list: Vec<edom_api::package::NativePackage>) {
    ed.register_packages(packages(list));
}

/// A new editor with the core's packages and `list`: what an app and its headless
/// sessions start from.
pub fn editor_with(list: Vec<edom_api::package::NativePackage>) -> Editor {
    let mut ed = Editor::new();
    register(&mut ed, list);
    ed
}

/// A new editor with the core's packages alone: what edom's own binary starts from.
pub fn editor() -> Editor {
    editor_with(Vec::new())
}

/// A distribution's `main`: the shell run with the core's packages and those named, each
/// a crate with a `package()` function.
///
/// ```ignore
/// edom_dist::main!(edom_vc, edom_magit);
/// ```
///
/// expands to a `main` that calls `edom_shell::run`, so the distribution's crate depends
/// on `edom-shell` as well as on `edom-dist`.
#[macro_export]
macro_rules! main {
    ($($package:ident),* $(,)?) => {
        fn main() -> ::std::process::ExitCode {
            ::edom_shell::run($crate::packages(::std::vec![$($package::package()),*]))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The core's list is remote-control alone, registered off (decision 0128).
    // spec: packages/dist#R1, packages/dist#R4
    // spec: packages/remote-control#R1
    #[test]
    fn the_core_list_is_remote_control_off_by_default() {
        let names: Vec<&str> = core_packages()
            .iter()
            .map(|p| (p.manifest)().name)
            .collect();
        assert_eq!(names, ["remote-control"]);
        let mut ed = editor();
        let infos = ed.packages();
        assert_eq!(infos.len(), 1);
        assert!(!infos[0].enabled, "{:?}", infos[0].error);
        ed.package_enable("remote-control").unwrap();
        assert!(ed.package_enabled("remote-control"));
    }

    /// A distribution's packages come after the core's, in the order given; the core
    /// registers them after what each needs.
    // spec: packages/dist#R1, packages/dist#R2
    #[test]
    fn a_distributions_packages_follow_the_cores() {
        let names: Vec<&str> = packages(vec![edom_tally::package()])
            .iter()
            .map(|p| (p.manifest)().name)
            .collect();
        assert_eq!(names, ["remote-control", "tally"]);
        let ed = editor_with(vec![edom_tally::package()]);
        assert!(ed.package_enabled("tally"));
    }
}
