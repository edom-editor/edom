//! Records the compiler version and optimisation level the bench was built with, so the report
//! states them instead of guessing at run time.

use std::process::Command;

fn main() {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let version = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned());
    let opt_level = std::env::var("OPT_LEVEL").unwrap_or_else(|_| "unknown".to_owned());
    println!("cargo:rustc-env=EDOM_BENCH_RUSTC={version}");
    println!("cargo:rustc-env=EDOM_BENCH_OPT_LEVEL={opt_level}");
    println!("cargo:rerun-if-changed=build.rs");
}
