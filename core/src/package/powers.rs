//! Powers: what a package asks for, in one shape for every language (docs/design/
//! package-model.md §3, decision 0187, spec/packages/model.md R20, R21).
//!
//! A power is what the author writes in the manifest: a native package's
//! [`super::Manifest::power`], a control Lisp package's `define-package #:powers`, an Elisp
//! library's `;; Edom-Powers:` header, a recipe's `#:powers`. The kinds are the grants'
//! ([`GrantKind`]): `(process "git")`, `(file "~/notes" read)`, `(net "example.com")`,
//! `(function "NAME")`, `(advise "NAME")`, `(hook "NAME")`, `(service "NAME")`,
//! `(command "NAME")`, `(page "example.com")`, and the kinds that ask each time
//! (`processes`, `network`, `files`). A native package may also name what the owner
//! configures: `(net #:setting "edom-bookmark-sync-url")`, the server that setting's URL
//! names, and `(file #:setting "edom-jinx-words-file" write)`, the file it names.
//!
//! For a Lisp or Elisp package the owner's trust grants the powers, narrowed by
//! `use-package`'s `#:grants` ([`super::use_package`]). For a native package the build
//! grants them: the core holds it to them where it acts ([`Held`] at the file and network
//! choke points, the programs' list, and [`crate::Editor::decide`] for the registry), as
//! `Principal::Package(NAME)`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use edom_protocol::Value;

use crate::grants::{GrantKind, ProgramGrant};
use crate::package::use_package::DeclaredGrant;

/// What a file power allows: reading (listing, metadata), or also writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Access {
    Read,
    Write,
}

impl Access {
    pub fn as_str(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Write => "write",
        }
    }
}

/// One power a package's manifest asks for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Power {
    /// It may ask for grants of this kind each time (`processes`, `network`, `files`): the
    /// owner is asked when it wants one. Lisp and Elisp packages only.
    Ask(GrantKind),
    /// One grant of `kind` for `target`, as the grants file writes it: a program (a name,
    /// an absolute path, or a [`ProgramGrant`] target with its arguments), a host, a site,
    /// a command, function, hook or service by name.
    Grant(GrantKind, String),
    /// Files and directories at or below a path (`~/` is the home directory), read or
    /// also written.
    File(String, Access),
    /// The file or directory the owner's value of a setting of the package names (native
    /// packages only).
    FileSetting(String, Access),
    /// The files in the session's own directory (`Ed::user_data_dir`, the app's
    /// `~/Library/Application Support/edom`), where a package keeps what it writes by
    /// default (native packages only).
    DataDir(Access),
    /// The server (scheme, host and port) the owner's value of a setting of the package, a
    /// URL, names (native packages only): what the owner configures, not the author.
    NetSetting(String),
}

impl Power {
    /// Run `program` (by file name), with any arguments; an absolute path runs that
    /// program only.
    pub fn process(program: &str) -> Power {
        Power::Grant(GrantKind::Process, program.to_owned())
    }

    /// Read files at or below `path` (`~/` for the home directory; `/` for any file).
    pub fn file(path: &str, access: Access) -> Power {
        Power::File(path.to_owned(), access)
    }

    /// The file or directory the owner's value of the package's setting `setting` (its
    /// full name) names.
    pub fn file_setting(setting: &str, access: Access) -> Power {
        Power::FileSetting(setting.to_owned(), access)
    }

    /// The files in the session's own directory, where a package keeps its state.
    pub fn data_dir(access: Access) -> Power {
        Power::DataDir(access)
    }

    /// Reach `host`, and the names under it, on the network.
    pub fn net(host: &str) -> Power {
        Power::Grant(GrantKind::Net, host.to_ascii_lowercase())
    }

    /// Reach the server the owner's value of the package's setting `setting` (a URL) names.
    pub fn net_setting(setting: &str) -> Power {
        Power::NetSetting(setting.to_owned())
    }

    /// Call another principal's function `name` (decision 0184).
    pub fn function(name: &str) -> Power {
        Power::Grant(GrantKind::Function, name.to_owned())
    }

    /// Advise another principal's command or function `name` (decision 0185).
    pub fn advise(name: &str) -> Power {
        Power::Grant(GrantKind::Advise, name.to_owned())
    }

