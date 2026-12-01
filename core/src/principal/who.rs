//! Who a request is made for, as a value (spec/security/principals.md#R75 to R82,
//! SEC-0171): [`Principal`], carried with every request and every piece of deferred work,
//! never inferred from what acts now.
//!
//! The owner is a [`Principal::Owner`] holding an [`OwnerProof`], and an `OwnerProof` is
//! made in two places only: in this module, by the front end's input events (a key, a
//! click or a menu's command, [`Editor::handle_key`] and [`Editor::run_command`]), and by
//! the Lisp host for the owner's runtime's connection ([`OwnerProof::owner_runtime`],
//! whose callers `core/tests/owner_proof.rs` checks). Nothing else, no default and no
//! absence of a value, yields one (R75). Keys edom reads again for the owner (a macro's
//! playback, `.`, the keys a keymap wait kept) are his only through
//! [`OwnerProof::replayed`], which keeps who and drops "typed now" (R81).

use std::time::Instant;

use crate::editor::Editor;
use crate::grants::UNKNOWN_PACKAGE;
use crate::remote_control::REMOTE_CONTROL;
use crate::{KeyChord, KeyOutcome};

/// The front end's input event that made a request the owner's (grants-trust R48).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputEvent {
    /// A key typed on the keyboard (an input method's commit is one).
    Key,
    /// A click, a scroll or a mouse button that runs a command.
    Mouse,
    /// A menu's or the command line's command (`M-x` is keys).
    Menu,
}

/// Where an owner's request came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// A front-end input event, read at `at`.
    Input { event: InputEvent, at: Instant },
    /// The owner's runtime's connection: his init files and edom's own Lisp.
    Runtime,
    /// Keys or a command of the owner's read again later: a keyboard macro's playback,
    /// `.`, the keys a keymap wait kept, a parked command rerun. His, not typed now.
    Replayed,
}

/// The proof that a request is the owner's. It has no public constructor but
/// [`OwnerProof::owner_runtime`] (the Lisp host's, for the owner's runtime's connection);
/// the front end's events make theirs in this module (spec/security/principals.md#R75).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerProof {
    origin: Origin,
}

impl OwnerProof {
    /// A front-end input event's, read at `at` on the editor's clock: only this module
    /// makes one.
    fn input(event: InputEvent, at: Instant) -> OwnerProof {
        OwnerProof {
            origin: Origin::Input { event, at },
        }
    }

    /// The proof of the owner's runtime's connection, which holds only the owner's code
    /// (R69, R70). Only the Lisp host calls it, for that connection
    /// (`core/tests/owner_proof.rs` checks every caller).
    pub fn owner_runtime() -> OwnerProof {
        OwnerProof {
            origin: Origin::Runtime,
        }
    }

    /// The same owner, read again later: no longer an input event (R81).
    pub fn replayed(self) -> OwnerProof {
        OwnerProof {
            origin: Origin::Replayed,
        }
    }

    /// The front end's event that made it, if one did and it was not read again.
    pub fn input_event(&self) -> Option<InputEvent> {
        match self.origin {
            Origin::Input { event, .. } => Some(event),
            _ => None,
        }
    }

    /// When the front end read the event that made it.
    pub fn read_at(&self) -> Option<Instant> {
        match self.origin {
            Origin::Input { at, .. } => Some(at),
            _ => None,
        }
    }

    /// Whether a front-end event made it (P12): what answers a question only the owner
    /// answers and changes what he trusts and granted.
    pub fn from_front_end(&self) -> bool {
        self.input_event().is_some()
    }

    /// Whether it is the owner's runtime's, with no event of his behind it.
    pub fn from_runtime(&self) -> bool {
        matches!(self.origin, Origin::Runtime)
    }
}

/// Who a request is made for (spec/security/principals.md#R75).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    /// The owner, with the proof of it.
    Owner(OwnerProof),
    /// edom's own code acting by itself, for nobody in particular: the work no request
    /// began (a start's steps, auto-revert, a file the command line names). Native code is
    /// the owner's (the threat model), so it holds his rights but those P12 keeps for a
    /// front-end event of his (R80).
    Core(&'static str),
    /// A guarded Lisp or Elisp package, by name.
    Package(String),
    /// The remote-control client, with the request it serves when one is known: that
    /// request's yes is what it holds beyond its grants (remote-control D28).
    RemoteControl(Option<u64>),
    /// A web page, by its origin.
    Page(String),
    /// Nobody that can be proved: holds nothing (P9).
    Unknown,
}

