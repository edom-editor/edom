//! The crate's integration tests, one module per file, linked into one test binary
//! (`autotests = false` in Cargo.toml): one link and one binary on disk instead of
//! one per file (decision 0153). Run one file's tests with a filter on its module,
//! `cargo test -p <crate> --test all -- <file>::`.

mod ctl;
mod edit;
mod film;
mod instance;
mod script_keys;
mod startup;
mod support;
mod system_open;
mod web;