    /// Hear hook `name`, another principal's or one only the owner's code hears (decision
    /// 0186).
    pub fn hook(name: &str) -> Power {
        Power::Grant(GrantKind::Hook, name.to_owned())
    }

    /// Answer the core's service `name` (decision 0186).
    pub fn service(name: &str) -> Power {
        Power::Grant(GrantKind::Service, name.to_owned())
    }

    /// Run the owner's command `name` without asking.
    pub fn command(name: &str) -> Power {
        Power::Grant(GrantKind::Command, name.to_owned())
    }

    /// Read the web pages of `site`.
    pub fn page(site: &str) -> Power {
        Power::Grant(GrantKind::Page, site.to_ascii_lowercase())
    }

    /// Its kind of grant.
    pub fn kind(&self) -> GrantKind {
        match self {
            Power::Ask(kind) | Power::Grant(kind, _) => *kind,
            Power::File(..) | Power::FileSetting(..) | Power::DataDir(_) => GrantKind::File,
            Power::NetSetting(_) => GrantKind::Net,
        }
    }

    /// As a manifest writes it: `(process "git")`, `(file "~/notes" read)`, `network`.
    pub fn written(&self) -> String {
        let q = |s: &str| edom_protocol::Sexp::Str(s.to_owned()).to_string();
        match self {
            Power::Ask(kind) => super::use_package::grant_word(*kind).to_owned(),
            Power::Grant(GrantKind::Process, target) => match ProgramGrant::parse(target) {
                Some(ProgramGrant {
                    program,
                    args: Some(args),
                }) => {
                    let args: Vec<String> = args
                        .iter()
                        .map(|a| match a {
                            crate::grants::ArgPattern::Exact(text) => q(text),
                            crate::grants::ArgPattern::One => "(any)".to_owned(),
                            crate::grants::ArgPattern::Rest => "(rest)".to_owned(),
                        })
                        .collect();
                    format!("(process {} #:args ({}))", q(&program), args.join(" "))
                }
                _ => format!("(process {})", q(target)),
            },
            Power::Grant(kind, target) => format!("({} {})", kind.as_str(), q(target)),
            Power::File(path, access) => format!("(file {} {})", q(path), access.as_str()),
            Power::FileSetting(setting, access) => {
                format!("(file #:setting {} {})", q(setting), access.as_str())
            }
            Power::NetSetting(setting) => format!("(net #:setting {})", q(setting)),
            Power::DataDir(access) => format!("(file #:data {})", access.as_str()),
        }
    }

    /// For the trust question and `list-packages`: "run git", "read files in ~/notes".
    pub fn describe(&self) -> String {
        match self {
            Power::File(path, Access::Read) => format!("read files in {path}"),
            Power::File(path, Access::Write) => format!("read and write files in {path}"),
            Power::FileSetting(setting, Access::Read) => {
                format!("read the file {setting} names")
            }
            Power::FileSetting(setting, Access::Write) => {
                format!("read and write the file {setting} names")
            }
            Power::NetSetting(setting) => format!("reach the server {setting} names"),
            Power::DataDir(Access::Read) => "read files in edom's own directory".to_owned(),
            Power::DataDir(Access::Write) => {
                "read and write files in edom's own directory".to_owned()
            }
            other => match other.declared() {
                Ok(grant) => grant.describe(),
                Err(_) => other.written(),
            },
        }
    }

    /// What a Lisp or Elisp package holds for it: a grant asked for, or given with the
    /// owner's trust. A file power is a file grant, which reads and writes (a Lisp
    /// package's file grants do not tell the two apart, model D7); a setting's server or
    /// file is for native packages only.
    pub fn declared(&self) -> Result<DeclaredGrant, String> {
        match self {
            Power::Ask(kind) => Ok(DeclaredGrant::Ask(*kind)),
            Power::Grant(kind, target) => Ok(DeclaredGrant::Exact(*kind, target.clone())),
            Power::File(path, _) => Ok(DeclaredGrant::Exact(GrantKind::File, path.clone())),
            Power::FileSetting(..) | Power::NetSetting(_) | Power::DataDir(_) => Err(format!(
                "{}: #:setting and #:data are for native packages; a Lisp package names its \
                 file or host",
                self.written()
            )),
        }
    }

