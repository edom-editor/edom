//! The remote-control package: the switch for the control socket (decision 0070), off by
//! default (decision 0128).
//!
//! The server itself is the core's (`edom_core::remote_control`): it needs the session, the
//! grants and the confirmation prompts, which no package reaches. This package holds what
//! the user sets, in an init file or with `list-settings`:
//!
//! - `remote-control-mode`, a global minor mode (off): listen for tools outside edom
//!   (`edom-ctl`, Claude Code), `(remote-control-mode 1)` in an init file (decision 0135).
//! - `remote-control-grants` (`()`): what the client may do beyond running, without being
//!   asked, `pure` commands and the `local` and `reversible` ones that only edit (Lisp
//!   commands, and native ones on the edits-only list, SEC-0091): `processes` (Lisp it
//!   sends may start programs), `network` (reach hosts), `files` (read and write files)
//!   and `external` (run every other command without being asked).
//! - `remote-control-methods` (all): the methods a client may use, `'(open)` to let it only
//!   show files; enforced by the server, whatever the client runs (SEC-0104).
//! - `remote-control-reads` (`#f`): whether the client may read edom's state. Off, it
//!   acts only: queries, `eval` and the events are refused, and `run`, `keys` and `open`
//!   answer only whether they did it (SEC-0104).
//!
//! Only the owner sets these: not the client, and not a guarded package's code (the
//! core refuses a value whose origin is not the owner's). Disabling the package stops the
//! server and takes back the blanket grant `processes` gave, though the setting is kept.

use edom_api::package::{Manifest, NativePackage, SettingKind, SettingSpec};
use edom_api::remote_control;
use edom_api::{here, Ed, Effect, Mode, Value, WireError};

/// The package's name: also the client's principal.
pub const PACKAGE: &str = "remote-control";

/// What `remote-control-grants` may list.
pub const CAPABILITIES: [&str; 4] = ["processes", "network", "files", "external"];

/// What `remote-control-methods` may list: the methods the core scopes by it.
pub const METHODS: [&str; 6] = ["open", "run", "keys", "query", "eval", "subscribe"];

/// The registry's entry.
pub fn package() -> NativePackage {
    NativePackage {
        manifest,
        enable,
        disable: Some(disable),
        on_set: Some(on_set),
    }
}

fn manifest() -> Manifest {
    let mut manifest = Manifest::new(
        PACKAGE,
        env!("CARGO_PKG_VERSION"),
        "A control socket for tools outside edom (edom-ctl): commands, keys and files to open, \
         and with reads on queries, Lisp and events, under the owner's grants",
    );
    // A way into the session from outside: off until an init file asks for it
    // (`(use-package remote-control)`, decision 0128), and then still not listening until
    // `remote-control-mode` is turned on.
    manifest.enabled_by_default = false;
    manifest.settings = vec![
        SettingSpec::new(
            "grants",
            SettingKind::ListOf(&SettingKind::Choice(&CAPABILITIES)),
            Value::List(Vec::new()),
            "What a remote-control client may do beyond running pure commands, and local and \
             reversible ones that only edit, without being asked: processes, network and files \
             for the Lisp it sends, external to run every other command without being asked.",
        ),
        SettingSpec::new(
            "methods",
            SettingKind::ListOf(&SettingKind::Choice(&METHODS)),
            Value::List(
                METHODS
                    .iter()
                    .map(|m| Value::Str((*m).to_owned()))
                    .collect(),
            ),
            "The methods a remote-control client may use: open, run, keys, query, eval and \
             subscribe (version, cancel and unsubscribe always). '(open) lets it only show you \
             files. Query, eval and subscribe also need remote-control-reads.",
        ),
        SettingSpec::new(
            "reads",
            SettingKind::Bool,
            Value::Bool(false),
            "Whether a remote-control client may read edom's state: queries (buffers, their \
             text, settings, commands), eval and events. Off, the default, it acts only: it runs \
             commands, types keys and opens files, and hears back only whether that was done.",
        ),
    ];
    manifest
}

/// The mode that listens (decision 0135).
pub const MODE: &str = "remote-control-mode";

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    // A value set before the package was enabled is given now, not only by `on_set`.
    remote_control::grants_changed(ed);
    ed.define_mode(
        Mode::new(
            MODE,
            "Listen for tools outside edom (edom-ctl) on a socket in a private directory, with \
             a token made at every start. Off by default: (remote-control-mode 1) in an init \
             file turns it on.",
            here!(),
        )
        .global_state(remote_control::is_on, remote_control::set_on)
        .effect(Effect::External),
    )
}

fn disable(ed: &mut Ed) {
    let _ = remote_control::set_on(ed, false);
    remote_control::grants_changed(ed);
}

fn on_set(ed: &mut Ed, name: &str) -> Result<(), WireError> {
    match name {
        "grants" => {
            remote_control::grants_changed(ed);
            Ok(())
        }
        _ => Ok(()),
    }
}
