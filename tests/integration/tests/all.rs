//! The crate's integration tests, one module per file, linked into one test binary
//! (`autotests = false` in Cargo.toml): one link and one binary on disk instead of
//! one per file (decision 0153). Run one file's tests with a filter on its module,
//! `cargo test -p <crate> --test all -- <file>::`.

mod advice;
mod boundary;
mod emacs_pieces;
mod eval;
mod evil;
mod files;
mod functions;
mod guides;
mod headless;
mod hooks_modes;
mod hooks_services;
mod kmacro;
mod lisp;
mod lisp_builds;
mod lisp_command_latency;
mod lisp_hooks;
mod lisp_library;
mod lisp_packages;
mod lisp_prompts;
mod lisp_readers;
mod lisp_round_trips;
mod lisp_settings;
mod minibuffer;
mod owner_config;
mod processes;
mod protocol3;
mod remote_control;
mod runtimes;
mod sandbox;
mod tree;
mod use_package;
mod web;
mod windows;
mod workspaces;
