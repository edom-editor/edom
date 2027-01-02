//! Grants: what each principal may do (docs/architecture.md's invariant "One capability system"; the
//! security plan's P-16, P-17 and the start of P-22, `docs/design/decisions/security.md` SEC-0069 to SEC-0073).
//!
//! - **Principals** ([`Principal`]). Each feature of the core is one, by name; each Lisp
//!   package is one, by the name the runtime loaded it under ([`UNKNOWN_PACKAGE`] when it
//!   did not say). Pages are principals of the network check ([`crate::net`]).
//! - **Core features run what is on their list** ([`Grants::check_process`]): the pickers
//!   `rg`, version control `git` and `jj`, bookmark import `sqlite3`, the terminals the
//!   configured shell, `:!` in
//!   evil `sh`, caffeinate
//!   `/usr/bin/caffeinate` (by that absolute path only, decision 0038). A package's
//!   principal has the same kind of list, from its manifest, while it is enabled
//!   (decision 0039: envrc `direnv`, helia `helia` and a project's `sync.sh`, lsp its
//!   servers, agda `agda`, which its input method's source runs too, decision 0152). A
//!   feature's
//!   setting (a server, a shell, a helia executable) adds its program to the list when it
//!   is set. Anything else is refused: a bug or a project's data cannot make a feature run
//!   another program. Programs are compared by file name, except those listed by an
//!   absolute path ([`Grants::allow_core_path`]), which are compared whole.
//! - **Lisp packages run nothing** unless the owner granted it: a program by exact name,
//!   once or always. A refusal is immediate ([`ProcessErrorKind::NotGranted`]); the editor
//!   then asks the owner in the minibuffer, between commands, "Lisp command foo of package
//!   P wants to run curl" with `no`, `once` and `always`. Only a typed key answers
//!   ([`crate::minibuffer`]'s owner-only prompts), so a Lisp command cannot grant itself
//!   anything. `no`, or leaving the prompt, is remembered until edom quits. Nothing waits
//!   for the answer: the package tries again.
//! - **Kept** in the grants file (`~/Library/Application Support/edom/grants` in the app),
//!   one grant per line, sealed with the cookie key's tag like the extensions file
//!   (SEC-0066). Unlike that file, one with no tag is never taken once a seal is in the run:
//!   there was never an unsealed grants file to upgrade from. What is granted while the
//!   seal is coming is kept and written when it comes.
//! - **Network and files** of Lisp packages are grants of the same file
//!   ([`GrantKind::Net`], [`GrantKind::File`]): the runtime holds packages it was given
//!   with `--package` to them with a Racket security guard and asks through
//!   `access-refused` (`docs/reference/protocol.md` version 5).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use edom_protocol::{Effect, WireError};

use crate::command::Command;
use crate::editor::Editor;
use crate::fs::handle::{DirHandle, RelPath};
use crate::fs::{FileAccess, FsError, FsErrorKind};
use crate::here;
use crate::minibuffer::{AfterPrompt, Candidate, Prompt};
use crate::process::{Principal, ProcessCommand, ProcessError, ProcessErrorKind};

/// The package of a Lisp request the runtime did not name one for.
pub const UNKNOWN_PACKAGE: &str = "(unknown)";

/// Error kind of a request refused for want of a grant (on the wire for processes it is
/// `process-denied`).
pub const NOT_GRANTED: &str = "not-granted";

/// The core's features, as principals.
pub const PICKERS: &str = "pickers";
/// The core's input methods (TeX's reads files and runs nothing); a package's method runs
/// as its package (decision 0152).
pub const INPUT_METHOD: &str = "input-method";
pub const TERMINAL: &str = "terminal";
pub const EVIL_EX: &str = "evil-ex";
pub const CAFFEINATE: &str = "caffeinate";

/// The longest grants file read.
const MAX_GRANTS_FILE: u64 = 1 << 20;

/// The purpose of the grants file, in its seal.
pub(crate) const GRANTS_PURPOSE: &str = "lisp-grants";

const GRANTS_HEADER: &str = "# edom: what the owner granted Lisp packages (list-grants, \
                             revoke-grant). Written by edom.";

/// What a grant lets a package do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GrantKind {
    /// Run a program, named exactly as the package names it.
    Process,
    /// Reach a host on the network.
    Net,
    /// Read and write files at or below a directory.
    File,
    /// Run a fetched package's code whose content hash is the target, `sha256:HEX`
    /// (`use-package`, decision 0065): the owner's trust in exactly those bytes.
    Code,
    /// Run a command of class `external` without asking (the remote-control principal,
    /// decision 0070): the command by name.
    Command,
    /// Read the mirror of web pages of a site: their text, nodes, URL and title, and their
    /// field-edit buffers (spec/web/browser-security.md#R29): the site's host.
    Page,
    /// Call a function of the export registry another principal defined (decision 0184,
    /// spec/packages/model.md R17): the function by name.
    Function,
    /// Advise a command or function another principal defined (decision 0185,
    /// spec/packages/model.md R18): the command or function by name.
    Advise,
    /// Hear a hook another principal defined (decision 0186, spec/packages/model.md R83):
    /// the hook by name.
    Hook,
    /// Answer a service of the core's (decision 0186, spec/packages/model.md R83): the
    /// service by name (`annotate`, `mode-name`).
    Service,
}

impl GrantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantKind::Process => "process",
            GrantKind::Net => "net",
            GrantKind::File => "file",
            GrantKind::Code => "code",
            GrantKind::Command => "command",
            GrantKind::Page => "page",
            GrantKind::Function => "function",
            GrantKind::Advise => "advise",
            GrantKind::Hook => "hook",
            GrantKind::Service => "service",
        }
    }

    pub fn parse(text: &str) -> Option<GrantKind> {
        match text {
            "process" => Some(GrantKind::Process),
            "net" => Some(GrantKind::Net),
            "file" => Some(GrantKind::File),
            "code" => Some(GrantKind::Code),
            "command" => Some(GrantKind::Command),
            "page" => Some(GrantKind::Page),
            "function" => Some(GrantKind::Function),
            "advise" => Some(GrantKind::Advise),
            "hook" => Some(GrantKind::Hook),
            "service" => Some(GrantKind::Service),
            _ => None,
        }
    }

    /// Whether a grant of this kind is a power (spec/security/principals.md#R73): a
    /// program, a host, a directory or a site's pages. A package holding one runs in a
    /// sandboxed runtime of its own; packages that share one hold none (P11).
    pub fn is_power(self) -> bool {
        matches!(
            self,
            GrantKind::Process | GrantKind::Net | GrantKind::File | GrantKind::Page
        )
    }

    /// What the package wants, in a question: "run curl", "reach example.com".
    pub(crate) fn wants(self, target: &str) -> String {
        match self {
            GrantKind::Process => match ProgramGrant::parse(target) {
                Some(ProgramGrant {
                    program,
                    args: Some(args),
                }) => format!("run {program} only as: {program} {}", shown_patterns(&args)),
                _ => format!("run {target}"),
            },
            GrantKind::Net => format!("reach {target} on the network"),
            GrantKind::File => format!("read and write files in {target}"),
            GrantKind::Code => format!("run its code with content {target}"),
            GrantKind::Command => format!("run the external command {target}"),
            GrantKind::Page => format!("read the web pages of {target}"),
            GrantKind::Function => format!("call the function {target}"),
            GrantKind::Advise => format!("advise {target}"),
            GrantKind::Hook => format!("hear the hook {target}"),
            GrantKind::Service => format!("answer the service {target}"),
        }
    }
}

/// The names of version control's metadata, a directory or (git's worktrees) a file:
/// what the owner's tools read and run code from (broker R83).
pub const VCS_METADATA: &[&str] = &[".git", ".jj", ".hg"];

/// Files whose presence in a directory means edom, or the owner's tools, run code from it:
/// version control's metadata, build files, the environment direnv loads (grants-trust R60).
const RUNS_CODE_FROM: &[&str] = &[
    ".git",
    ".jj",
    ".hg",
    ".envrc",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "build.rs",
    "Cargo.toml",
    "latexmkrc",
    ".latexmkrc",
    "justfile",
    "Justfile",
    "flake.nix",
    "package.json",
    "lakefile.lean",
];

/// What a `process` grant's program can do, said plainly in the question that asks for it
/// (spec/security/grants-trust.md#R56): every program runs as the owner, with all his
/// rights, and some run any program they are told to, whatever their arguments.
pub fn program_note(target: &str) -> String {
    let (program, narrowed) = match ProgramGrant::parse(target) {
        Some(grant) => (grant.program, grant.args.is_some()),
        None => (target.to_owned(), false),
    };
    let name = program_name(&program).to_owned();
    match (runs_any_program(&name), narrowed) {
        (true, false) => format!("{name} can run any program as you."),
        (true, true) => format!("Even so, {name} can run any program as you."),
        (false, _) => format!("{name} runs as you, with all your rights."),
    }
}