    /// Read one power as `#:grants`, `#:powers` and `Edom-Powers:` write it: a word
    /// (`network`), or `(KIND "TARGET")`, `(process "P" #:args (...))`, `(file "D" read)`,
    /// `(net #:setting "S")`, `(file #:setting "S" write)`. Atoms and strings are both
    /// [`Value::Str`]. `~/` in a file's path becomes `home`, when given; a file's path must
    /// then be absolute.
    pub fn parse(value: &Value, home: Option<&Path>) -> Result<Power, String> {
        let kind_of = |word: &str| match word {
            "network" | "net" => Some(GrantKind::Net),
            "processes" | "process" => Some(GrantKind::Process),
            "files" | "file" => Some(GrantKind::File),
            "pages" | "page" => Some(GrantKind::Page),
            // One of the owner's Lisp commands it may run (spec/security/principals.md#R61).
            "commands" | "command" => Some(GrantKind::Command),
            // A function of another principal's it may call (decision 0184).
            "functions" | "function" => Some(GrantKind::Function),
            // A command or function of another principal's it may advise (decision 0185).
            "advice" | "advise" => Some(GrantKind::Advise),
            // Another principal's hook it may hear, a service it may answer (decision 0186).
            "hooks" | "hook" => Some(GrantKind::Hook),
            "services" | "service" => Some(GrantKind::Service),
            _ => None,
        };
        let usage = "a power is network, processes or files, or (process \"git\"), \
                     (process \"git\" #:args (\"status\" ...)), (net \"example.com\"), \
                     (file \"/some/dir\" read), (file \"/some/dir\" write), \
                     (command \"my-command\"), (function \"other-package-function\"), \
                     (advise \"other-command\"), (hook \"other-hook\") or \
                     (service \"annotate\")";
        let access_of = |word: &str| match word {
            "read" => Some(Access::Read),
            "write" => Some(Access::Write),
            _ => None,
        };
        let path_of = |target: &str| -> Result<String, String> {
            let path = match (target.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => PathBuf::from(target),
            };
            // Read as text before the home is known, `~/` is kept as written.
            let kept = home.is_none() && target.starts_with("~/");
            if !path.is_absolute() && !kept {
                return Err(format!("(file {target:?}) names no absolute directory"));
            }
            Ok(path.to_string_lossy().into_owned())
        };
        let checked = |power: Power| -> Result<Power, String> {
            match &power {
                Power::Grant(_, t)
                | Power::File(t, _)
                | Power::FileSetting(t, _)
                | Power::NetSetting(t)
                    if t.contains(['\t', '\n', '\r']) =>
                {
                    Err(format!("{t:?} is not a target"))
                }
                _ => Ok(power),
            }
        };
        match value {
            Value::Str(word) => kind_of(word)
                .map(Power::Ask)
                .ok_or_else(|| format!("{usage}, not {word}")),
            Value::List(items) => match items.as_slice() {
                // A program with the arguments it may be run with (grants-trust R57): each a
                // string, `("any")` for `_` or `("rest")` for `...`.
                [Value::Str(word), Value::Str(program), Value::Str(mark), Value::List(args)]
                    if kind_of(word) == Some(GrantKind::Process)
                        && mark == "#:args"
                        && !program.is_empty() =>
                {
                    use crate::grants::ArgPattern;
                    let patterns = args
                        .iter()
                        .map(|arg| match arg {
                            Value::Str(text) => Ok(ArgPattern::Exact(text.clone())),
                            Value::List(mark) => match mark.as_slice() {
                                [Value::Str(m)] if m == "any" => Ok(ArgPattern::One),
                                [Value::Str(m)] if m == "rest" => Ok(ArgPattern::Rest),
                                _ => Err(usage.to_owned()),
                            },
                            _ => Err(usage.to_owned()),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let target = ProgramGrant::target(program, Some(&patterns));
                    if ProgramGrant::parse(&target)
                        .is_none_or(|g| g.args.as_ref() != Some(&patterns))
                    {
                        return Err(format!(
                            "(process {program:?} #:args ...): ... comes last, and only once"
                        ));
                    }
                    checked(Power::Grant(GrantKind::Process, target))
                }
                [Value::Str(word), Value::Str(mark), Value::Str(setting)]
                    if mark == "#:setting" && kind_of(word) == Some(GrantKind::Net) =>
                {
                    checked(Power::NetSetting(setting.clone()))
                }
                [Value::Str(word), Value::Str(mark), rest @ ..]
                    if mark == "#:data" && kind_of(word) == Some(GrantKind::File) =>
                {
                    match rest {
                        [] => Ok(Power::DataDir(Access::Write)),
                        [Value::Str(a)] => Ok(Power::DataDir(
                            access_of(a).ok_or_else(|| usage.to_owned())?,
                        )),
                        _ => Err(usage.to_owned()),
                    }
                }
                [Value::Str(word), Value::Str(mark), Value::Str(setting), rest @ ..]
                    if mark == "#:setting" && kind_of(word) == Some(GrantKind::File) =>
                {
                    let access = match rest {
                        [] => Access::Write,
                        [Value::Str(a)] => access_of(a).ok_or_else(|| usage.to_owned())?,
                        _ => return Err(usage.to_owned()),
                    };
                    checked(Power::FileSetting(setting.clone(), access))
                }
                [Value::Str(word), Value::Str(target), rest @ ..] if !target.is_empty() => {
                    let kind = kind_of(word).ok_or_else(|| format!("{usage}, not {word}"))?;
                    match (kind, rest) {
                        (GrantKind::File, []) => {
                            checked(Power::File(path_of(target)?, Access::Write))
                        }
                        (GrantKind::File, [Value::Str(a)]) => {
                            let access = access_of(a).ok_or_else(|| usage.to_owned())?;
                            checked(Power::File(path_of(target)?, access))
                        }
                        (GrantKind::Net | GrantKind::Page, []) => {
                            checked(Power::Grant(kind, target.to_ascii_lowercase()))
                        }
                        (GrantKind::Code, _) => Err(format!("{usage}, not {word}")),
                        (_, []) => checked(Power::Grant(kind, target.clone())),
                        _ => Err(usage.to_owned()),
                    }
                }
                _ => Err(usage.to_owned()),
            },
            _ => Err(usage.to_owned()),
        }
    }

    /// This power with a file's `~/` made `home` (a power read as text keeps it).
    pub fn at_home(&self, home: Option<&Path>) -> Power {
        let expand = |path: &str| match (path.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
            _ => path.to_owned(),
        };
        match self {
            Power::File(path, access) => Power::File(expand(path), *access),
            other => other.clone(),
        }
    }

    /// Read a list of powers (`#:powers (...)`, `Edom-Powers: (...)`), each once, in order.
    pub fn parse_list(value: &Value, home: Option<&Path>) -> Result<Vec<Power>, String> {
        let Value::List(items) = value else {
            return Err("the powers are a list: ((process \"git\") ...)".to_owned());
        };
        let mut powers: Vec<Power> = Vec::new();
        for item in items {
            let power = Power::parse(item, home)?;
            if !powers.contains(&power) {
                powers.push(power);
            }
        }
        Ok(powers)
    }

    /// Whether a grant the owner names in `#:grants` is within this power: the same, a
    /// file grant at or below a declared directory, or a program's arguments narrower than
    /// a declared program's (spec/packages-system/packages.md R117).
    pub fn covers_declared(&self, wanted: &DeclaredGrant) -> bool {
        match (self, wanted) {
            (Power::Ask(kind), DeclaredGrant::Ask(w)) => kind == w,
            // A power asked for each time covers any one grant of its kind.
            (Power::Ask(kind), DeclaredGrant::Exact(w, _)) => kind == w,
            (Power::File(path, _), DeclaredGrant::Exact(GrantKind::File, target)) => {
                Path::new(target).starts_with(path)
            }
            (
                Power::Grant(GrantKind::Process, have),
                DeclaredGrant::Exact(GrantKind::Process, w),
            ) => match (ProgramGrant::parse(have), ProgramGrant::parse(w)) {
                (Some(have), Some(w)) => have.covers(&w),
                _ => have == w,
            },
            (Power::Grant(kind, have), DeclaredGrant::Exact(w, target)) => {
                kind == w && have.eq_ignore_ascii_case(target)
            }
            _ => false,
        }
    }
}

/// What a native package may reach through the file and network choke points while its
/// code runs (decision 0187): its manifest's file and network powers, with the setting
/// ones read from the owner's values when the package was last enabled or its settings
/// changed. A [`crate::fs::FileAccess`] or [`crate::net::NetAccess`] holding one refuses
/// what is not within it, on any thread its copies go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub package: String,
    files: Vec<(PathBuf, Access)>,
    hosts: Vec<String>,
    servers: Vec<url::Url>,
}

impl Held {
    /// `package`'s held powers: `files` at or below each path, the `hosts` and the names
    /// under them, the `servers` (scheme, host and port) exactly.
    pub fn new(
        package: &str,
        files: Vec<(PathBuf, Access)>,
        hosts: Vec<String>,
        servers: Vec<url::Url>,
    ) -> Held {
        Held {
            package: package.to_owned(),
            files: files
                .into_iter()
                .map(|(p, a)| (crate::fs::normalize(&p), a))
                .collect(),
            hosts,
            servers,
        }
    }

