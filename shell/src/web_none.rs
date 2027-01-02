//! Where there is no system web view: a web host that can never be made, so that the rest
//! of the shell reads the same on every system. Pages are shown by the engine's renderer.

use std::path::PathBuf;

use petra::{BufferId, Engine, KeyChord};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Snapshot {
        path: PathBuf,
        error: Option<String>,
    },
    Message {
        buffer: BufferId,
        body: String,
    },
}

/// Where there is no system clipboard to reach: one that never changes and keeps nothing.
#[derive(Debug, Default)]
pub struct Clipboard;

impl Clipboard {
    pub fn new() -> Clipboard {
        Clipboard
    }

    pub fn changed(&mut self) -> Option<Pasted> {
        None
    }

    pub fn write(&mut self, _text: &str, _concealed: bool) {}

    pub fn write_files(&mut self, _files: &[std::path::PathBuf]) -> bool {
        false
    }
}

/// Text another application put on the clipboard; never, here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasted {
    pub text: String,
    pub marked: bool,
}

pub struct WebHost {
    pub keep_messages: bool,
}

impl WebHost {
    pub fn new(_inspectable: bool, _wake: impl Fn() + 'static) -> Option<WebHost> {
        None
    }

    pub fn settings_line(&self, _buffer: BufferId) -> String {
        "no view".to_owned()
    }

    pub fn protections_line(&self, _buffer: BufferId) -> String {
        "no view".to_owned()
    }

    pub fn sync(&mut self, _engine: &mut Engine, _scales: &[(petra::edom_core::FrameId, f64)]) {}

    pub fn add_frame(
        &mut self,
        _frame: petra::edom_core::FrameId,
        _window: &winit::window::Window,
    ) {
    }

    pub fn forget_frame(&mut self, _frame: petra::edom_core::FrameId) {}

    pub fn pump(&mut self, _engine: &mut Engine) -> bool {
        false
    }

    pub fn take_notes(&mut self) -> Vec<Note> {
        Vec::new()
    }

    pub fn focused(&self) -> Option<BufferId> {
        None
    }

    pub fn is_key_window(&self) -> bool {
        false
    }

    pub fn keys_to_editor(&self) -> bool {
        true
    }

    pub fn message_cost(&self) -> String {
        String::new()
    }

    pub fn window_number(&self) -> i64 {
        0
    }

    pub fn counts(&self) -> (usize, usize) {
        (0, 0)
    }

    pub fn view_frame(&self, _buffer: BufferId) -> Option<([f64; 4], [f64; 2], bool)> {
        None
    }

    pub fn post_click(&mut self, _buffer: BufferId, _x: f64, _y: f64, _command: bool) {}

    pub fn post_scroll(&mut self, _buffer: BufferId, _dx: i32, _dy: i32, _phase: u8) {}

    pub fn snapshot(&mut self, _buffer: BufferId, _path: &std::path::Path) {}

    pub fn eval(&mut self, _buffer: BufferId, _script: &str) {}

    pub fn load_html(&mut self, _buffer: BufferId, _html: &str, _base: &str) {}

    pub fn post_key(&mut self, _chord: KeyChord) -> bool {
        false
    }

    pub fn set_rule_store(&mut self, _dir: Option<&std::path::Path>) {}

    pub fn blocking(&self, _buffer: BufferId) -> (bool, usize) {
        (false, 0)
    }

    pub fn set_rule_compiler(&mut self, _wake: impl Fn() + Send + Sync + 'static) {}

    pub fn progress_seen(&self, _buffer: BufferId) -> (u32, u16) {
        (0, 0)
    }

    pub fn start_cookies(
        &mut self,
        _data: &crate::app::WebData,
        _wake: impl Fn() + Send + 'static,
    ) {
    }

    pub fn deadline(&self) -> Option<std::time::Instant> {
        None
    }

    pub fn cookies_waiting(&self) -> bool {
        false
    }

    pub fn tick(&mut self, _now: std::time::Instant) {}

    pub fn ready_to_quit(&mut self, _engine: &Engine) -> bool {
        true
    }

    pub fn profile(&self, _buffer: BufferId) -> Option<&str> {
        None
    }

    pub fn start_extensions(
        &mut self,
        _engine: &mut Engine,
        _options: &crate::app::WebExtensionOptions,
        _wake: impl Fn() + Send + 'static,
    ) {
    }

    pub fn popup_line(&self) -> String {
        "none".to_owned()
    }

    pub fn shares_line(&self) -> String {
        "none".to_owned()
    }
}

pub const COMPILE_RULE_LIST: &str = "--compile-rule-list";

pub const PERMISSIONS_FILE: &str = "permissions";

pub const EXTENSIONS_FILE: &str = "extensions";

/// The file in the web directory that keeps the hosts seen over https, per profile
/// (SEC-0054).
pub const HTTPS_HOSTS_FILE: &str = "https-hosts";

pub fn web_dir_ready(_dir: &std::path::Path) -> bool {
    false
}

/// There is no web view to compile rule lists for.
pub fn compile_rule_list(_args: impl Iterator<Item = String>) -> std::process::ExitCode {
    crate::say!("no web view here");
    std::process::ExitCode::FAILURE
}
