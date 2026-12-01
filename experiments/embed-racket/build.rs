//! Links the Racket CS static library and compiles the C shim.
//!
//! No build dependencies: the shim is one file, so `cc` and `ar` are invoked directly. The Nix
//! dev shell (`flake.nix` in this directory) sets `RACKET_PREFIX` and puts lz4, zlib, ncurses and
//! libiconv on the linker's search path.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn run(cmd: &mut Command) {
    let status = cmd.status().unwrap_or_else(|e| panic!("failed to run {cmd:?}: {e}"));
    assert!(status.success(), "{cmd:?} failed with {status}");
}

fn main() {
    println!("cargo:rerun-if-changed=c/shim.c");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RACKET_PREFIX");

    let prefix = PathBuf::from(
        env::var("RACKET_PREFIX").expect("RACKET_PREFIX not set; run inside `nix develop`"),
    );
    let include = prefix.join("include/racket");
    let lib = prefix.join("lib");
    assert!(lib.join("libracketcs.a").exists(), "no libracketcs.a under {}", lib.display());

    let out = PathBuf::from(env::var("OUT_DIR").unwrap());

    // The self-contained variant: compile upcase.rkt and its transitive imports into a C array.
    println!("cargo:rerun-if-changed=racket/upcase.rkt");
    run(Command::new(prefix.join("bin/raco"))
        .args(["ctool", "--c-mods"])
        .arg(out.join("mods.c"))
        .arg("racket/upcase.rkt"));
    let obj = out.join("shim.o");
    let cc = env::var("CC").unwrap_or_else(|_| "cc".into());
    run(Command::new(cc).args(["-c", "-O2", "-Wall", "-I"]).arg(&include).arg("-I").arg(&out).arg("c/shim.c").arg("-o").arg(&obj));
    let archive = out.join("libedomshim.a");
    let _ = std::fs::remove_file(&archive);
    run(Command::new(env::var("AR").unwrap_or_else(|_| "ar".into())).arg("crs").arg(&archive).arg(&obj));

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=edomshim");
    println!("cargo:rustc-link-lib=static=racketcs");
    // What libracketcs.a leaves undefined (see `nm -u`): LZ4*, gz*, setupterm/tputs/cur_term,
    // iconv*, CFString*/CFLocale*.
    println!("cargo:rustc-link-lib=dylib=lz4");
    println!("cargo:rustc-link-lib=dylib=z");
    println!("cargo:rustc-link-lib=dylib=ncursesw");
    println!("cargo:rustc-link-lib=dylib=iconv");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }

    // The binary locates boot files, collections and the `racket` executable from here.
    println!("cargo:rustc-env=RACKET_PREFIX={}", prefix.display());
}