    /// Whether `path` may be read (or, with `write`, written) by it: `Err` says why not.
    pub fn file(&self, path: &Path, write: bool) -> Result<(), String> {
        let path = crate::fs::normalize(path);
        let within = self.files.iter().find(|(root, access)| {
            (path.starts_with(root) || root == Path::new("/"))
                && (!write || *access == Access::Write)
        });
        match within {
            Some((root, access)) => {
                note(
                    &self.package,
                    "file",
                    &format!("{} {}", root.display(), access.as_str()),
                    true,
                );
                Ok(())
            }
            None => {
                let what = if write { "write" } else { "read" };
                let shown = crate::unicode::shown_name(&path.to_string_lossy(), 200);
                note(&self.package, "file", &format!("{shown} {what}"), false);
                Err(format!(
                    "{} may not {what} {shown}: its manifest declares no file power for it",
                    self.package
                ))
            }
        }
    }

    /// Whether `url` may be reached by it: a declared host or a name under it, or a
    /// server a setting names.
    pub fn url(&self, url: &url::Url) -> Result<(), String> {
        let host = url.host_str().unwrap_or_default();
        if let Some(h) = self
            .hosts
            .iter()
            .find(|allowed| crate::net::host_within(host, allowed))
        {
            note(&self.package, "net", h, true);
            return Ok(());
        }
        if let Some(server) = self.servers.iter().find(|s| s.origin() == url.origin()) {
            note(
                &self.package,
                "net",
                &server.origin().ascii_serialization(),
                true,
            );
            return Ok(());
        }
        note(&self.package, "net", host, false);
        Err(format!(
            "{} may not reach {}: its manifest declares no network power for it",
            self.package,
            crate::unicode::shown_name(host, 200)
        ))
    }
}

/// The file `EDOM_POWER_LOG` names, and the lines written to it.
type PowerLog = Mutex<(std::fs::File, std::collections::HashSet<String>)>;

/// Where [`note`] writes, from `EDOM_POWER_LOG` (a diagnostic for checking a package's
/// manifest: every power a native package used, and every refusal, once each).
fn log() -> Option<&'static PowerLog> {
    static LOG: OnceLock<Option<PowerLog>> = OnceLock::new();
    LOG.get_or_init(|| {
        let path = std::env::var_os("EDOM_POWER_LOG")?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()?;
        Some(Mutex::new((file, std::collections::HashSet::new())))
    })
    .as_ref()
}

/// Note that native package `package` used (`ok`) or was refused a power of `kind` for
/// `target`, in the file `EDOM_POWER_LOG` names, once each; nothing without it.
pub fn note(package: &str, kind: &str, target: &str, ok: bool) {
    let Some(log) = log() else {
        return;
    };
    let line = format!(
        "{package}\t{kind}\t{target}\t{}\n",
        if ok { "ok" } else { "refused" }
    );
    let mut guard = log.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.1.insert(line.clone()) {
        let _ = guard.0.write_all(line.as_bytes());
    }
}