/// Whether program `name` can run any program or code it is told to, by its arguments,
/// its configuration, its environment or the directory it runs in (shells and
/// interpreters, build tools and TeX, version control, archivers, package managers and
/// the tools that run commands: `env`, `xargs`, `find -exec`, `rg --pre`, `ssh`, `nohup`,
/// `xcrun`, ...): every program but the few edom knows run no other, compared on the
/// file name ASCII-case-insensitively, as APFS finds it (spec/security/grants-trust.md#R61).
fn runs_any_program(name: &str) -> bool {
    const RUNS_NO_OTHER: &[&str] = &[
        "cat",
        "echo",
        "printf",
        "ls",
        "wc",
        "head",
        "tail",
        "sort",
        "uniq",
        "cut",
        "tr",
        "date",
        "pwd",
        "true",
        "false",
        "sleep",
        "grep",
        "egrep",
        "fgrep",
        "diff",
        "cmp",
        "stat",
        "file",
        "du",
        "df",
        "mkdir",
        "rmdir",
        "touch",
        "cp",
        "mv",
        "rm",
        "ln",
        "chmod",
        "basename",
        "dirname",
        "realpath",
        "readlink",
        "which",
        "curl",
        "wget",
        "base64",
        "shasum",
        "sha256sum",
        "md5",
        "md5sum",
        "hexdump",
        "od",
        "tee",
        "uname",
        "whoami",
        "id",
        "hostname",
        "ping",
        "dig",
        "host",
        "nslookup",
        "kill",
        "ps",
        "pbcopy",
        "pbpaste",
        "say",
        "mdfind",
        "mdls",
        "aspell",
        "hunspell",
        "enchant-2",
    ];
    let name = name.to_ascii_lowercase();
    !RUNS_NO_OTHER.contains(&name.as_str())
}

/// An argument of a `process` grant's pattern (`#:args`, spec/security/grants-trust.md#R57).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgPattern {
    /// This argument exactly.
    Exact(String),
    /// Any one argument (`_`).
    One,
    /// Any further arguments, none included (`...`, last only).
    Rest,
}

/// A `process` grant's target, read: the program and, for a narrower grant, the
/// arguments it may be run with. Written `git` or `git #:args ("status" ...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramGrant {
    pub program: String,
    pub args: Option<Vec<ArgPattern>>,
}

const ARGS_MARK: &str = " #:args (";

impl ProgramGrant {
    /// The target of a grant for `program` with `args`.
    pub fn target(program: &str, args: Option<&[ArgPattern]>) -> String {
        match args {
            None => program.to_owned(),
            Some(args) => format!("{program}{ARGS_MARK}{})", written_patterns(args)),
        }
    }

    /// The target of the grant a run of `program` with exactly `args` needs.
    pub fn run(program: &str, args: &[String]) -> String {
        let exact: Vec<ArgPattern> = args.iter().cloned().map(ArgPattern::Exact).collect();
        ProgramGrant::target(program, Some(&exact))
    }

    /// Read a target; `None` when it names arguments it does not write well.
    pub fn parse(target: &str) -> Option<ProgramGrant> {
        let Some(at) = target.find(ARGS_MARK) else {
            return Some(ProgramGrant {
                program: target.to_owned(),
                args: None,
            });
        };
        let program = target[..at].to_owned();
        let rest = target[at + ARGS_MARK.len()..].strip_suffix(')')?;
        let mut args = Vec::new();
        let mut chars = rest.chars().peekable();
        loop {
            while chars.peek() == Some(&' ') {
                chars.next();
            }
            match chars.next() {
                None => break,
                Some('"') => {
                    let mut arg = String::new();
                    loop {
                        match chars.next()? {
                            '"' => break,
                            '\\' => arg.push(chars.next()?),
                            c => arg.push(c),
                        }
                    }
                    args.push(ArgPattern::Exact(arg));
                }
                Some('_') => args.push(ArgPattern::One),
                Some('.') => {
                    if chars.next()? != '.' || chars.next()? != '.' {
                        return None;
                    }
                    args.push(ArgPattern::Rest);
                }
                Some(_) => return None,
            }
            if !matches!(chars.peek(), None | Some(' ')) {
                return None;
            }
        }
        // `...` only last.
        let rest_at = args.iter().position(|a| *a == ArgPattern::Rest);
        if rest_at.is_some_and(|at| at + 1 != args.len()) || program.is_empty() {
            return None;
        }
        Some(ProgramGrant {
            program,
            args: Some(args),
        })
    }

    /// Whether this grant covers `wanted`: the same program, and for a narrower grant
    /// arguments its pattern matches (a run names them exactly; a wanted pattern is
    /// covered only by the same pattern).
    pub(crate) fn covers(&self, wanted: &ProgramGrant) -> bool {
        if self.program != wanted.program {
            return false;
        }
        let (Some(pattern), Some(args)) = (&self.args, &wanted.args) else {
            return self.args.is_none();
        };
        if pattern == args {
            return true;
        }
        if args.iter().any(|a| !matches!(a, ArgPattern::Exact(_))) {
            return false;
        }
        for (i, p) in pattern.iter().enumerate() {
            match p {
                ArgPattern::Rest => return true,
                ArgPattern::One => {
                    if args.get(i).is_none() {
                        return false;
                    }
                }
                ArgPattern::Exact(_) => {
                    if args.get(i) != Some(p) {
                        return false;
                    }
                }
            }
        }
        pattern.len() == args.len()
    }
}

