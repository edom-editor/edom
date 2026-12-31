//! The crate's integration tests, one module per file, linked into one test binary
//! (`autotests = false` in Cargo.toml): one link and one binary on disk instead of
//! one per file (decision 0153). Run one file's tests with a filter on its module,
//! `cargo test -p <crate> --test all -- <file>::`.

mod blink_cursor;
mod borders;
mod browse;
mod damage;
mod fonts;
mod frames;
mod glyph_atlas;
mod headless_frames;
mod html_document;
mod long_line;
mod mode_line_clicks;
mod questions;
mod smooth_scroll;
mod terminal_grid;
mod terminal_live;
mod theme;
mod web_surfaces;
mod windows;