/// Whether `name` is one a principal other than a package goes by, in any case: no
/// package, store entry or Lisp file may be called so (spec/security/principals.md#R92).
pub fn is_reserved_name(name: &str) -> bool {
    [REMOTE_CONTROL, UNKNOWN_PACKAGE, "edom"]
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

impl Principal {
    /// edom's own code when no request is being served.
    pub const EDOM: Principal = Principal::Core("edom");

    /// The principal of a package as the runtime and grants name it: `(unknown)` is
    /// [`Principal::Unknown`], `remote-control` remote control.
    pub fn named(name: &str) -> Principal {
        match name {
            UNKNOWN_PACKAGE => Principal::Unknown,
            REMOTE_CONTROL => Principal::RemoteControl(None),
            _ => Principal::Package(name.to_owned()),
        }
    }

    /// From the name the Lisp host and older interfaces use, `None` being the owner's
    /// runtime: `owner` is the proof the caller holds for that.
    pub fn from_name(name: Option<&str>, owner: OwnerProof) -> Principal {
        match name {
            None => Principal::Owner(owner),
            Some(name) => Principal::named(name),
        }
    }

    /// Whether it is held to what it was granted: everyone but the owner and edom.
    pub fn is_guarded(&self) -> bool {
        !matches!(self, Principal::Owner(_) | Principal::Core(_))
    }

    /// Whether it is the owner.
    pub fn is_owner(&self) -> bool {
        matches!(self, Principal::Owner(_))
    }

    /// The owner's proof, if it is the owner.
    pub fn owner_proof(&self) -> Option<&OwnerProof> {
        match self {
            Principal::Owner(proof) => Some(proof),
            _ => None,
        }
    }

    /// Whether it is the owner by a front-end event of his (P12).
    pub fn is_owner_at_front_end(&self) -> bool {
        self.owner_proof().is_some_and(OwnerProof::from_front_end)
    }

    /// The name grants are held under: a package's, remote control's. The owner and
    /// edom hold no grants (they need none), and neither does [`Principal::Unknown`] (P9)
    /// nor a page, whose grants are by site.
    pub fn grant_name(&self) -> Option<&str> {
        match self {
            Principal::Package(name) => Some(name),
            Principal::RemoteControl(_) => Some(REMOTE_CONTROL),
            _ => None,
        }
    }

    /// Its name as messages and the older string interfaces give it: `None` for the owner
    /// and edom, `(unknown)` for nobody.
    pub fn guarded_name(&self) -> Option<String> {
        match self {
            Principal::Owner(_) | Principal::Core(_) => None,
            Principal::Package(name) => Some(name.clone()),
            Principal::RemoteControl(_) => Some(REMOTE_CONTROL.to_owned()),
            Principal::Page(origin) => Some(format!("page {origin}")),
            Principal::Unknown => Some(UNKNOWN_PACKAGE.to_owned()),
        }
    }

    /// [`Principal::guarded_name`] borrowed.
    pub fn guarded_str(&self) -> Option<&str> {
        match self {
            Principal::Owner(_) | Principal::Core(_) => None,
            Principal::Package(name) => Some(name),
            Principal::RemoteControl(_) => Some(REMOTE_CONTROL),
            Principal::Page(origin) => Some(origin),
            Principal::Unknown => Some(UNKNOWN_PACKAGE),
        }
    }

    /// How a message names it.
    pub fn label(&self) -> String {
        match self {
            Principal::Owner(_) => "the owner".to_owned(),
            Principal::Core(feature) => format!("edom ({feature})"),
            other => other.guarded_name().unwrap_or_default(),
        }
    }

    /// Whether `other` is the same party, whatever proves it or whichever request it
    /// serves: two owner's keys are one party's, as are two of remote control's requests.
    pub fn same_party(&self, other: &Principal) -> bool {
        match (self, other) {
            (Principal::Owner(_), Principal::Owner(_)) => true,
            (Principal::RemoteControl(_), Principal::RemoteControl(_)) => true,
            (a, b) => a == b,
        }
    }

    /// The same principal for work read again later: the owner's proof is no longer an
    /// input event (R81); any other is itself.
    pub fn replayed(&self) -> Principal {
        match self {
            Principal::Owner(proof) => Principal::Owner(proof.replayed()),
            other => other.clone(),
        }
    }

    /// The remote-control request it serves, if it is remote control serving one.
    pub fn remote_request(&self) -> Option<u64> {
        match self {
            Principal::RemoteControl(serial) => *serial,
            _ => None,
        }
    }
}

impl std::fmt::Display for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

impl Editor {
    /// Feed one key chord the front end read from the keyboard: the owner's key
    /// (spec/security/grants-trust.md#R48). Keys of anyone else, and keys read again, go
    /// through [`Editor::handle_key_as`].
    pub fn handle_key(&mut self, chord: KeyChord) -> KeyOutcome {
        let now = (self.monotonic)();
        self.handle_key_read_at(chord, now)
    }

    /// [`Editor::handle_key`] for a key the front end read at `at` (the editor's clock,
    /// which is the real one in the app): the proof keeps that time, so a key read before
    /// a question appeared answers it however late it is handled (R89).
    pub fn handle_key_read_at(&mut self, chord: KeyChord, at: Instant) -> KeyOutcome {
        let principal = self.input_event(InputEvent::Key, at);
        self.handle_key_as(principal, chord)
    }

    /// Whose an input event the front end hands over now is: the owner's, typed now, when
    /// no request is being served (the front end calls between requests); inside a
    /// request (a test acting as a principal, a key fed while one is served) the event is
    /// that request's, read again: never a fresh proof of the owner (R75). In a scripted
    /// run (`--script`) it is the owner's, read again: the script's, not typed (R91).
    fn input_event(&self, event: InputEvent, at: Instant) -> Principal {
        match self.acting == Principal::EDOM {
            true if self.scripted_input => {
                Principal::Owner(OwnerProof::input(event, at).replayed())
            }
            true => Principal::Owner(OwnerProof::input(event, at)),
            false => self.acting.replayed(),
        }
    }

    /// Say that the front end's input is a script's (`edom-shell --script`), not the
    /// owner's at the keyboard: its keys, clicks and commands are the owner's read again,
    /// which answer no question only he answers and run no command kept for his own key
    /// (spec/security/principals.md#R91, grants-trust R47).
    pub fn set_scripted_input(&mut self, scripted: bool) {
        self.scripted_input = scripted;
    }

    /// Run a command by name as the front end's menu or command line does: the owner's
    /// act (R48). A command another command runs keeps who runs it:
    /// [`Editor::run_command_with_args`].
    pub fn run_command(&mut self, name: &str, prefix_arg: Option<i64>) -> KeyOutcome {
        let principal = self.input_event(InputEvent::Menu, (self.monotonic)());
        self.run_command_for(principal, name, prefix_arg, Vec::new())
    }

    /// [`Editor::run_command`] with arguments: a menu's command that names what it acts
    /// on (a history entry, a site), the owner's act (R48).
    pub fn menu_command(
        &mut self,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<crate::Value>,
    ) -> KeyOutcome {
        let principal = self.input_event(InputEvent::Menu, (self.monotonic)());
        self.run_command_for(principal, name, prefix_arg, args)
    }

    /// Run a command by name later for `principal`, kept from the request that queued the
    /// work: the owner's proof read again, never a front-end event's, which lasts only
    /// its event (spec/security/principals.md#R91). The front end's entries mint theirs
    /// where they are called ([`Editor::run_command`], [`Editor::menu_command`]).
    pub fn run_command_as(
        &mut self,
        principal: Principal,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<crate::Value>,
    ) -> KeyOutcome {
        self.run_command_for(principal.replayed(), name, prefix_arg, args)
    }

    /// Run a command by name for `principal`, as it is.
    fn run_command_for(
        &mut self,
        principal: Principal,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<crate::Value>,
    ) -> KeyOutcome {
        self.with_principal(principal, |ed| {
            ed.run_command_with_args(name, prefix_arg, args)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/principals#R75
    #[test]
    fn nothing_but_an_event_or_the_runtime_proves_the_owner() {
        let key = || Principal::Owner(OwnerProof::input(InputEvent::Key, Instant::now()));
        assert!(!Principal::EDOM.is_owner());
        assert!(Principal::named("(unknown)") == Principal::Unknown);
        assert!(Principal::named("remote-control") == Principal::RemoteControl(None));
        assert!(key().is_owner_at_front_end());
        let runtime = Principal::Owner(OwnerProof::owner_runtime());
        assert!(runtime.is_owner() && !runtime.is_owner_at_front_end());
        // Read again, a key is still the owner's but no longer typed now (R81).
        let again = key().replayed();
        assert!(again.is_owner() && !again.is_owner_at_front_end());
        assert!(again.same_party(&runtime));
    }

    // spec: security/principals#R79
    #[test]
    fn unknown_holds_no_grant_name() {
        assert_eq!(Principal::Unknown.grant_name(), None);
        assert_eq!(Principal::EDOM.grant_name(), None);
        assert_eq!(
            Principal::Page("https://a.example".into()).grant_name(),
            None
        );
        assert_eq!(Principal::named("p").grant_name(), Some("p"));
    }
}
