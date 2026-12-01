//! A web view in a plain AppKit window: NSApplication, NSWindow and one WKWebView as its
//! content view, with no winit, no editor and no injected script.
//!
//! It is the baseline below `bare` (a winit window with one web view): if the trackpad
//! gestures are smooth here and not there, the cause is how winit hosts the view
//! (WV-0022 in `docs/design/decisions/webview.md`).
//! Run: `cargo run --release -p edom-webview --example plain -- [--subview] [--no-activate]
//! [--exit-after SECONDS] [URL]`. `--subview` puts the web view in a layer-backed plain view
//! instead, as winit's window does. Close the window or press Cmd-Q to quit.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    let mut options = edom_webview::PlainWindow {
        url: "https://en.wikipedia.org/wiki/WebKit".to_owned(),
        subview: false,
        activate: true,
        exit_after: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--subview" => options.subview = true,
            "--no-activate" => options.activate = false,
            "--exit-after" => {
                options.exit_after = args.next().and_then(|seconds| seconds.parse().ok());
            }
            // What macOS passes an application opened from the Finder.
            _ if arg.starts_with("-psn_") => {}
            _ => options.url = arg,
        }
    }
    if let Err(error) = edom_webview::run_plain_window(&options) {
        eprintln!("plain: {error}");
        std::process::exit(1);
    }
}