fn written_patterns(args: &[ArgPattern]) -> String {
    args.iter()
        .map(|a| match a {
            ArgPattern::Exact(text) => {
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            }
            ArgPattern::One => "_".to_owned(),
            ArgPattern::Rest => "...".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// As the owner reads them: `status ...`.
fn shown_patterns(args: &[ArgPattern]) -> String {
    args.iter()
        .map(|a| match a {
            ArgPattern::Exact(text) if !text.is_empty() && !text.contains([' ', '"']) => {
                text.clone()
            }
            ArgPattern::Exact(text) => format!("{text:?}"),
            ArgPattern::One => "_".to_owned(),
            ArgPattern::Rest => "...".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One thing a Lisp package may do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Grant {
    pub package: String,
    pub kind: GrantKind,
    pub target: String,
}

impl Grant {
    pub fn new(package: impl Into<String>, kind: GrantKind, target: impl Into<String>) -> Grant {
        Grant {
            package: package.into(),
            kind,
            target: target.into(),
        }
    }

    /// Whether this grant covers `wanted`: the same package and kind, and for files a
    /// target at or below this one.
    fn covers(&self, wanted: &Grant) -> bool {
        self.package == wanted.package
            && self.kind == wanted.kind
            && match self.kind {
                GrantKind::File => file_target_covers(&self.target, &wanted.target),
                GrantKind::Net | GrantKind::Page => {
                    self.target.eq_ignore_ascii_case(&wanted.target)
                }
                GrantKind::Process => match (
                    ProgramGrant::parse(&self.target),
                    ProgramGrant::parse(&wanted.target),
                ) {
                    (Some(grant), Some(wanted)) => grant.covers(&wanted),
                    _ => false,
                },
                GrantKind::Code
                | GrantKind::Command
                | GrantKind::Function
                | GrantKind::Advise
                | GrantKind::Hook
                | GrantKind::Service => self.target == wanted.target,
            }
    }

    fn line(&self) -> Option<String> {
        let clean = |s: &str| !s.is_empty() && !s.contains(['\t', '\n', '\r']);
        (clean(&self.package) && clean(&self.target) && self.target_fits())
            .then(|| format!("{}\t{}\t{}", self.kind.as_str(), self.package, self.target))
    }

    /// Whether the target is of the form its kind takes (spec/security/grants-trust.md#R35):
    /// a `file` target absolute and normal, a `net` target a host with at most a port, a
    /// `code` target a SHA-256 digest, a `process` or `command` target with no control
    /// character.
    pub(crate) fn target_fits(&self) -> bool {
        let target = self.target.as_str();
        let controls = target.chars().any(char::is_control);
        match self.kind {
            GrantKind::File => {
                let path = Path::new(target);
                path.is_absolute()
                    && !controls
                    && path.components().all(|c| {
                        !matches!(
                            c,
                            std::path::Component::CurDir | std::path::Component::ParentDir
                        )
                    })
                    && !target.contains("/./")
                    && !target.ends_with("/.")
            }
            // A host (https on its default port), or `SCHEME://HOST[:PORT]` (browser R57).
            GrantKind::Page => {
                let (rest, scheme) = match target.split_once("://") {
                    Some((scheme, rest)) => (rest, Some(scheme)),
                    None => (target, None),
                };
                let (host, port) = match (scheme, rest.rsplit_once(':')) {
                    (Some(_), Some((host, port))) => (host, Some(port)),
                    _ => (rest, None),
                };
                !host.is_empty()
                    && scheme
                        .is_none_or(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic()))
                    && !host.contains(['/', ':', '@'])
                    && !host.chars().any(|c| c.is_whitespace() || c.is_control())
                    && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            }
            GrantKind::Net => {
                let (host, port) = match target.split_once(':') {
                    Some((host, port)) => (host, Some(port)),
                    None => (target, None),
                };
                !host.is_empty()
                    && !host.contains(['/', ':'])
                    && !host.chars().any(|c| c.is_whitespace() || c.is_control())
                    && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            }
            GrantKind::Code => target.strip_prefix("sha256:").is_some_and(|hex| {
                hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }),
            // A program's arguments, if it names them, are written as they are read (R57).
            GrantKind::Process => !controls && ProgramGrant::parse(target).is_some(),
            GrantKind::Command
            | GrantKind::Function
            | GrantKind::Advise
            | GrantKind::Hook
            | GrantKind::Service => !controls,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// Programs each core feature may run, by file name.
    core: HashMap<&'static str, BTreeSet<String>>,
    /// Granted always (kept in the grants file).
    saved: BTreeSet<Grant>,
    /// Granted for one use each.
    once: Vec<Grant>,
    /// Asked about and refused, this session.
    declined: BTreeSet<Grant>,
    /// Lines of the grants file of a kind this build does not know (another build's), kept
    /// as read and written back after the known grants (spec/security/grants-trust.md#R52).
    unknown: Vec<String>,
    /// The kinds a package `use-package` declared may have (its `#:grants`, decision
    /// 0065); any other kind is refused to it whatever was granted. A package not here
    /// is not held to a declaration.
    declared: HashMap<String, BTreeSet<GrantKind>>,
    /// Kinds granted whole to a principal, whatever the target: what the owner's setting
    /// `remote-control-grants` gives the remote-control principal (decision 0070). Never
    /// kept in the grants file: the setting is set again at every start.
    blanket: HashMap<String, BTreeSet<GrantKind>>,
    /// The packages that share a sandboxed runtime with others: they hold no power,
    /// whatever was granted, until they load in a runtime of their own
    /// (spec/security/principals.md#R73, P11). Set by the Lisp host as it places them.
    shared: HashSet<String>,
    /// The directories of `file` grants, each opened once at its first use, by the grant
    /// (spec/security/broker.md#R80, P8): every brokered access below one is made through
    /// it. A grant taken back takes its handle with it.
    handles: HashMap<Grant, DirHandle>,
    /// The definition each `command` grant is a handle on: the file that defined the
    /// owner's command when the grant was first used (spec/security/principals.md#R85).
    commands: HashMap<Grant, String>,
    /// The files the owner picked in a package's file prompt, each granted to the package
    /// that opened the prompt for this session, by a `file` grant whose target is the file,
    /// and whether the prompt asked to write it (spec/security/grants-trust.md#R58, the
    /// powerbox). Never kept in the grants file.
    picked: BTreeMap<Grant, bool>,
    /// What the build grants each enabled native package: its manifest's powers of the
    /// registry's kinds (function, advise, hook, service, command, page), held while it is
    /// enabled (decision 0187). Never kept in the grants file, never revoked by the owner
    /// but by disabling the package.
    built: HashMap<String, BTreeSet<Grant>>,
}

/// What every principal may do. Cheap to clone: every copy is the same table, shared by
/// the process choke point on every thread.
#[derive(Clone)]
pub struct Grants {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for Grants {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grants")
            .field("state", &self.lock())
            .finish()
    }
}

/// Whether a `file` grant for `target` covers `wanted`: a local directory local paths at
/// or below it; a remote directory (canonical) remote names on the same identity at or
/// below it. A local grant never covers a remote file, nor a remote grant a local one
/// (spec/platform/remote-files.md#R115).
fn file_target_covers(target: &str, wanted: &str) -> bool {
    use crate::remote::FileName;
    match (
        FileName::looks_remote(target),
        FileName::looks_remote(wanted),
    ) {
        (false, false) => Path::new(wanted).starts_with(target),
        (true, true) => match (FileName::parse(target), FileName::parse(wanted)) {
            (Ok(FileName::Remote(root)), Ok(FileName::Remote(name))) => root.covers(&name),
            _ => false,
        },
        _ => false,
    }
}

/// The file name of `program`: what a core feature's list holds.
fn program_name(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

impl Default for Grants {
    fn default() -> Grants {
        let grants = Grants {
            state: Arc::default(),
        };
        grants.allow_core(PICKERS, "rg");
        grants.allow_core(EVIL_EX, "sh");
        // By its absolute path only: no `caffeinate` found on `PATH` (decision 0038).
        grants.allow_core_path(CAFFEINATE, crate::caffeinate::CAFFEINATE_PROGRAM);
        grants
    }
}

impl Grants {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Let the core's `feature` run `program` (compared by file name): a feature's own
    /// setting names it.
    pub fn allow_core(&self, feature: &'static str, program: &str) {
        let name = program_name(program);
        if name.is_empty() {
            return;
        }
        self.lock()
            .core
            .entry(feature)
            .or_default()
            .insert(name.to_owned());
    }

    /// Let the core's `feature` run the program at the absolute path `path` and nothing
    /// else of that name: a program of the same file name elsewhere, or looked up on
    /// `PATH`, is refused.
    pub fn allow_core_path(&self, feature: &'static str, path: &str) {
        if !Path::new(path).is_absolute() {
            return;
        }
        self.lock()
            .core
            .entry(feature)
            .or_default()
            .insert(path.to_owned());
    }

    /// Make `feature`'s list exactly `programs` (compared by file name) and `paths`
    /// (absolute, compared whole): what a package may run, worked out again when its
    /// manifest or a setting naming programs changes (decision 0101).
    pub fn set_core(
        &self,
        feature: &'static str,
        programs: impl IntoIterator<Item = String>,
        paths: impl IntoIterator<Item = String>,
    ) {
        let mut list: BTreeSet<String> = programs
            .into_iter()
            .map(|p| program_name(&p).to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        list.extend(paths.into_iter().filter(|p| Path::new(p).is_absolute()));
        self.lock().core.insert(feature, list);
    }

    /// Take every program from `feature`'s list: a package that was disabled
    /// (decision 0039) runs nothing until it is enabled again.
    pub fn disallow_core(&self, feature: &str) {
        self.lock().core.remove(feature);
    }

    /// The programs each core feature may run.
    pub fn core_lists(&self) -> Vec<(&'static str, Vec<String>)> {
        let mut lists: Vec<_> = self
            .lock()
            .core
            .iter()
            .map(|(feature, programs)| (*feature, programs.iter().cloned().collect()))
            .collect();
        lists.sort();
        lists
    }

    /// Hold `package` to the kinds of grant in `kinds` (its `use-package` declaration),
    /// or, with `None`, to no declaration.
    pub fn set_declared(&self, package: &str, kinds: Option<BTreeSet<GrantKind>>) {
        let mut state = self.lock();
        match kinds {
            Some(kinds) => {
                state.declared.insert(package.to_owned(), kinds);
            }
            None => {
                state.declared.remove(package);
            }
        }
    }

    /// Whether `package` may have a grant of `kind` at all: it declared the kind, or it is
    /// held to no declaration. The owner's trust in a package's code is not something it
    /// declares.
    pub fn declares(&self, package: &str, kind: GrantKind) -> bool {
        // `(unknown)` holds nothing, whatever was granted to that name
        // (spec/security/principals.md#R63).
        if package == UNKNOWN_PACKAGE {
            return false;
        }
        kind == GrantKind::Code
            || self
                .lock()
                .declared
                .get(package)
                .is_none_or(|kinds| kinds.contains(&kind))
    }

    /// Grant `package` every target of each of `kinds`, in place of what it had so
    /// granted ([`State::blanket`]); an empty list takes them all back.
    pub fn set_blanket(&self, package: &str, kinds: BTreeSet<GrantKind>) {
        let mut state = self.lock();
        if kinds.is_empty() {
            state.blanket.remove(package);
        } else {
            state.blanket.insert(package.to_owned(), kinds);
        }
        Grants::forget_handles(&mut state);
    }

    /// Whether `package` holds every target of `kind` ([`Grants::set_blanket`]).
    pub fn has_blanket(&self, package: &str, kind: GrantKind) -> bool {
        self.lock()
            .blanket
            .get(package)
            .is_some_and(|kinds| kinds.contains(&kind))
    }

    /// Whether `wanted` is granted, using up a grant for one use if that is what covers it.
    pub fn take(&self, wanted: &Grant) -> bool {
        if !self.declares(&wanted.package, wanted.kind) {
            return false;
        }
        let mut state = self.lock();
        if wanted.kind.is_power() && state.shared.contains(&wanted.package) {
            return false;
        }
        if state
            .blanket
            .get(&wanted.package)
            .is_some_and(|kinds| kinds.contains(&wanted.kind))
        {
            return true;
        }
        if state.saved.iter().any(|grant| grant.covers(wanted)) {
            return true;
        }
        if let Some(at) = state.once.iter().position(|grant| grant.covers(wanted)) {
            state.once.remove(at);
            return true;
        }
        false
    }

    /// Whether `wanted` is granted, without using anything up.
    pub fn allows(&self, wanted: &Grant) -> bool {
        // The one file the owner picked in the package's prompt (R58).
        if wanted.kind == GrantKind::File && self.lock().picked.contains_key(wanted) {
            return true;
        }
        if wanted.kind.is_power() && self.is_shared(&wanted.package) {
            return false;
        }
        self.held(wanted)
    }

    /// Whether `wanted` is granted, whether its package shares a runtime or not: what it
    /// will hold in a runtime of its own.
    fn held(&self, wanted: &Grant) -> bool {
        if !self.declares(&wanted.package, wanted.kind) {
            return false;
        }
        let state = self.lock();
        state
            .blanket
            .get(&wanted.package)
            .is_some_and(|kinds| kinds.contains(&wanted.kind))
            || state.saved.iter().any(|grant| grant.covers(wanted))
            || state.once.iter().any(|grant| grant.covers(wanted))
            || state
                .built
                .get(&wanted.package)
                .is_some_and(|built| built.iter().any(|grant| grant.covers(wanted)))
    }

    /// Make what the build grants native package `package`, enabled, exactly `grants` (its
    /// manifest's powers, decision 0187).
    pub fn set_built(&self, package: &str, grants: BTreeSet<Grant>) {
        self.lock().built.insert(package.to_owned(), grants);
    }

    /// Take back what the build granted native package `package`: it was disabled.
    pub fn clear_built(&self, package: &str) {
        self.lock().built.remove(package);
    }

    /// Whether the build granted `wanted` to its native package: what a native package's
    /// manifest declares, owner-only things included (decision 0187).
    pub fn built_allows(&self, wanted: &Grant) -> bool {
        self.lock()
            .built
            .get(&wanted.package)
            .is_some_and(|built| built.iter().any(|grant| grant.covers(wanted)))
    }

    /// Whether `package` is an enabled native package (what the build grants is held).
    pub fn is_built(&self, package: &str) -> bool {
        self.lock().built.contains_key(package)
    }

    /// Whether `package` holds or may be given a power (spec/security/principals.md#R73):
    /// its `use-package` declaration names a kind of power in `#:grants`, or the owner
    /// granted it one (for good, or for one use not yet used). Such a package runs in a
    /// sandboxed runtime of its own; any other may share one. `(unknown)` holds nothing.
    pub fn holds_power(&self, package: &str) -> bool {
        if package == UNKNOWN_PACKAGE {
            return false;
        }
        let state = self.lock();
        let declared = state.declared.get(package);
        let declares = |kind: GrantKind| declared.is_none_or(|kinds| kinds.contains(&kind));
        declared.is_some_and(|kinds| kinds.iter().any(|k| k.is_power()))
            || state
                .saved
                .iter()
                .chain(&state.once)
                .any(|g| g.package == package && g.kind.is_power() && declares(g.kind))
            || state
                .blanket
                .get(package)
                .is_some_and(|kinds| kinds.iter().any(|k| k.is_power()))
    }

    /// The hosts `package` may reach through the core's brokered fetch (protocol 24): the
    /// targets of its `net` grants, for good and for one use, and whether it was granted
    /// the network whole (`true`: every host). Nothing for a package that shares a
    /// runtime, one whose declaration has no `net`, or `(unknown)`.
    pub fn net_hosts(&self, package: &str) -> (Vec<String>, bool) {
        if package == UNKNOWN_PACKAGE
            || !self.declares(package, GrantKind::Net)
            || self.is_shared(package)
        {
            return (Vec::new(), false);
        }
        let state = self.lock();
        let any = state
            .blanket
            .get(package)
            .is_some_and(|kinds| kinds.contains(&GrantKind::Net));
        let hosts = state
            .saved
            .iter()
            .chain(&state.once)
            .filter(|g| g.package == package && g.kind == GrantKind::Net)
            .map(|g| g.target.clone())
            .collect();
        (hosts, any)
    }

    /// The handle a `file` grant of `package` reaches `path` through (absolute, links
    /// resolved), and `path` below it (spec/security/broker.md#R80, principals P8): the
    /// covering grant with the longest directory, for good or for one use, or the whole
    /// file system for a blanket `file` grant. The directory is opened at the grant's first
    /// use and kept until the grant is taken back; `None` when no grant of `package` covers
    /// `path`, a package that shares a runtime and `(unknown)` holding none. Another
    /// principal's handle is never reached: they are kept by grant, and the grant names its
    /// package.
    ///
    /// A file the owner picked (R58) is reached through a handle on its directory, by its
    /// name only, and written only when its prompt asked to write it (`writes`).
    pub fn file_handle(
        &self,
        files: &FileAccess,
        package: &str,
        path: &Path,
        writes: bool,
    ) -> Result<Option<(DirHandle, RelPath)>, FsError> {
        if package == UNKNOWN_PACKAGE {
            return Ok(None);
        }
        let wanted = Grant::new(package, GrantKind::File, path.to_string_lossy());
        // Directory grants are powers: none for a package that shares a runtime, nor of a
        // kind its declaration leaves out (R73). A pick is the owner's act on one file, and
        // holds for either (R58).
        let directories = self.declares(package, GrantKind::File) && !self.is_shared(package);
        let covering = if !directories {
            None
        } else {
            let state = self.lock();
            if state
                .blanket
                .get(package)
                .is_some_and(|kinds| kinds.contains(&GrantKind::File))
            {
                Some(Grant::new(package, GrantKind::File, "/"))
            } else {
                state
                    .saved
                    .iter()
                    .chain(&state.once)
                    .filter(|grant| {
                        grant.covers(&wanted)
                            && !crate::remote::FileName::looks_remote(&grant.target)
                    })
                    .max_by_key(|grant| grant.target.len())
                    .cloned()
            }
        };
        // A directory grant covers more than a pick; a pick is used only where none does.
        let picked = match covering {
            Some(_) => None,
            None => {
                let state = self.lock();
                state
                    .picked
                    .iter()
                    .find(|(grant, _)| grant.covers(&wanted) && grant.target == wanted.target)
                    .map(|(grant, write)| (grant.clone(), *write))
            }
        };
        if let Some((grant, write)) = picked {
            if writes && !write {
                return Err(FsError::new(
                    FsErrorKind::PermissionDenied,
                    format!(
                        "{package} may read {}, which you picked, but not write it",
                        path.display()
                    ),
                ));
            }
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                return Ok(None);
            };
            let cached = self.lock().handles.get(&grant).cloned();
            let handle = match cached {
                Some(handle) => handle,
                None => {
                    let opened = files.open_dir_handle(dir)?;
                    self.lock()
                        .handles
                        .entry(grant.clone())
                        .or_insert(opened)
                        .clone()
                }
            };
            return Ok(Some((handle, RelPath::new(Path::new(name))?)));
        }
        let Some(grant) = covering else {
            return Ok(None);
        };
        let cached = self.lock().handles.get(&grant).cloned();
        let handle = match cached {
            Some(handle) => handle,
            None => {
                let opened = files.open_dir_handle(Path::new(&grant.target))?;
                self.lock()
                    .handles
                    .entry(grant.clone())
                    .or_insert(opened)
                    .clone()
            }
        };
        let below = path
            .strip_prefix(handle.root())
            .or_else(|_| path.strip_prefix(&grant.target))
            .map_err(|_| {
                FsError::new(
                    FsErrorKind::PermissionDenied,
                    format!("{} is not below {}", path.display(), grant.target),
                )
            })?;
        // Version control's metadata runs as the owner when his tools read it (hooks,
        // `core.fsmonitor`, aliases): below a granted directory it is not the package's to
        // change, unless the grant names that directory itself (broker R83).
        if writes {
            if let Some(meta) = below.components().find_map(|part| match part {
                std::path::Component::Normal(name) => VCS_METADATA
                    .iter()
                    .find(|meta| std::ffi::OsStr::new(meta) == name)
                    .copied(),
                _ => None,
            }) {
                return Err(FsError::new(
                    FsErrorKind::PermissionDenied,
                    format!(
                        "{package} may not change {}: it is version control's metadata \
                         ({meta}), which runs code as you; grant {meta} itself to allow it",
                        path.display()
                    ),
                ));
            }
        }
        Ok(Some((handle, RelPath::new(below)?)))
    }

    /// Grant `package` the one file `path` the owner picked in its prompt, for this session,
    /// to read, and to write if `write` (R58).
    pub fn pick(&self, package: &str, path: &Path, write: bool) {
        if package == UNKNOWN_PACKAGE {
            return;
        }
        let grant = Grant::new(package, GrantKind::File, path.to_string_lossy());
        let mut state = self.lock();
        let write = write || state.picked.get(&grant).copied().unwrap_or(false);
        state.picked.insert(grant, write);
    }

    /// The files the owner picked for packages this session, and whether each may be
    /// written.
    pub fn picked(&self) -> Vec<(Grant, bool)> {
        self.lock()
            .picked
            .iter()
            .map(|(grant, write)| (grant.clone(), *write))
            .collect()
    }

    /// Whether `grant`, a `command` grant, is a handle on the command `definer` defines:
    /// minted on that definition at its first use, and true after only while the same file
    /// defines it (principals R85).
    pub fn command_handle(&self, grant: &Grant, definer: &str) -> bool {
        let mut state = self.lock();
        let minted = state
            .commands
            .entry(grant.clone())
            .or_insert_with(|| definer.to_owned());
        minted == definer
    }

    /// Drop the handle of `grant`, a `command` grant, and its uses for one: the next yes
    /// mints it again. The grant kept for good is taken back by [`Editor::revoke_grant`].
    pub fn forget_command_handle(&self, grant: &Grant) {
        let mut state = self.lock();
        state.commands.remove(grant);
        state.once.retain(|g| g != grant);
    }

    /// Close the handles of grants no longer held (R80): a grant taken back stops working
    /// through its handle as by its name.
    fn forget_handles(state: &mut State) {
        let State {
            handles,
            commands,
            saved,
            once,
            blanket,
            picked,
            ..
        } = state;
        commands.retain(|grant, _| saved.contains(grant) || once.contains(grant));
        handles.retain(|grant, handle| {
            let held = saved.contains(grant)
                || once.contains(grant)
                || picked.contains_key(grant)
                || blanket
                    .get(&grant.package)
                    .is_some_and(|kinds| kinds.contains(&GrantKind::File));
            // A job that took the handle before stops with it (broker R87).
            if !held {
                handle.close();
            }
            held
        });
    }

    /// Say whether `package` shares a sandboxed runtime with other packages: while it
    /// does, it holds no power (spec/security/principals.md#R73).
    pub fn set_shared(&self, package: &str, shared: bool) {
        let mut state = self.lock();
        if shared {
            state.shared.insert(package.to_owned());
        } else {
            state.shared.remove(package);
        }
    }

    /// Whether `package` shares a sandboxed runtime with other packages.
    pub fn is_shared(&self, package: &str) -> bool {
        self.lock().shared.contains(package)
    }

    /// The grants kept for good.
    pub fn saved(&self) -> Vec<Grant> {
        self.lock().saved.iter().cloned().collect()
    }

    /// The grants of `package` kept for good, as the runtime is told them.
    pub fn saved_of(&self, package: &str) -> Vec<Grant> {
        self.lock()
            .saved
            .iter()
            .filter(|grant| grant.package == package)
            .cloned()
            .collect()
    }

    fn declined(&self, wanted: &Grant) -> bool {
        self.lock().declined.contains(wanted)
    }

    /// The capability check for running a program: a core feature runs only what is on
    /// its list, a Lisp package only what it was granted ([`ProcessErrorKind::NotGranted`]
    /// otherwise). A grant for one use is used up.
    pub(crate) fn check_process(
        &self,
        principal: &Principal,
        command: &ProcessCommand,
    ) -> Result<(), ProcessError> {
        match principal {
            Principal::Core(feature) => {
                let name = program_name(&command.program);
                let listed = self.lock().core.get(feature).is_some_and(|programs| {
                    programs.contains(name) || programs.contains(command.program.as_str())
                });
                if self.is_built(feature) {
                    crate::package::powers::note(feature, "process", name, listed);
                }
                if listed {
                    Ok(())
                } else {
                    Err(ProcessError::new(
                        ProcessErrorKind::Denied,
                        format!(
                            "{principal} may not run {}: it is not one of that feature's \
                             programs",
                            command.program
                        ),
                    ))
                }
            }
            // The owner's own code holds every program, as he does (principals D42): his
            // runtime's connection is his (P1); the trust check still applies.
            Principal::Owner { .. } => Ok(()),
            Principal::Lisp { package, .. } => {
                if self.take(&Grant::new(
                    package.clone(),
                    GrantKind::Process,
                    ProgramGrant::run(&command.program, &command.args),
                )) {
                    Ok(())
                } else {
                    Err(ProcessError::new(
                        ProcessErrorKind::NotGranted,
                        format!(
                            "{principal} may not run {}: the owner has not allowed it \
                             (list-grants)",
                            command.program
                        ),
                    ))
                }
            }
        }
    }

    fn saved_text(&self) -> String {
        let mut text = format!("{GRANTS_HEADER}\n");
        for grant in &self.lock().saved {
            if let Some(line) = grant.line() {
                text.push_str(&line);
                text.push('\n');
            }
        }
        for line in &self.lock().unknown {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    /// Bring the grants file's `text`, as another edom may have written it since this one
    /// last read or wrote it (`baseline`), into what is kept: what this run granted for good
    /// since then is added, what it revoked is taken out, and the rest is the file's, so
    /// that a grant another run revoked is not written back (spec/shell/app.md#R115).
    fn merge_saved(&self, text: &str, baseline: &BTreeSet<Grant>) {
        let disk = Grants {
            state: Arc::default(),
        };
        disk.load_text(text);
        let (disk_saved, disk_unknown) = {
            let disk = disk.lock();
            (disk.saved.clone(), disk.unknown.clone())
        };
        let mut state = self.lock();
        let added: BTreeSet<Grant> = state.saved.difference(baseline).cloned().collect();
        let removed: BTreeSet<Grant> = baseline.difference(&state.saved).cloned().collect();
        let mut merged: BTreeSet<Grant> = disk_saved.difference(&removed).cloned().collect();
        merged.extend(added);
        state.saved = merged;
        Grants::forget_handles(&mut state);
        for line in disk_unknown {
            if !state.unknown.contains(&line) {
                state.unknown.push(line);
            }
        }
    }

    /// The grants kept for good, as a set.
    fn saved_set(&self) -> BTreeSet<Grant> {
        self.lock().saved.clone()
    }

    /// Add what `text`, a grants file, grants for good.
    fn load_text(&self, text: &str) {
        let mut state = self.lock();
        for line in text.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let mut fields = line.splitn(3, '\t');
            let (Some(kind), Some(package), Some(target)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            // A target not of its kind's form is skipped, and dropped at the next write (R35).
            match GrantKind::parse(kind) {
                Some(kind) => {
                    let grant = Grant::new(package, kind, target);
                    if grant.target_fits() {
                        state.saved.insert(grant);
                    }
                }
                // Another build's kind: kept, never allowed here (R52).
                None => {
                    if !state.unknown.iter().any(|kept| kept == line) {
                        state.unknown.push(line.to_owned());
                    }
                }
            }
        }
    }
}

/// A question about a grant, waiting to be asked.
#[derive(Debug, Clone)]
struct Ask {
    grant: Grant,
    /// Who asked, for the question: "Lisp command foo of package P".
    who: String,
}

/// The editor's side of the grants: the file and the questions.
#[derive(Debug, Default)]
pub(crate) struct GrantAsks {
    file: Option<PathBuf>,
    pending: Vec<Ask>,
    /// The grants file waits for the seal: it is read when it comes.
    unread: bool,
    /// The grants file did not read and could not be moved aside: it is not written over.
    broken: bool,
    /// Grants the owner answered, for the host to tell the runtime ([`Editor::take_new_grants`]).
    answered: Vec<(Grant, bool)>,
    /// The question open now, and its prompt's serial.
    asking: Option<(Grant, u64)>,
    /// The packages that asked past the bounds of the queue: asked about no more this
    /// session (R32).
    flooded: HashSet<String>,
    /// What the file held when this run last read or wrote it: a write keeps what another
    /// run changed in it since ([`Grants::merge_saved`]).
    baseline: BTreeSet<Grant>,
}

/// At most this many questions wait per package, and in all (spec/security/grants-trust.md#R32).
const GRANT_ASKS_PER_PACKAGE: usize = 8;
const GRANT_ASKS_MAX: usize = 64;

fn grant_error(message: impl Into<String>) -> WireError {
    WireError::new(NOT_GRANTED, message)
}

impl Editor {
    /// What every principal may run, fetch and open.
    pub fn grants(&self) -> &Grants {
        self.broker.processes().grants()
    }

    /// Keep the grants in `file` from now on, and read the ones it holds, sealed as the
    /// web files are (`None`: in memory only, the default). Read once the seal is here
    /// if it is coming.
    pub fn set_grants_file(&mut self, file: Option<PathBuf>) {
        self.broker.grant_asks.file = file;
        self.broker.grant_asks.unread = true;
        self.grants_file_unsealed();
    }

    /// The file the grants are kept in.
    pub fn grants_file(&self) -> Option<&Path> {
        self.broker.grant_asks.file.as_deref()
    }

    /// Read the grants file if it waited for the seal and the seal is here; keep what was
    /// granted meanwhile as well, and write both.
    pub(crate) fn grants_file_unsealed(&mut self) {
        if !self.broker.grant_asks.unread || !self.web_seal_settled() {
            return;
        }
        self.broker.grant_asks.unread = false;
        if self.broker.grant_asks.file.is_none() {
            return;
        }
        // No key this run: the file is neither read nor written (R43).
        if self.owner_files_unsealed_off() {
            self.broker.grant_asks.file = None;
            return;
        }
        let Some(file) = self.broker.grant_asks.file.clone() else {
            return;
        };
        let meanwhile = !self.grants().saved().is_empty();
        match self.read_sealed_strict(&file, GRANTS_PURPOSE, MAX_GRANTS_FILE) {
            Ok(Some(text)) => {
                let disk = Grants {
                    state: Arc::default(),
                };
                disk.load_text(&text);
                self.broker.grant_asks.baseline = disk.saved_set();
                self.grants().load_text(&text);
            }
            Ok(None) => {}
            // Not used, said, and moved aside before anything is written over it; one that
            // cannot be moved is not written this run (spec/security/grants-trust.md#R44).
            Err(why) => {
                let aside = if self.web_seal_unavailable() {
                    String::new()
                } else {
                    match self.broker.files().move_aside_broken(&file) {
                        Ok(moved) => format!("; it was moved to {}", moved.display()),
                        Err(_) => {
                            self.broker.grant_asks.broken = true;
                            String::new()
                        }
                    }
                };
                self.set_message(format!(
                    "The grants to Lisp packages in {} were not used: {why}{aside}",
                    file.display()
                ));
            }
        }
        // The runtime enforces network and file grants: it is told them all.
        let kept: Vec<(Grant, bool)> = self
            .grants()
            .saved()
            .into_iter()
            .filter(|grant| matches!(grant.kind, GrantKind::Net | GrantKind::File))
            .map(|grant| (grant, true))
            .collect();
        self.broker.grant_asks.answered.extend(kept);
        if meanwhile {
            self.save_grants();
        }
        // Trust in fetched packages is among them (decision 0065).
        self.use_packages_grants_read();
    }

    /// Whether the grants file waits for the seal, and so is not read yet.
    pub(crate) fn grant_asks_unread(&self) -> bool {
        self.broker.grant_asks.unread && self.broker.grant_asks.file.is_some()
    }

    fn save_grants(&mut self) {
        let Some(file) = self.broker.grant_asks.file.clone() else {
            return;
        };
        // A file that did not read and could not be moved aside is not written over (R44).
        if self.broker.grant_asks.broken {
            self.set_message(format!(
                "The grants are kept until edom quits: {} could not be read or moved aside",
                file.display()
            ));
            return;
        }
        // Another edom may have written the file since (two runs when the one-edom lock
        // could not be taken): what it changed is kept, not written over. A file that does
        // not read now is written as before.
        if self.web_seal_ready() {
            let baseline = self.broker.grant_asks.baseline.clone();
            if let Ok(text) = self.read_sealed_strict(&file, GRANTS_PURPOSE, MAX_GRANTS_FILE) {
                self.grants()
                    .merge_saved(text.as_deref().unwrap_or(""), &baseline);
            }
        }
        let text = self.grants().saved_text();
        // With backups of what was there (FILES-0017). A seal still awaited writes nothing.
        if self.web_seal_settled() {
            self.broker.files().keep_backups(&file, text.len() as u64);
        }
        match self.write_sealed(&file, GRANTS_PURPOSE, &text) {
            Ok(()) => self.broker.grant_asks.baseline = self.grants().saved_set(),
            Err(why) => self.set_message(format!("The grants were not saved: {why}")),
        }
    }

    /// Grant `grant`: for good (kept in the grants file) if `always`, else for one use. For
    /// the host and tests; the owner's way is the question a refusal asks.
    pub fn grant(&mut self, grant: Grant, always: bool) {
        // Nothing is granted to what no one can be shown to have made (R63).
        if grant.package == UNKNOWN_PACKAGE {
            return;
        }
        {
            let grants = self.grants();
            let mut state = grants.lock();
            state.declined.remove(&grant);
            if always {
                state.saved.insert(grant.clone());
            } else {
                state.once.push(grant.clone());
            }
        }
        self.broker
            .grant_asks
            .pending
            .retain(|ask| !(always && ask.grant == grant));
        if grant.kind.is_power() && self.grants().is_shared(&grant.package) {
            self.set_message(moves_message(&grant.package));
        }
        self.broker.grant_asks.answered.push((grant, always));
        if always {
            self.save_grants();
        }
    }

    /// Take back a grant kept for good. Whether there was one.
    pub fn revoke_grant(&mut self, grant: &Grant) -> bool {
        let removed = {
            let grants = self.grants();
            let mut state = grants.lock();
            let removed = state.saved.remove(grant) | state.picked.remove(grant).is_some();
            Grants::forget_handles(&mut state);
            removed
        };
        if removed {
            self.save_grants();
        }
        removed
    }

    /// What the owner granted since the last call, and whether for good: the Lisp host
    /// tells the runtime ([`GrantKind::Net`] and [`GrantKind::File`] are enforced there).
    pub fn take_new_grants(&mut self) -> Vec<(Grant, bool)> {
        std::mem::take(&mut self.broker.grant_asks.answered)
    }

    /// `who` was refused `grant`: ask the owner about it between commands, once per
    /// session, unless it is waiting already or was declined.
    pub fn ask_for_grant(&mut self, mut grant: Grant, who: impl Into<String>) {
        // The owner is never asked about `(unknown)`: one yes would let every request no
        // one can be shown to have made share it (spec/security/principals.md#R63).
        if grant.package == UNKNOWN_PACKAGE {
            return;
        }
        // A file grant names a directory as the guard compares it: absolute, links
        // followed, no `.` or `..` (R34). One that is not absolute is not asked about.
        if grant.kind == GrantKind::File {
            if !Path::new(&grant.target).is_absolute() {
                return;
            }
            let resolved = self.trust().resolve(Path::new(&grant.target));
            let Some(resolved) = resolved.to_str() else {
                return;
            };
            grant.target = resolved.to_owned();
        }
        if !grant.target_fits() {
            return;
        }
        if self.broker.grant_asks.flooded.contains(&grant.package) {
            return;
        }
        if !self.grants().declares(&grant.package, grant.kind) {
            // Not asked: the owner's declaration says it may not (decision 0065).
            self.set_message(format!(
                "{} may not {}: its use-package declaration has no {} in #:grants",
                crate::unicode::shown_name(&who.into(), 200),
                grant
                    .kind
                    .wants(&crate::unicode::shown_name(&grant.target, 200)),
                crate::package::use_package::grant_word(grant.kind)
            ));
            return;
        }
        // A package sharing a runtime that holds the grant already uses it once it loads
        // in a runtime of its own: nothing to ask, and it is said why it is refused now.
        if grant.kind.is_power()
            && self.grants().is_shared(&grant.package)
            && self.grants().held(&grant)
        {
            self.set_message(moves_message(&grant.package));
            return;
        }
        if self.grants().allows(&grant)
            || self.grants().declined(&grant)
            || self
                .broker
                .grant_asks
                .pending
                .iter()
                .any(|ask| ask.grant == grant)
        {
            return;
        }
        let asks = &self.broker.grant_asks.pending;
        let its = asks
            .iter()
            .filter(|ask| ask.grant.package == grant.package)
            .count();
        if its >= GRANT_ASKS_PER_PACKAGE || asks.len() >= GRANT_ASKS_MAX {
            let shown = crate::unicode::shown_name(&grant.package, 200);
            self.broker.grant_asks.flooded.insert(grant.package);
            self.set_message(format!(
                "{shown} asked for more than the owner can answer; its other requests are \
                 refused without asking until edom quits"
            ));
            return;
        }
        self.broker.grant_asks.pending.push(Ask {
            grant,
            who: who.into(),
        });
    }

    /// Whether a question about a grant waits to be asked.
    pub fn grant_question_pending(&self) -> bool {
        !self.broker.grant_asks.pending.is_empty()
    }

    /// Whether the owner has still to answer about `grant`: the question waits to be asked,
    /// or is open. Once they answered (or left the prompt), `false`.
    pub fn grant_undecided(&self, grant: &Grant) -> bool {
        let open = self
            .broker
            .grant_asks
            .asking
            .as_ref()
            .is_some_and(|(asked, serial)| {
                asked == grant && self.minibuffer().is_some_and(|m| m.serial() == *serial)
            });
        open || self
            .broker
            .grant_asks
            .pending
            .iter()
            .any(|ask| ask.grant == *grant)
    }

    /// Whether writing in `dir` can change code that runs as the owner (R60): it is
    /// trusted, or below or above a trusted directory, or it holds version control's
    /// metadata or build files.
    fn runs_code_from(&self, dir: &Path) -> bool {
        let trust = self.trust();
        if trust.allows(dir) || trust.roots().iter().any(|(root, _)| root.starts_with(dir)) {
            return true;
        }
        let files = self.broker.files();
        RUNS_CODE_FROM
            .iter()
            .any(|name| files.metadata(&dir.join(name)).is_ok())
    }

    /// Ask the first waiting question about a grant, if no prompt is open and no key
    /// sequence is half typed. The question is the owner's: only a typed key answers it.
    pub(crate) fn grants_ask_next(&mut self) {
        if self.broker.grant_asks.pending.is_empty()
            || self.minibuffer().is_some()
            || !self.pending_keys().is_empty()
        {
            return;
        }
        let ask = self.broker.grant_asks.pending.remove(0);
        if self.grants().allows(&ask.grant) {
            return;
        }
        // Asked once: leaving the prompt is a no, until edom quits.
        self.grants().lock().declined.insert(ask.grant.clone());
        // Every name the package chose, shown cleaned and cut (R33); the grant kept is the
        // exact one.
        let shown = |name: &str| crate::unicode::shown_name(name, 200);
        let who = shown(&ask.who);
        let target = shown(&ask.grant.target);
        let hidden = if who != ask.who || target != ask.grant.target {
            " (the name holds characters that are not shown)"
        } else {
            ""
        };
        // A program's question says what the program can do (R56).
        let note = match ask.grant.kind {
            GrantKind::Process => format!(" {}", program_note(&ask.grant.target)),
            // A directory edom runs code from, as the owner, says so (R60).
            GrantKind::File if self.runs_code_from(Path::new(&ask.grant.target)) => format!(
                " {} could change code edom runs as you in {target}: its build files and \
                 version control's configuration.",
                shown(&ask.grant.package)
            ),
            _ => String::new(),
        };
        let question = format!(
            "{who} wants to {}{hidden}.{note} Allow it? ",
            ask.grant.kind.wants(&target)
        );
        let grant = ask.grant.clone();
        let prompt = Prompt::call(question, move |ed, answer| {
            // What is said after is cleaned as the question was (R33).
            let what = grant.kind.wants(&shown(&grant.target));
            let package = shown(&grant.package);
            match answer {
                "once" => {
                    ed.grant(grant.clone(), false);
                    ed.set_message(format!("{package} may {what} once"));
                }
                "always" => {
                    ed.grant(grant.clone(), true);
                    ed.set_message(format!("{package} may {what} from now on (revoke-grant)"));
                }
                _ => ed.set_message(format!(
                    "{package} may not {what}; not asked again until edom quits"
                )),
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(vec![
            Candidate::annotated("no", "refuse; not asked again until edom quits"),
            Candidate::annotated("once", "allow it the next time it asks"),
            Candidate::annotated("always", "allow it from now on, kept in the grants file"),
        ])
        .require_match(true)
        .owner_only();
        if self.prompt(prompt).is_err() {
            self.grants().lock().declined.remove(&ask.grant);
            self.broker.grant_asks.pending.insert(0, ask);
        } else if let Some(serial) = self.minibuffer().map(|m| m.serial()) {
            self.broker.grant_asks.asking = Some((ask.grant, serial));
        }
    }

    /// `revoke-grant`: choose one of the grants kept for good and take it back.
    fn prompt_revoke_grant(&mut self) -> Result<(), WireError> {
        let mut saved = self.grants().saved();
        saved.extend(self.grants().picked().into_iter().map(|(grant, _)| grant));
        if saved.is_empty() {
            return Err(grant_error("No Lisp package has been granted anything"));
        }
        let candidates = saved
            .iter()
            .filter_map(Grant::line)
            .map(Candidate::new)
            .collect();
        let prompt = Prompt::call("Revoke grant: ", |ed, answer| {
            let mut fields = answer.splitn(3, '\t');
            let grant = match (
                fields.next().and_then(GrantKind::parse),
                fields.next(),
                fields.next(),
            ) {
                (Some(kind), Some(package), Some(target)) => Grant::new(package, kind, target),
                _ => return Err(grant_error(format!("{answer:?} is not a grant"))),
            };
            if ed.revoke_grant(&grant) {
                ed.set_message(format!(
                    "{} may no longer {}",
                    grant.package,
                    grant.kind.wants(&grant.target)
                ));
            }
            Ok(AfterPrompt::Done)
        })
        .candidates(candidates)
        .require_match(true)
        // Only a key the owner typed answers it (spec/security/grants-trust.md#R37).
        .owner_only();
        self.prompt(prompt)
    }

    /// `list-grants`: what each core feature may run and what Lisp packages were granted,
    /// in the buffer `*grants*`.
    fn list_grants(&mut self) -> Result<(), WireError> {
        let mut text = String::new();
        match self.grants_file() {
            Some(file) => text.push_str(&format!(
                "Lisp grants are kept in {}\n\n",
                self.abbreviate_path(file)
            )),
            None => text.push_str("Lisp grants are kept in memory only\n\n"),
        }
        text.push_str("Granted to Lisp packages (revoke-grant):\n");
        let saved = self.grants().saved();
        if saved.is_empty() {
            text.push_str("  nothing\n");
        }
        for grant in saved {
            text.push_str(&format!(
                "  {}: {}\n",
                grant.package,
                grant.kind.wants(&grant.target)
            ));
        }
        let picked = self.grants().picked();
        if !picked.is_empty() {
            text.push_str(
                "\nFiles you picked in a package's prompt, this session (revoke-grant):\n",
            );
        }
        for (grant, write) in picked {
            text.push_str(&format!(
                "  {}: {} {}\n",
                grant.package,
                if write { "read and write" } else { "read" },
                grant.target
            ));
        }
        text.push_str("\nWhat each feature of the core may run:\n");
        for (feature, programs) in self.grants().core_lists() {
            text.push_str(&format!("  {feature}: {}\n", programs.join(", ")));
        }
        const NAME: &str = "*grants*";
        let id = match self.find_buffer(NAME) {
            Some(id) => id,
            None => {
                let id = self.create_text_node(self.workspace, NAME, "")?;
                self.set_buffer_read_only(id, true)?;
                id
            }
        };
        if let Some(leaf) = self.tree.buffer_mut(id) {
            leaf.replace_all(&text);
            leaf.set_point(0);
        }
        self.tree.note_text(id);
        self.switch_to_buffer(id)
    }
}

/// What is said of a package that holds a power while it shares a sandboxed runtime
/// (spec/security/principals.md#R73).
fn moves_message(package: &str) -> String {
    format!(
        "{} holds a power now: it moves to a sandboxed runtime of its own when it next loads \
         (restart-lisp); until then it shares one and may not use it",
        crate::unicode::shown_name(package, 200)
    )
}

/// The setting that caps how many sandboxed runtimes of packages with powers run at once
/// (spec/security/principals.md#R74).
pub const SANDBOX_MAX_RUNTIMES: &str = "sandbox-max-runtimes";

/// Its default: four runtimes, each about the memory measured in
/// docs/design/measurements.md.
pub const DEFAULT_SANDBOX_MAX_RUNTIMES: i64 = 4;

impl Editor {
    /// How many sandboxed runtimes of packages with powers may run at once
    /// (`sandbox-max-runtimes`, at least one).
    pub fn sandbox_max_runtimes(&self) -> usize {
        let n = self
            .setting_int_in(SANDBOX_MAX_RUNTIMES, None)
            .unwrap_or(DEFAULT_SANDBOX_MAX_RUNTIMES);
        usize::try_from(n.max(1)).unwrap_or(1)
    }
}

pub(crate) fn install(ed: &mut Editor) {
    ed.define_core_setting(
        crate::settings::spec(
            SANDBOX_MAX_RUNTIMES,
            crate::package::SettingKind::Int,
            edom_protocol::Value::Int(DEFAULT_SANDBOX_MAX_RUNTIMES),
            "How many sandboxed runtimes of packages with powers (a program, file, network or \
             page grant) run at once; each such package runs alone, in a runtime of its own. A \
             package that would start one more waits to load, and says so, until one ends or \
             this is raised: packages are never put together to fit.",
        ),
        None,
    );
    ed.define_command(
        Command::new(
            "list-grants",
            Effect::Local,
            "Show what each feature of the core may run and what the owner granted Lisp \
             packages (programs, hosts, directories), in *grants*.",
            here!(),
        )
        .run(|ed, _| ed.list_grants()),
    );
    ed.define_command(
        Command::new(
            "revoke-grant",
            Effect::External,
            "Take back something a Lisp package was allowed for good, chosen from the grants \
             file. It is asked about again the next time the package wants it.",
            here!(),
        )
        .run(|ed, _| ed.prompt_revoke_grant()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/grants-trust#R1
    #[test]
    fn core_features_run_their_own_programs_only() {
        let grants = Grants::default();
        let rg = ProcessCommand::new("rg");
        assert!(grants.check_process(&Principal::Core(PICKERS), &rg).is_ok());
        assert!(grants
            .check_process(
                &Principal::Core(INPUT_METHOD),
                &ProcessCommand::new("/usr/bin/agda")
            )
            .is_err());
        let refused = grants
            .check_process(&Principal::Core(INPUT_METHOD), &ProcessCommand::new("curl"))
            .unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::Denied);
        assert!(refused
            .message
            .contains("the core (input-method) may not run curl"));
        assert!(grants
            .check_process(&Principal::Core("nobody"), &rg)
            .is_err());
        grants.allow_core(TERMINAL, "/opt/bin/fish");
        assert!(grants
            .check_process(&Principal::Core(TERMINAL), &ProcessCommand::new("fish"))
            .is_ok());
    }

    // spec: security/grants-trust#R1, security/grants-trust#R2
    #[test]
    fn caffeinate_runs_usr_bin_caffeinate_and_nothing_else() {
        let grants = Grants::default();
        let me = Principal::Core(CAFFEINATE);
        let real = ProcessCommand::new("/usr/bin/caffeinate").arg("-i");
        assert!(grants.check_process(&me, &real).is_ok());
        for other in [
            "caffeinate",
            "/tmp/caffeinate",
            "./caffeinate",
            "sh",
            "/bin/sh",
        ] {
            let refused = grants
                .check_process(&me, &ProcessCommand::new(other))
                .unwrap_err();
            assert_eq!(refused.kind, ProcessErrorKind::Denied, "{other}");
        }
        // No other feature may run it.
        assert!(grants
            .check_process(&Principal::Core(EVIL_EX), &real)
            .is_err());
        // A relative path is not taken as one.
        grants.allow_core_path(CAFFEINATE, "bin/pmset");
        assert!(grants
            .check_process(&me, &ProcessCommand::new("bin/pmset"))
            .is_err());
    }

    // spec: security/grants-trust#R4, security/grants-trust#R7
    #[test]
    fn a_lisp_package_runs_what_it_was_granted() {
        let grants = Grants::default();
        let curl = ProcessCommand::new("curl");
        let p = Principal::lisp("pkg.rkt", Some("fetch".to_owned()));
        let refused = grants.check_process(&p, &curl).unwrap_err();
        assert_eq!(refused.kind, ProcessErrorKind::NotGranted);
        assert!(
            refused
                .message
                .contains("Lisp command fetch of package pkg.rkt may not run curl"),
            "{}",
            refused.message
        );
        grants
            .lock()
            .once
            .push(Grant::new("pkg.rkt", GrantKind::Process, "curl"));
        assert!(grants.check_process(&p, &curl).is_ok());
        assert!(grants.check_process(&p, &curl).is_err(), "once is once");
        // Another package's grant is not this one's.
        grants
            .lock()
            .saved
            .insert(Grant::new("other.rkt", GrantKind::Process, "curl"));
        assert!(grants.check_process(&p, &curl).is_err());
    }

    // spec: security/grants-trust#R16, security/grants-trust#R17
    #[test]
    // spec: security/grants-trust#R8
    fn a_blanket_replaces_the_last_and_is_never_written() {
        let grants = Grants::default();
        let net: BTreeSet<GrantKind> = [GrantKind::Net].into();
        grants.set_blanket("p", [GrantKind::Process, GrantKind::Net].into());
        assert!(grants.allows(&Grant::new("p", GrantKind::Process, "curl")));
        grants.set_blanket("p", net);
        assert!(!grants.allows(&Grant::new("p", GrantKind::Process, "curl")));
        assert!(grants.take(&Grant::new("p", GrantKind::Net, "example.com")));
        assert!(!grants.saved_text().contains("\tp\t"), "not in the file");
        grants.set_blanket("p", BTreeSet::new());
        assert!(!grants.allows(&Grant::new("p", GrantKind::Net, "example.com")));
    }

    /// A grant of a kind this build does not know (a newer build's) is kept and written
    /// back, and allows nothing here (spec/security/grants-trust.md#R52).
    // spec: security/grants-trust#R52
    #[test]
    fn a_grant_of_another_builds_kind_survives_a_write() {
        let grants = Grants::default();
        grants.load_text("# header\nfile\tp\t/data/p\nhologram\tp\texample.com/x\n");
        let written = grants.saved_text();
        assert!(
            written.lines().any(|l| l == "hologram\tp\texample.com/x"),
            "{written}"
        );
        assert!(written.contains("file\tp\t/data/p"));
        assert!(!grants.allows(&Grant::new("p", GrantKind::Net, "example.com")));
        // Read again and written again: kept once.
        let again = Grants::default();
        again.load_text(&written);
        again.load_text(&written);
        assert_eq!(
            again.saved_text().matches("hologram").count(),
            1,
            "{}",
            again.saved_text()
        );
    }

    // spec: core/session#R28
    #[test]
    // spec: security/grants-trust#R5, security/grants-trust#R16, security/grants-trust#R17
    fn file_grants_cover_what_is_below_and_the_file_round_trips() {
        let grants = Grants::default();
        grants.load_text(
            "# header\nprocess\tp\tcurl\nfile\tp\t/data/p\nnet\tp\texample.com\nbogus\tx\n",
        );
        assert!(grants.allows(&Grant::new("p", GrantKind::File, "/data/p/sub/x")));
        assert!(!grants.allows(&Grant::new("p", GrantKind::File, "/data/pq")));
        assert!(grants.allows(&Grant::new("p", GrantKind::Net, "EXAMPLE.com")));
        // The header claims no seal: the file is plain when the seal is off.
        assert_eq!(
            grants.saved_text().lines().next(),
            Some(
                "# edom: what the owner granted Lisp packages (list-grants, revoke-grant). \
                 Written by edom."
            )
        );
        let again = Grants::default();
        again.load_text(&grants.saved_text());
        assert_eq!(again.saved(), grants.saved());
        assert_eq!(grants.saved().len(), 3);
        assert!(Grant::new("p", GrantKind::Process, "a\tb").line().is_none());
    }

    /// A package that shares a sandboxed runtime holds no power, whatever was granted; it
    /// holds them again once it runs alone; what makes a package one with powers.
    // spec: security/principals#R73
    #[test]
    fn a_package_sharing_a_runtime_holds_no_power() {
        let grants = Grants::default();
        assert!(!grants.holds_power("p"));
        grants.load_text("process\tp\tgit\nnet\tp\texample.com\ncommand\tq\tfoo\n");
        assert!(grants.holds_power("p"));
        // A command grant is no power.
        assert!(!grants.holds_power("q"));
        let git = Grant::new("p", GrantKind::Process, "git");
        assert!(grants.allows(&git));
        grants.set_shared("p", true);
        assert!(!grants.allows(&git));
        assert!(!grants.take(&git));
        assert!(!grants.allows(&Grant::new("p", GrantKind::Net, "example.com")));
        // Edits and commands are not powers: a command grant still holds.
        grants.set_shared("q", true);
        assert!(grants.allows(&Grant::new("q", GrantKind::Command, "foo")));
        grants.set_shared("p", false);
        assert!(grants.take(&git));
        // A declaration that names a power makes one, granted or not.
        grants.set_declared("r", Some([GrantKind::Net].into_iter().collect()));
        assert!(grants.holds_power("r"));
        grants.set_declared("r", Some([GrantKind::Code].into_iter().collect()));
        assert!(!grants.holds_power("r"));
        assert!(!grants.holds_power(UNKNOWN_PACKAGE));
    }

    /// A `file` grant is reached through a handle on its directory, opened once and kept
    /// by the grant: another package never reaches it, a package that shares a runtime
    /// and `(unknown)` hold none, and a grant taken back takes its handle with it
    /// (spec/security/broker.md#R80, R81).
    // spec: security/broker#R81
    #[test]
    fn a_file_grants_handle_is_its_packages_and_goes_with_the_grant() {
        let dir = std::env::temp_dir().join(format!("edom-grant-handle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::write(dir.join("sub/f"), "x").unwrap();
        let files = FileAccess::system();
        let grants = Grants::default();
        let target = dir.to_string_lossy().into_owned();
        let grant = Grant::new("p", GrantKind::File, target.clone());
        grants.lock().saved.insert(grant.clone());
        let (handle, rel) = grants
            .file_handle(&files, "p", &dir.join("sub/f"), false)
            .unwrap()
            .unwrap();
        assert_eq!(handle.root(), dir.as_path());
        assert_eq!(rel.to_path(), PathBuf::from("sub/f"));
        assert_eq!(handle.read(&rel, 10).unwrap(), b"x");
        // Opened once: the same handle the next time.
        let (again, _) = grants
            .file_handle(&files, "p", &dir, false)
            .unwrap()
            .unwrap();
        assert!(again.same(&handle));
        // Another package, nobody, and the package while it shares a runtime: none.
        assert!(grants
            .file_handle(&files, "q", &dir, false)
            .unwrap()
            .is_none());
        assert!(grants
            .file_handle(&files, UNKNOWN_PACKAGE, &dir, false)
            .unwrap()
            .is_none());
        grants.set_shared("p", true);
        assert!(grants
            .file_handle(&files, "p", &dir, false)
            .unwrap()
            .is_none());
        grants.set_shared("p", false);
        // Outside the grant: none.
        assert!(grants
            .file_handle(&files, "p", dir.parent().unwrap(), false)
            .unwrap()
            .is_none());
        // Taken back: the handle is closed and not reached again.
        {
            let mut state = grants.lock();
            state.saved.remove(&grant);
            Grants::forget_handles(&mut state);
            assert!(state.handles.is_empty());
        }
        assert!(grants
            .file_handle(&files, "p", &dir.join("sub/f"), false)
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
