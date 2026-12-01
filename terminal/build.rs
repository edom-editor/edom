//! Tells the linker where the static libghostty-vt is.
//!
//! The library is built by nix (`nix/libghostty-vt.nix`) and the dev shell exports its store
//! path as `LIBGHOSTTY_VT_DIR`. Nothing is compiled or downloaded here, and no bindings are
//! generated: the declarations in `src/sys.rs` are written by hand against the 1.x C ABI,
//! which only grows (docs/design/decisions/terminal.md, TERM-0004).

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=LIBGHOSTTY_VT_DIR");
    println!("cargo:rerun-if-changed=build.rs");

    let Some(dir) = env::var_os("LIBGHOSTTY_VT_DIR") else {
        panic!(
            "LIBGHOSTTY_VT_DIR is not set. Build inside the flake's shell (`nix develop -c cargo ...`), \
             which builds libghostty-vt and sets it."
        );
    };
    let archive = PathBuf::from(dir).join("lib").join("libghostty-vt.a");
    assert!(archive.exists(), "no {}", archive.display());
    println!("cargo:rerun-if-changed={}", archive.display());

    // The package has a shared library next to the static one, and Apple's linker takes the
    // shared one when both are in a search directory. Give it a directory with only the
    // archive.
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    // A copy from an earlier run has the store's read-only mode: remove it before copying.
    let copy = out.join("libghostty-vt.a");
    let _ = std::fs::remove_file(&copy);
    std::fs::copy(&archive, &copy).expect("copying libghostty-vt.a");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ghostty-vt");
}
