//! The package store of `use-package` (decision 0065): where fetched packages are kept, how
//! a source is named, how git fetches it, what a package's content hash is, and the lock
//! file. Nothing here knows the editor; [`super::use_package`] runs it on worker threads.
//!
//! - **Layout.** The store is a directory (`~/Library/Application Support/edom/packages` in
//!   the app) holding, for each package, `NAME/git` (a bare clone of its source) and one
//!   checkout per commit, `NAME/COMMIT` (the 40 hex digits), whose files are made read-only.
//!   The lock file `packages.lock` sits beside them; a package name holds no dot, so it
//!   is never the lock's.
//! - **Git** is the system's, run through the process choke point as the core's feature
//!   [`FEATURE`], whose only program it is. It never runs code of the repository: a bare
//!   clone has no hooks of the source's, hooks are turned off besides
//!   (`core.hooksPath=/dev/null`), submodules are not fetched, `ext::` and other remote
//!   helpers that run commands are refused, and git never asks for a password
//!   (`GIT_TERMINAL_PROMPT=0`).
//! - **Time.** Every run of git is stopped once it has taken longer than the fetch's
//!   timeout (the setting `package-fetch-timeout`), and the fetch fails saying so; what the
//!   store held before stays as it was (a clone or checkout is made beside its place and
//!   renamed into it only when whole). Each step is told to the fetch's [`Progress`].
//! - **The content hash** of a checkout is the SHA-256 of its listing in `sha256sum`'s
//!   format, sorted by path (`HEX  PATH\n` for every regular file, `.git` left out), written
//!   `sha256:HEX`. The same listing gives the runtime each file's digest, which it checks
//!   when it reads the file. A checkout holding a symbolic link, or more than
//!   [`MAX_FILES`] files or [`MAX_BYTES`] bytes, is refused.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::process::{read_bounded, Principal, ProcessAccess, ProcessCommand, Run, Watchdog};

/// The core feature that runs git for the package store: its principal and its list.
pub const FEATURE: &str = "package-manager";

/// The lock file's name in the store.
pub const LOCK_FILE: &str = "packages.lock";

/// The most files a package may hold.
pub const MAX_FILES: usize = 10_000;
/// The most bytes a package may hold.
pub const MAX_BYTES: u64 = 64 << 20;
/// The most a package's bare clone may take on the disk: a clone or fetch that grows past
/// it is stopped (spec/packages-system/packages.md#R91).
pub const MAX_CLONE_BYTES: u64 = 256 << 20;
/// The most standard output one run of git may write before it is stopped.
pub const MAX_GIT_OUTPUT: u64 = 16 << 20;

const LOCK_HEADER: &str =
    "# edom: the packages use-package fetched, at the commits they were fetched at \
(package-install, package-update, package-rollback). Written by edom.\n\
# version 1\n\
# name\tsource\tpin\tcommit\tcontent\tprevious-commit\tprevious-content\n";

/// The version of `packages.lock` this build writes: an older edom never rewrites a newer
/// lock (spec/packages-system/packages.md#R113).
pub const LOCK_VERSION: u32 = 1;

/// The version a lock's header says (`# version N`); 0 for a lock written before versions.
pub fn lock_version(text: &str) -> u32 {
    text.lines()
        .take_while(|line| line.starts_with('#'))
        .find_map(|line| line.strip_prefix("# version "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// The names a lock of any version lists: the first field of each of its lines.
pub fn lock_names(text: &str) -> std::collections::BTreeSet<String> {
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .filter_map(|line| line.split('\t').next())
        .filter(|name| valid_name(name))
        .map(|name| name.to_ascii_lowercase())
        .collect()
}

/// Whether `name` may name a fetched package: a letter or digit, then letters, digits,
/// `-`, `_` and `+`. No dot, no slash, no space, and no name a principal other than a
/// package goes by, in any case (spec/security/principals.md#R92).
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
        && name.len() <= 100
        && !crate::principal::is_reserved_name(name)
}

/// Where a package comes from, as git is to be told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// What the declaration said: `github:someone/foo`, a URL, `~/src/foo`.
    pub written: String,
    /// What git clones: a URL, or an absolute path.
    pub url: String,
}

/// Read a `#:source`: `github:OWNER/REPO` (also `gitlab:`, `codeberg:`, and `sourcehut:`
/// with its `~OWNER/REPO`), an `https://`, `ssh://` or `file://` URL, `git@HOST:PATH`, or the
/// absolute path of a git repository (`~/` is `home`). Plain `http://` and `git://` are
/// refused (nothing proves who answers), and so is anything git would hand to a remote
/// helper (`ext::`, `fd::`), which can run commands.
pub fn parse_source(written: &str, home: Option<&Path>) -> Result<Source, String> {
    let text = written.trim();
    let refuse = |why: &str| Err(format!("#:source {written:?}: {why}"));
    if text.is_empty() {
        return refuse("is empty");
    }
    if text.starts_with('-') || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return refuse("is not a source (no spaces, not starting with -)");
    }
    // A question must show the path fetched: no format character (a right-to-left
    // override) and no length that hides its end (R103).
    if text.len() > 1000 || text.chars().any(crate::unicode::hides_text) {
        return refuse("is not a source (no format characters, at most 1,000 bytes)");
    }
    let hosted = [
        ("github:", "https://github.com/"),
        ("gitlab:", "https://gitlab.com/"),
        ("codeberg:", "https://codeberg.org/"),
        ("sourcehut:", "https://git.sr.ht/"),
    ];
    for (prefix, base) in hosted {
        if let Some(rest) = text.strip_prefix(prefix) {
            let parts: Vec<&str> = rest.split('/').collect();
            let part_ok = |p: &str| {
                !p.is_empty()
                    && p != "."
                    && p != ".."
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
            };
            if parts.len() != 2 || !parts.iter().all(|p| part_ok(p)) {
                return refuse(&format!("{prefix} takes OWNER/REPO"));
            }
            let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
            let suffix = if prefix == "sourcehut:" { "" } else { ".git" };
            return Ok(Source {
                written: written.to_owned(),
                url: format!("{base}{}/{repo}{suffix}", parts[0]),
            });
        }
    }
    if text.contains("::") {
        return refuse("names a git remote helper, which can run commands");
    }
    if text.starts_with("http://") || text.starts_with("git://") {
        return refuse("is not authenticated: use https:// or ssh://");
    }
    if text.starts_with("https://") || text.starts_with("ssh://") || text.starts_with("file:///") {
        // No secret in the lock, a question or git's command line (R105).
        let authority = text
            .split_once("://")
            .map_or("", |(_, rest)| rest.split('/').next().unwrap_or(""));
        if authority
            .rsplit_once('@')
            .is_some_and(|(userinfo, _)| userinfo.contains(':'))
        {
            return Err(format!(
                "#:source {written:?} holds a password: name it without one"
            ));
        }
        return Ok(Source {
            written: written.to_owned(),
            url: text.to_owned(),
        });
    }
    let path = if let Some(rest) = text.strip_prefix("~/") {
        match home {
            Some(home) => home.join(rest),
            None => return refuse("names ~ but there is no home directory"),
        }
    } else {
        PathBuf::from(text)
    };
    if path.is_absolute() {
        return Ok(Source {
            written: written.to_owned(),
            url: path.to_string_lossy().into_owned(),
        });
    }
    // git@host:path, scp's syntax for ssh.
    if let Some((user_host, path)) = text.split_once(':') {
        if user_host.contains('@') && !user_host.contains('/') && !path.is_empty() {
            return Ok(Source {
                written: written.to_owned(),
                url: text.to_owned(),
            });
        }
    }
    refuse("is not github:OWNER/REPO, an https:// or ssh:// URL, git@HOST:PATH or an absolute path")
}

/// Whether `pin` may be given to git as a revision: a tag, a branch or a commit.
pub fn valid_pin(pin: &str) -> bool {
    !pin.is_empty()
        && !pin.starts_with('-')
        && !pin.contains("..")
        && pin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+'))
}

/// Whether `text` is a whole commit id.
pub fn is_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// What a package's checkout holds: each file's digest and the content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    /// Path relative to the checkout (with `/`), and its SHA-256 in hexadecimal; sorted.
    pub files: Vec<(String, String)>,
    /// `sha256:HEX` of the listing.
    pub hash: String,
}

/// The content of the checkout at `dir` ([`Content`]), or why it may not be a package's.
pub fn content_of(dir: &Path) -> Result<Content, String> {
    content_without(dir, &|_| false)
}

/// Whether `dir` is one a program marked as its cache (`CACHEDIR.TAG`), as cargo marks its
/// `target`.
fn is_cache(dir: &Path) -> bool {
    std::fs::read(dir.join("CACHEDIR.TAG"))
        .is_ok_and(|tag| tag.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"))
}

/// [`content_of`] `dir`, but for the directories `skip` names: no file of them is of the
/// package, so none is loaded.
fn content_without(dir: &Path, skip: &dyn Fn(&Path) -> bool) -> Result<Content, String> {
    let mut files = BTreeMap::new();
    let mut bytes = 0u64;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let at = dir.join(&rel);
        let entries = std::fs::read_dir(&at).map_err(|e| format!("{}: {e}", at.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", at.display()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return Err(format!("{}: a file name that is not UTF-8", at.display()));
            };
            if rel.as_os_str().is_empty() && name == ".git" {
                continue;
            }
            let path = rel.join(name);
            let kind = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if kind.is_symlink() {
                return Err(format!(
                    "{} is a symbolic link: a package may not hold links",
                    path.display()
                ));
            } else if kind.is_dir() {
                if !skip(&dir.join(&path)) {
                    stack.push(path);
                }
            } else if kind.is_file() {
                // Counted and sized before it is read, and read no further than the room
                // left, so a checkout costs at most MAX_BYTES of memory
                // (spec/packages-system/packages.md#R91).
                let too_much = || {
                    format!(
                        "it holds more than {MAX_FILES} files or {} MB",
                        MAX_BYTES >> 20
                    )
                };
                if files.len() >= MAX_FILES {
                    return Err(too_much());
                }
                let size = entry
                    .metadata()
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    .len();
                if bytes.saturating_add(size) > MAX_BYTES {
                    return Err(too_much());
                }
                let full = dir.join(&path);
                let mut data = Vec::new();
                std::fs::File::open(&full)
                    .and_then(|file| file.take(MAX_BYTES - bytes + 1).read_to_end(&mut data))
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                bytes += data.len() as u64;
                if bytes > MAX_BYTES {
                    return Err(too_much());
                }
                let rel = path
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if rel.contains(['\t', '\n', '\r']) {
                    return Err(format!("{rel:?}: a file name with a tab or a line break"));
                }
                files.insert(rel, crate::sha256_hex(&data));
            } else {
                return Err(format!("{} is not a file or a directory", path.display()));
            }
        }
    }
    Ok(content_of_files(files.into_iter().collect()))
}

/// The content made of `files` (path relative to the package with `/`, SHA-256 in
/// hexadecimal), sorted: its hash is that of the listing, as [`content_of`] makes it.
pub fn content_of_files(mut files: Vec<(String, String)>) -> Content {
    files.sort();
    let listing: String = files
        .iter()
        .map(|(path, digest)| format!("{digest}  {path}\n"))
        .collect();
    Content {
        hash: format!("sha256:{}", crate::sha256_hex(listing.as_bytes())),
        files,
    }
}

/// The manifest of a package in another language (decision 0193): a file of data, one
/// `define-package` form naming the program that is its runtime.
pub const PROGRAM_MANIFEST: &str = "edom-package.sexp";

/// The file of a checkout the runtime loads: `main` if the declaration names one, else
/// `NAME.rkt`, `main.rkt`, `NAME.el` or [`PROGRAM_MANIFEST`], the first there is.
pub fn main_file(content: &Content, name: &str, main: Option<&str>) -> Result<String, String> {
    let has = |f: &str| content.files.iter().any(|(p, _)| p == f);
    if let Some(main) = main {
        return match has(main) {
            true => Ok(main.to_owned()),
            false => Err(format!("#:main {main:?} is not a file of the package")),
        };
    }
    [
        format!("{name}.rkt"),
        "main.rkt".to_owned(),
        format!("{name}.el"),
        PROGRAM_MANIFEST.to_owned(),
    ]
    .into_iter()
    .find(|f| has(f))
    .ok_or_else(|| {
        format!(
            "it has no {name}.rkt, main.rkt, {name}.el or {PROGRAM_MANIFEST}: name its file \
             with #:main"
        )
    })
}

// ----- a package's manifest, read as text -----------------------------------------------------

/// One package a package needs (`define-package #:depends`, `Package-Requires:`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dependency {
    pub name: String,
    /// The least version it needs, if it says.
    pub version: Option<String>,
    /// Where to fetch it when the init does not declare it (`#:source`).
    pub source: Option<String>,
    pub pin: Option<String>,
}

/// What a package says of itself, read from its main file as text before any of it runs:
/// the `define-package` form of a control Lisp file, or an Elisp library's header.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifest {
    pub version: Option<String>,
    pub depends: Vec<Dependency>,
    /// What it asks for (decision 0187): `define-package`'s `#:powers`, an Elisp
    /// library's `;; Edom-Powers:` header. `None` when it says nothing, which is not the
    /// same as asking for nothing (`#:powers ()`): `use-package`'s `#:grants` is then the
    /// list (spec/packages-system/packages.md R117). A file's `~/` is kept as written.
    pub powers: Option<Vec<crate::package::Power>>,
    /// The commands and modes it defines that load it (Emacs's autoloads): `#:exports`, or
    /// an Elisp library's `;;;###autoload` cookies, scanned as text.
    pub exports: Exports,
    /// The Emacs features it stands in for, and the upstream settings each maps onto its
    /// own (design §8.7, decision 0191): `#:provides (tex (latex #:settings ((TeX-engine
    /// edom-latex-engine))))`.
    pub provides: Vec<ProvidedFeature>,
    /// The program that is its runtime, for a package in another language (decision 0193):
    /// [`PROGRAM_MANIFEST`]'s `#:runtime (program FILE ARG ...)`. `None` for a Lisp package,
    /// which its language's runtime loads.
    pub runtime: Option<ProgramRuntime>,
}

/// `#:runtime (program FILE ARG ...)`: the program a package in another language runs as
/// (decision 0193), started by the core in a sandbox of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramRuntime {
    /// A file of the package, relative to its directory with `/`: the program the core
    /// runs, from a copy checked against the digest the owner trusted.
    pub program: String,
    /// Arguments of its own, after the core's (`--socket-fd 0 --id-base N`), as written.
    pub args: Vec<String>,
    /// The interpreter its `#!` line names, an absolute path, if it has one.
    pub interpreter: Option<String>,
}

/// The most arguments a program runtime is given from its manifest, and the longest.
const RUNTIME_MAX_ARGS: usize = 32;
const RUNTIME_MAX_ARG: usize = 1024;

/// The interpreter a `#!` line at the start of `head` names, if it starts with one: an
/// absolute path, and not `env`, which would find the program on the owner's `PATH`
/// (decision 0193).
pub fn shebang_interpreter(head: &[u8]) -> Result<Option<String>, String> {
    let Some(rest) = head.strip_prefix(b"#!") else {
        return Ok(None);
    };
    let line = rest.split(|b| *b == b'\n').next().unwrap_or_default();
    let line = std::str::from_utf8(line).map_err(|_| "its #! line is not UTF-8".to_owned())?;
    let interpreter = line.split_whitespace().next().unwrap_or_default();
    if !interpreter.starts_with('/') {
        return Err(format!(
            "its #! line names {interpreter:?}: an interpreter is named by its absolute path"
        ));
    }
    if Path::new(interpreter)
        .file_name()
        .is_some_and(|n| n == "env")
    {
        return Err(format!(
            "its #! line runs {interpreter}, which finds the interpreter on PATH: name the \
             interpreter by its absolute path"
        ));
    }
    Ok(Some(interpreter.to_owned()))
}

/// Whether `path` is a relative path of a file of a package, with `/`: no empty part, no
/// `.` or `..`, nothing that is not printable.
pub fn is_package_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && !path.starts_with('/')
        && !path.chars().any(|c| c.is_control() || c == '\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// `#:runtime (program FILE ARG ...)` of the package in `dir`.
fn runtime_of(dir: &Path, datum: &Datum) -> Result<ProgramRuntime, String> {
    let usage = || "#:runtime is (program FILE ARG ...), FILE and each ARG a string".to_owned();
    let Datum::List(items) = datum else {
        return Err(usage());
    };
    match items.first() {
        Some(Datum::Atom(kind)) if kind == "program" => {}
        _ => return Err(usage()),
    }
    let Some(Datum::Str(program)) = items.get(1) else {
        return Err(usage());
    };
    if !is_package_path(program) {
        return Err(format!(
            "#:runtime: {program:?} is not a file of the package (a relative path, with no \
             `..`)"
        ));
    }
    let args = items[2..]
        .iter()
        .map(|arg| match arg {
            Datum::Str(arg) if arg.len() <= RUNTIME_MAX_ARG && !arg.contains('\0') => {
                Ok(arg.clone())
            }
            Datum::Str(_) => Err(format!(
                "#:runtime: an argument is at most {RUNTIME_MAX_ARG} bytes, with no NUL"
            )),
            _ => Err(usage()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if args.len() > RUNTIME_MAX_ARGS {
        return Err(format!("#:runtime: at most {RUNTIME_MAX_ARGS} arguments"));
    }
    let file = dir.join(program);
    let meta =
        std::fs::symlink_metadata(&file).map_err(|e| format!("#:runtime: {program}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("#:runtime: {program} is not a file"));
    }
    let mut head = Vec::new();
    std::fs::File::open(&file)
        .and_then(|f| f.take(512).read_to_end(&mut head))
        .map_err(|e| format!("#:runtime: {program}: {e}"))?;
    let interpreter =
        shebang_interpreter(&head).map_err(|why| format!("#:runtime: {program}: {why}"))?;
    Ok(ProgramRuntime {
        program: program.clone(),
        args,
        interpreter,
    })
}

/// A feature a Lisp package provides (`#:provides`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProvidedFeature {
    pub name: String,
    /// `(upstream, own)` setting names, as the Lisp writes them.
    pub settings: Vec<(String, String)>,
    /// The upstream functions the package defines under their own names
    /// (`#:functions (TeX-master-file ...)`, spec/packages/model.md#R8).
    pub functions: Vec<String>,
}

/// The most features, and settings each, a manifest provides.
const PROVIDES_MAX: usize = 64;

/// `#:provides (FEATURE (FEATURE [#:settings ((UPSTREAM OWN) ...)] [#:functions (NAME ...)])
/// ...)`.
fn provides_of(list: &[Datum]) -> Result<Vec<ProvidedFeature>, String> {
    let usage = || {
        "#:provides is (FEATURE (FEATURE #:settings ((UPSTREAM OWN) ...) #:functions (NAME ...)) \
         ...)"
            .to_owned()
    };
    if list.len() > PROVIDES_MAX {
        return Err(format!("at most {PROVIDES_MAX} features"));
    }
    let name = |d: &Datum| match d {
        Datum::Atom(a) if !a.starts_with("#:") && !a.is_empty() => Ok(a.clone()),
        _ => Err(usage()),
    };
    list.iter()
        .map(|item| match item {
            Datum::Atom(_) => Ok(ProvidedFeature {
                name: name(item)?,
                ..ProvidedFeature::default()
            }),
            Datum::List(parts) => {
                let mut parts = parts.iter();
                let feature = name(parts.next().ok_or_else(usage)?)?;
                let mut settings = Vec::new();
                let mut functions = Vec::new();
                while let Some(key) = parts.next() {
                    match (key, parts.next()) {
                        (Datum::Atom(k), Some(Datum::List(names))) if k == "#:functions" => {
                            if names.len() > PROVIDES_MAX {
                                return Err(format!("at most {PROVIDES_MAX} functions a feature"));
                            }
                            for n in names {
                                functions.push(name(n)?);
                            }
                        }
                        (Datum::Atom(k), Some(Datum::List(pairs))) if k == "#:settings" => {
                            if pairs.len() > PROVIDES_MAX {
                                return Err(format!("at most {PROVIDES_MAX} settings a feature"));
                            }
                            for pair in pairs {
                                let Datum::List(both) = pair else {
                                    return Err(usage());
                                };
                                let [upstream, own] = both.as_slice() else {
                                    return Err(usage());
                                };
                                settings.push((name(upstream)?, name(own)?));
                            }
                        }
                        _ => return Err(usage()),
                    }
                }
                Ok(ProvidedFeature {
                    name: feature,
                    settings,
                    functions,
                })
            }
            Datum::Str(_) => Err(usage()),
        })
        .collect()
}

/// What a package's manifest says loads it (decision 0187).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Exports {
    pub commands: Vec<String>,
    pub modes: Vec<String>,
}

impl Datum {
    /// As a [`Value`]: atoms and strings both strings, as `#:grants` sends them.
    fn value(&self) -> edom_protocol::Value {
        use edom_protocol::Value;
        match self {
            Datum::Atom(a) | Datum::Str(a) => Value::Str(a.clone()),
            Datum::List(items) => Value::List(items.iter().map(Datum::value).collect()),
        }
    }
}

/// The powers a manifest's list names (`#:powers`, `Edom-Powers:`), at most 64.
fn powers_of(list: &Datum) -> Result<Vec<crate::package::Power>, String> {
    let value = list.value();
    if matches!(&value, edom_protocol::Value::List(items) if items.len() > 64) {
        return Err("it asks for more than 64 powers".to_owned());
    }
    crate::package::Power::parse_list(&value, None)
}

/// `#:exports (#:commands (NAME ...) #:modes (NAME ...))`.
fn exports_of(list: &[Datum]) -> Result<Exports, String> {
    let mut exports = Exports::default();
    let mut rest = list.iter();
    while let Some(item) = rest.next() {
        let names = |d: Option<&Datum>| -> Result<Vec<String>, String> {
            match d {
                Some(Datum::List(names)) => names
                    .iter()
                    .map(|n| match n {
                        Datum::Atom(n) => Ok(n.clone()),
                        _ => Err("#:exports names commands and modes".to_owned()),
                    })
                    .collect(),
                _ => Err("#:exports is (#:commands (NAME ...) #:modes (NAME ...))".to_owned()),
            }
        };
        match item {
            Datum::Atom(k) if k == "#:commands" => exports.commands.extend(names(rest.next())?),
            Datum::Atom(k) if k == "#:modes" => exports.modes.extend(names(rest.next())?),
            _ => return Err("#:exports is (#:commands (NAME ...) #:modes (NAME ...))".to_owned()),
        }
    }
    Ok(exports)
}

/// An s-expression as [`read_data`] reads a control Lisp file: enough to find
/// `define-package` without running anything.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Datum {
    Atom(String),
    Str(String),
    List(Vec<Datum>),
}

/// Lists nested deeper than this in a main file are refused: what is read is dropped
/// recursively, and a file of 10^5 nested lists would overflow the editor thread's stack
/// before any trust question, at every start (spec/packages-system/packages.md#R99).
const MAX_DATA_DEPTH: usize = 256;

/// The largest control Lisp main file whose manifest is read (R99).
const MAX_MANIFEST_FILE: u64 = 1024 * 1024;

/// Read the data of a `#lang` file: lists (`()` and `[]`), strings, atoms; `;` and `#| |#`
/// comments; `'` and `#;` skipped. Errors say where. Lists nest at most
/// [`MAX_DATA_DEPTH`] deep.
fn read_data(text: &str) -> Result<Vec<Datum>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    // The #lang line.
    if text.starts_with("#lang") {
        while i < chars.len() && chars[i] != '\n' {
            i += 1;
        }
    }
    let mut stack: Vec<Vec<Datum>> = vec![Vec::new()];
    let mut skip_next: Vec<usize> = Vec::new();
    let push = |stack: &mut Vec<Vec<Datum>>, skip: &mut Vec<usize>, d: Datum| {
        let depth = stack.len();
        if skip.last() == Some(&depth) {
            skip.pop();
            return;
        }
        if let Some(top) = stack.last_mut() {
            top.push(d);
        }
    };
    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            ';' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '#' if chars.get(i + 1) == Some(&'|') => {
                let mut depth = 0;
                while i < chars.len() {
                    if chars[i] == '#' && chars.get(i + 1) == Some(&'|') {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '|' && chars.get(i + 1) == Some(&'#') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            '#' if chars.get(i + 1) == Some(&';') => {
                skip_next.push(stack.len());
                i += 2;
            }
            // A character, Racket's `#\(`, `#\space`: the character after `#\` is the
            // character's whatever it is, a delimiter too, and letters after it name it.
            '#' if chars.get(i + 1) == Some(&'\\') => {
                let start = i;
                i = (i + 3).min(chars.len());
                while i < chars.len() && chars[i].is_alphanumeric() {
                    i += 1;
                }
                let atom: String = chars[start..i].iter().collect();
                push(&mut stack, &mut skip_next, Datum::Atom(atom));
            }
            '\'' | '`' | ',' => i += 1,
            '(' | '[' | '{' => {
                if stack.len() > MAX_DATA_DEPTH {
                    return Err(format!("lists nested more than {MAX_DATA_DEPTH} deep"));
                }
                stack.push(Vec::new());
                i += 1;
            }
            ')' | ']' | '}' => {
                if stack.len() < 2 {
                    return Err(format!("a ')' too many at character {i}"));
                }
                let list = stack.pop().unwrap_or_default();
                push(&mut stack, &mut skip_next, Datum::List(list));
                i += 1;
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err("a string that does not end".to_owned()),
                        Some('"') => break,
                        Some('\\') => {
                            match chars.get(i + 1) {
                                Some('n') => s.push('\n'),
                                Some('t') => s.push('\t'),
                                Some(c) => s.push(*c),
                                None => return Err("a string that does not end".to_owned()),
                            }
                            i += 2;
                        }
                        Some(c) => {
                            s.push(*c);
                            i += 1;
                        }
                    }
                }
                i += 1;
                push(&mut stack, &mut skip_next, Datum::Str(s));
            }
            _ => {
                let start = i;
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && !matches!(chars[i], '(' | ')' | '[' | ']' | '{' | '}' | '"' | ';')
                {
                    i += 1;
                }
                let atom: String = chars[start..i].iter().collect();
                push(&mut stack, &mut skip_next, Datum::Atom(atom));
            }
        }
    }
    if stack.len() != 1 {
        return Err("a '(' that is not closed".to_owned());
    }
    Ok(stack.pop().unwrap_or_default())
}

/// The manifest of the package whose main file is `main` in `dir`: what its
/// `define-package` (a control Lisp file) or its header (`.el`) says. A file that declares
/// nothing has an empty one.
pub fn manifest_of(dir: &Path, main: &str) -> Result<Manifest, String> {
    let file = dir.join(main);
    // A control Lisp main file is read only within 1 MiB (R99).
    if !main.ends_with(".el") && std::fs::metadata(&file).is_ok_and(|m| m.len() > MAX_MANIFEST_FILE)
    {
        return Err(format!("{main}: its manifest is past the first 1 MiB"));
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{main}: {e}"))?;
    if main.ends_with(".el") {
        return elisp_manifest(&text).map_err(|why| format!("{main}: {why}"));
    }
    let data = read_data(&text).map_err(|why| format!("{main}: {why}"))?;
    let Some(form) = data.iter().find_map(|d| match d {
        Datum::List(items) if items.first() == Some(&Datum::Atom("define-package".into())) => {
            Some(items)
        }
        _ => None,
    }) else {
        return match main == PROGRAM_MANIFEST {
            true => Err(format!(
                "{main}: it holds no define-package naming the package's runtime"
            )),
            false => Ok(Manifest::default()),
        };
    };
    let mut manifest = Manifest::default();
    let mut rest = form.iter().skip(2);
    while let Some(item) = rest.next() {
        match (item, rest.next()) {
            (Datum::Atom(k), Some(Datum::Str(v))) if k == "#:version" => {
                manifest.version = Some(v.clone());
            }
            (Datum::Atom(k), Some(list @ Datum::List(_))) if k == "#:powers" => {
                manifest.powers =
                    Some(powers_of(list).map_err(|why| format!("{main}: #:powers: {why}"))?);
            }
            (Datum::Atom(k), Some(Datum::List(items))) if k == "#:exports" => {
                manifest.exports =
                    exports_of(items).map_err(|why| format!("{main}: #:exports: {why}"))?;
            }
            (Datum::Atom(k), Some(Datum::List(items))) if k == "#:provides" => {
                manifest.provides =
                    provides_of(items).map_err(|why| format!("{main}: #:provides: {why}"))?;
            }
            (Datum::Atom(k), Some(runtime)) if k == "#:runtime" => {
                // A Lisp file runs in its language's runtime: it names none, or `control`.
                if main != PROGRAM_MANIFEST {
                    if *runtime == Datum::Atom("control".into()) {
                        continue;
                    }
                    return Err(format!(
                        "{main}: #:runtime names a program only in {PROGRAM_MANIFEST}"
                    ));
                }
                manifest.runtime =
                    Some(runtime_of(dir, runtime).map_err(|why| format!("{main}: {why}"))?);
            }
            (Datum::Atom(k), Some(Datum::List(deps))) if k == "#:depends" => {
                for dep in deps {
                    manifest
                        .depends
                        .push(dependency(dep).map_err(|why| format!("{main}: #:depends: {why}"))?);
                }
            }
            (Datum::Atom(k), Some(_)) if k.starts_with("#:") => {}
            _ => {
                return Err(format!(
                    "{main}: define-package is not NAME #:KEY VALUE ..."
                ))
            }
        }
    }
    if main == PROGRAM_MANIFEST && manifest.runtime.is_none() {
        return Err(format!(
            "{main}: define-package names the package's runtime: #:runtime (program FILE ARG \
             ...)"
        ));
    }
    Ok(manifest)
}

/// One entry of `#:depends`: `bar`, `(bar "1.2")`, `(bar "1.2" #:source "github:x/bar"
/// #:pin "v1.2")`.
fn dependency(d: &Datum) -> Result<Dependency, String> {
    match d {
        Datum::Atom(name) => Ok(Dependency {
            name: name.clone(),
            ..Dependency::default()
        }),
        Datum::List(items) => {
            let Some(Datum::Atom(name)) = items.first() else {
                return Err("an entry is NAME or (NAME \"VERSION\" ...)".to_owned());
            };
            let mut dep = Dependency {
                name: name.clone(),
                ..Dependency::default()
            };
            let mut rest = items[1..].iter().peekable();
            if let Some(Datum::Str(v)) = rest.peek() {
                dep.version = Some(v.clone());
                rest.next();
            }
            while let Some(item) = rest.next() {
                match (item, rest.next()) {
                    (Datum::Atom(k), Some(Datum::Str(v))) if k == "#:source" => {
                        dep.source = Some(v.clone())
                    }
                    (Datum::Atom(k), Some(Datum::Str(v))) if k == "#:pin" => {
                        dep.pin = Some(v.clone())
                    }
                    _ => {
                        return Err(format!(
                            "({name} ...) takes a version, then #:source and #:pin"
                        ))
                    }
                }
            }
            Ok(dep)
        }
        Datum::Str(s) => Err(format!("{s:?} is not a package name")),
    }
}

/// An Elisp library's header: `Version:` and `Package-Requires:`, as package.el reads
/// them, and edom's `Edom-Powers:` (decision 0187), which Emacs ignores; and its
/// `;;;###autoload` cookies, scanned as text (the commands and modes they mark). `emacs` is
/// not a package. A malformed `Edom-Powers:` is an error: the package would be trusted
/// for powers it does not get, or the reverse.
fn elisp_manifest(text: &str) -> Result<Manifest, String> {
    let head: String = text.chars().take(8000).collect();
    let mut manifest = Manifest {
        exports: autoloads(text),
        ..Manifest::default()
    };
    for line in head.lines() {
        let Some(rest) = line.trim_start().strip_prefix(";;") else {
            continue;
        };
        let rest = rest.trim_start_matches(';').trim();
        let lower = rest.to_ascii_lowercase();
        if let Some(v) = lower
            .strip_prefix("package-version:")
            .or_else(|| lower.strip_prefix("version:"))
        {
            let at = rest.len() - v.len();
            if manifest.version.is_none() {
                manifest.version = rest[at..].split_whitespace().next().map(str::to_owned);
            }
        } else if lower.starts_with("edom-powers:") {
            if manifest.powers.is_some() {
                return Err("Edom-Powers: is given twice".to_owned());
            }
            let list = &rest["edom-powers:".len()..];
            let data = read_data(list).map_err(|why| format!("Edom-Powers: {why}"))?;
            let [list @ Datum::List(_)] = data.as_slice() else {
                return Err(
                    "Edom-Powers: takes one list on its line: ((process \"git\") ...)".to_owned(),
                );
            };
            manifest.powers = Some(powers_of(list).map_err(|why| format!("Edom-Powers: {why}"))?);
        } else if lower.starts_with("package-requires:") {
            let list = &rest["package-requires:".len()..];
            if let Ok(data) = read_data(list) {
                if let Some(Datum::List(items)) = data.first() {
                    for item in items {
                        let dep = match item {
                            Datum::List(parts) => match parts.as_slice() {
                                [Datum::Atom(n), Datum::Str(v), ..] => Dependency {
                                    name: n.clone(),
                                    version: Some(v.clone()),
                                    ..Dependency::default()
                                },
                                [Datum::Atom(n), ..] => Dependency {
                                    name: n.clone(),
                                    ..Dependency::default()
                                },
                                _ => continue,
                            },
                            Datum::Atom(n) => Dependency {
                                name: n.clone(),
                                ..Dependency::default()
                            },
                            Datum::Str(_) => continue,
                        };
                        if dep.name != "emacs" {
                            manifest.depends.push(dep);
                        }
                    }
                }
            }
        }
    }
    Ok(manifest)
}

/// The commands and modes an Elisp library's `;;;###autoload` cookies mark, as package.el's
/// autoload scan finds them, read as text: the form after a cookie, if it is a `defun`
/// (or `cl-defun`) with an `(interactive` before the next top-level form, or a
/// `define-minor-mode`, `define-globalized-minor-mode` or `define-derived-mode`. Within
/// the first MiB; at most 1000 of each.
fn autoloads(text: &str) -> Exports {
    let text: String = text.chars().take(1 << 20).collect();
    let lines: Vec<&str> = text.lines().collect();
    let mut exports = Exports::default();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_end() != ";;;###autoload" {
            i += 1;
            continue;
        }
        i += 1;
        let Some(start) = (i..lines.len()).find(|&j| !lines[j].trim().is_empty()) else {
            break;
        };
        let form = lines[start];
        let end = (start + 1..lines.len())
            .find(|&j| lines[j].starts_with('(') || lines[j].starts_with(";;;###autoload"))
            .unwrap_or(lines.len());
        let mut words = form
            .trim_start_matches('(')
            .split(|c: char| c.is_whitespace() || c == '(' || c == ')');
        let head = words.next().unwrap_or_default();
        let name = words.find(|w| !w.is_empty()).unwrap_or_default();
        let name = name.trim_start_matches('\'').to_owned();
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "-_+*/<>=!?:%&$".contains(c));
        if valid && form.starts_with('(') {
            match head {
                "defun" | "cl-defun" => {
                    let body = lines[start..end].join("\n");
                    if body.contains("(interactive") && exports.commands.len() < 1000 {
                        exports.commands.push(name);
                    }
                }
                "define-minor-mode" | "define-globalized-minor-mode" | "define-derived-mode"
                    if exports.modes.len() < 1000 =>
                {
                    exports.modes.push(name);
                }
                _ => {}
            }
        }
        i = start + 1;
    }
    exports
}

/// The numbers of a version, as Emacs's `version-to-list` reads `1.2.3` (what follows a
/// part's digits is left out).
fn version_parts(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| {
            let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0)
        })
        .collect()
}

/// Whether version `have` is `want` or later.
pub fn version_at_least(have: &str, want: &str) -> bool {
    let (mut a, mut b) = (version_parts(have), version_parts(want));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a >= b
}

// ----- the lock file ---------------------------------------------------------------------------

/// One package of the lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locked {
    /// The source as git was told it ([`Source::url`]).
    pub source: String,
    /// The pin it was resolved from; `None` for the source's default branch.
    pub pin: Option<String>,
    pub commit: String,
    /// The content hash ([`Content::hash`]).
    pub content: String,
    /// The commit and content before the last update, for `package-rollback`.
    pub previous: Option<(String, String)>,
    /// Fields after the seventh, which a newer edom wrote: kept as they were (R113).
    pub extra: Vec<String>,
}

/// Read a lock file's text. Lines that do not parse are left out.
/// Whether `hash` is a content hash as the lock writes one: `sha256:` and 64 lowercase
/// hex digits.
fn is_content_hash(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub fn parse_lock(text: &str) -> BTreeMap<String, Locked> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        // Field by field, the hashes too: nothing a planted line holds may make a worker
        // panic later (R100).
        // More fields than this version knows are a newer edom's, kept (R113).
        if f.len() < 7 || !valid_name(f[0]) || !is_commit(f[3]) || !is_content_hash(f[4]) {
            continue;
        }
        let opt = |s: &str| (s != "-").then(|| s.to_owned());
        let previous = match (opt(f[5]), opt(f[6])) {
            (Some(c), Some(h)) if is_commit(&c) && is_content_hash(&h) => Some((c, h)),
            _ => None,
        };
        out.insert(
            f[0].to_owned(),
            Locked {
                source: f[1].to_owned(),
                pin: opt(f[2]),
                commit: f[3].to_owned(),
                content: f[4].to_owned(),
                previous,
                extra: f[7..].iter().map(|s| (*s).to_owned()).collect(),
            },
        );
    }
    out
}

/// The text of a lock file holding `locks`.
pub fn lock_text(locks: &BTreeMap<String, Locked>) -> String {
    let mut text = LOCK_HEADER.to_owned();
    for (name, l) in locks {
        let (pc, ph) = match &l.previous {
            Some((c, h)) => (c.as_str(), h.as_str()),
            None => ("-", "-"),
        };
        text.push_str(&format!(
            "{name}\t{}\t{}\t{}\t{}\t{pc}\t{ph}",
            l.source,
            l.pin.as_deref().unwrap_or("-"),
            l.commit,
            l.content
        ));
        for field in &l.extra {
            text.push('\t');
            text.push_str(field);
        }
        text.push('\n');
    }
    text
}

/// Write `text` to `file` whole or not at all.
pub fn write_whole(file: &Path, text: &str) -> Result<(), String> {
    let tmp = file.with_extension("lock.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, file).map_err(|e| format!("{}: {e}", file.display()))
}

// ----- git -------------------------------------------------------------------------------------

/// What to fetch, for a worker thread.
#[derive(Clone)]
pub struct FetchJob {
    pub name: String,
    pub source: Source,
    pub pin: Option<String>,
    /// The commit to have exactly: the lock's (a start, `package-install`) or the one before
    /// (`package-rollback`). `None` resolves the pin anew (`package-update`, a new pin).
    pub exact: Option<(String, String)>,
    /// Fetch from the source even when the commit is here already (`package-update`).
    pub refresh: bool,
    /// How long one run of git may take before it is stopped.
    pub timeout: Duration,
    /// Told each step as it starts ("cloning github:me/foo").
    pub progress: Progress,
    /// Cancelled (`C-g`, `progress-cancel`): git is stopped and the fetch fails, leaving
    /// the store as it was (decision 0102).
    pub cancel: crate::progress::CancelToken,
    /// The source is what a package's manifest named, not the owner (SEC-0095): no ssh,
    /// whose keys and agent are the owner's.
    pub untrusted: bool,
}

/// What a fetch tells of its steps, from its worker thread.
pub type Progress = Arc<dyn Fn(&str) + Send + Sync>;

/// A [`Progress`] that tells no one.
pub fn no_progress() -> Progress {
    Arc::new(|_| {})
}

/// How git is run for one fetch: through the choke point, held to a time, and stopped
/// when the fetch is cancelled.
struct Git<'a> {
    access: &'a ProcessAccess,
    timeout: Duration,
    cancel: &'a crate::progress::CancelToken,
    /// [`FetchJob::untrusted`].
    untrusted: bool,
}

/// How often the watchdog measures the directory git writes.
const DISK_POLL: Duration = Duration::from_millis(250);

/// The bytes of the files below `dir`, counted until they pass `limit` (links and what is
/// gone meanwhile count nothing).
fn disk_use(dir: &Path, limit: u64) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_owned()];
    while let Some(at) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if total > limit {
                    return total;
                }
            }
        }
    }
    total
}

/// Whether the tree `git ls-tree -r -l -z` listed fits a package (R91): at most
/// [`MAX_FILES`] entries and [`MAX_BYTES`] bytes of blobs, checked before the checkout
/// writes anything.
fn tree_fits(listing: &str) -> Result<(), String> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    for entry in listing.split('\0').filter(|e| !e.is_empty()) {
        let head = entry.split('\t').next().unwrap_or("");
        let size = head.split_whitespace().nth(3).unwrap_or("-");
        files += 1;
        bytes = bytes.saturating_add(size.parse::<u64>().unwrap_or(0));
        if files > MAX_FILES || bytes > MAX_BYTES {
            return Err(format!(
                "it holds more than {MAX_FILES} files or {} MB",
                MAX_BYTES >> 20
            ));
        }
    }
    Ok(())
}

/// What a fetch made.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub commit: String,
    pub dir: PathBuf,
    pub content: Content,
}

/// The step of git named in `args`, for errors: `clone`, `fetch`, ...
fn git_step(args: &[&str]) -> &'static str {
    [
        "clone",
        "fetch",
        "rev-parse",
        "cat-file",
        "remote",
        "ls-tree",
        "checkout",
    ]
    .into_iter()
    .find(|c| args.contains(c))
    .unwrap_or("")
}

impl Git<'_> {
    /// Run `command` (git with `args`) for the store, held to the timeout; its standard
    /// output, or why it failed.
    fn run(&self, command: &ProcessCommand, args: &[&str]) -> Result<String, String> {
        self.run_watched(command, args, None)
    }

    /// [`Git::run`], stopped also once the directory `watch` names holds more than the
    /// bytes given (a clone or fetch that would fill the disk).
    fn run_watched(
        &self,
        command: &ProcessCommand,
        args: &[&str],
        watch: Option<(PathBuf, u64)>,
    ) -> Result<String, String> {
        let what = git_step(args);
        let cancelled = || format!("git {what} was cancelled");
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let child = self
            .access
            .spawn_as(command, &Principal::Core(FEATURE))
            .map_err(|e| e.message)?;
        // Killed at the timeout, or once the directory it writes holds too much (R91).
        let handle = child.handle.clone();
        let watchdog = match watch {
            Some((dir, limit)) => {
                Watchdog::start_checking(handle, self.timeout, DISK_POLL, move || {
                    disk_use(&dir, limit) > limit
                })
            }
            None => Watchdog::start(handle, self.timeout),
        };
        let run = Run::new(command.clone())
            .limit(MAX_GIT_OUTPUT as usize)
            .token(self.cancel.clone());
        let exit = read_bounded(child, &run, None);
        let stopped = watchdog.finish();
        if exit.cancelled {
            return Err(cancelled());
        }
        if stopped.timed_out {
            return Err(format!(
                "git {what} took longer than {} s and was stopped (package-fetch-timeout)",
                self.timeout.as_secs()
            ));
        }
        if stopped.checked {
            return Err(format!(
                "git {what} wrote more than {} MB and was stopped",
                MAX_CLONE_BYTES >> 20
            ));
        }
        if exit.truncated {
            return Err(format!(
                "git {what} printed more than {} MB and was stopped",
                MAX_GIT_OUTPUT >> 20
            ));
        }
        if let Some(e) = &exit.read_error {
            return Err(format!("git: {e}"));
        }
        if exit.code != Some(0) {
            let why = exit.stderr.trim();
            let why = why.strip_prefix("fatal: ").unwrap_or(why);
            return Err(format!(
                "git {what} failed: {}",
                if why.is_empty() {
                    "no reason given"
                } else {
                    why
                }
            ));
        }
        Ok(exit.stdout_text())
    }

    /// Run git with `args` for the store.
    fn git(&self, args: &[&str]) -> Result<String, String> {
        self.run(&git_command(args, self.untrusted), args)
    }

    /// Run git with `args`, writing into `dir`, which may hold [`MAX_CLONE_BYTES`] at most.
    fn git_into(&self, dir: &Path, args: &[&str]) -> Result<String, String> {
        let watch = Some((dir.to_owned(), MAX_CLONE_BYTES));
        self.run_watched(&git_command(args, self.untrusted), args, watch)
    }
}

/// git with `args`, hooks and remote helpers off, never asking for a password, and apart
/// from the owner's git (SEC-0095): no global or system configuration (credential helpers,
/// `url.insteadOf`, `core.sshCommand`, `core.fsmonitor`), none of the `GIT_*` variables of
/// edom's environment. `untrusted`: no ssh either, whose keys and agent are the owner's.
fn git_command(args: &[&str], untrusted: bool) -> ProcessCommand {
    let mut command = ProcessCommand::new("git").args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "protocol.ext.allow=never",
    ]);
    if untrusted {
        command = command.args([
            "-c",
            "protocol.ssh.allow=never",
            "-c",
            "protocol.git.allow=never",
        ]);
    }
    let mut command = command
        .args(args.iter().copied())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if untrusted {
        command = command.env("GIT_SSH_COMMAND", "false");
    }
    let set: Vec<String> = command.env.iter().map(|(name, _)| name.clone()).collect();
    for (name, _) in std::env::vars_os() {
        if let Some(name) = name.to_str() {
            if name.starts_with("GIT_") && !set.iter().any(|s| s == name) {
                command.unset.push(name.to_owned());
            }
        }
    }
    for name in ["GIT_DIR", "GIT_WORK_TREE", "XDG_CONFIG_HOME"] {
        if !command.unset.iter().any(|n| n == name) {
            command.unset.push(name.to_owned());
        }
    }
    command
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Make every file below `dir` read-only: a checkout is what the owner trusted, not a
/// place to edit.
fn make_read_only(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => make_read_only(&path),
            Ok(t) if t.is_file() => {
                if let Ok(meta) = std::fs::metadata(&path) {
                    let mut perms = meta.permissions();
                    perms.set_readonly(true);
                    let _ = std::fs::set_permissions(&path, perms);
                }
            }
            _ => {}
        }
    }
}

/// Remove `dir` and everything below it, read-only files included.
pub fn remove_tree(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    // Directories must be writable to remove what they hold; read-only files need not be.
    std::fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Fetch `job` into `store`: clone or fetch its source, resolve the commit, and check it
/// out into `NAME/COMMIT` (once). Blocks: run it on a worker thread. On an error the
/// store's clone and checkouts are as they were (a clone or checkout is made under a
/// `.tmp` name and renamed when whole).
pub fn fetch(access: &ProcessAccess, store: &Path, job: &FetchJob) -> Result<Fetched, String> {
    let g = Git {
        access,
        timeout: job.timeout,
        cancel: &job.cancel,
        untrusted: job.untrusted,
    };
    let tell = |what: String| (job.progress)(&what);
    let pkg = store.join(&job.name);
    std::fs::create_dir_all(&pkg).map_err(|e| format!("{}: {e}", pkg.display()))?;
    let repo = pkg.join("git");
    let repo_s = path_str(&repo);
    // A clone of another source is no use.
    if repo.exists() {
        let origin = g
            .git(&["--git-dir", &repo_s, "remote", "get-url", "origin"])
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        if origin != job.source.url {
            remove_tree(&repo)?;
        }
    }
    let mut fresh = false;
    if !repo.exists() {
        let tmp = pkg.join("git.tmp");
        remove_tree(&tmp)?;
        tell(format!("cloning {}", job.source.written));
        let cloned = g.git_into(
            &tmp,
            &[
                "clone",
                "--bare",
                "--quiet",
                "--no-recurse-submodules",
                "--",
                &job.source.url,
                &path_str(&tmp),
            ],
        );
        if let Err(why) = cloned {
            let _ = remove_tree(&tmp);
            return Err(why);
        }
        std::fs::rename(&tmp, &repo).map_err(|e| format!("{}: {e}", repo.display()))?;
        fresh = true;
    }
    let has = |commit: &str| {
        g.git(&[
            "--git-dir",
            &repo_s,
            "cat-file",
            "-e",
            &format!("{commit}^{{commit}}"),
        ])
        .is_ok()
    };
    let refetch = || {
        tell(format!("fetching {}", job.source.written));
        g.git_into(
            &repo,
            &[
                "--git-dir",
                &repo_s,
                "fetch",
                "--quiet",
                "--prune",
                "--force",
                "--no-recurse-submodules",
                "origin",
                "+refs/heads/*:refs/heads/*",
                "+refs/tags/*:refs/tags/*",
            ],
        )
    };
    let commit = match &job.exact {
        Some((commit, _)) => {
            if !has(commit) {
                if !fresh {
                    refetch()?;
                }
                if !has(commit) {
                    return Err(format!(
                        "commit {} is not in {} any more",
                        &commit[..12],
                        job.source.written
                    ));
                }
            }
            commit.clone()
        }
        None => {
            if !fresh || job.refresh {
                refetch()?;
            }
            let rev = job.pin.as_deref().unwrap_or("HEAD");
            let resolved = g
                .git(&[
                    "--git-dir",
                    &repo_s,
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{rev}^{{commit}}"),
                ])
                .map_err(|why| match &job.pin {
                    _ if why.contains("package-fetch-timeout") => why,
                    Some(pin) => format!(
                        "#:pin {pin:?} is not a tag, branch or commit of {}",
                        job.source.written
                    ),
                    None => format!("{} has no default branch", job.source.written),
                })?;
            let resolved = resolved.trim().to_owned();
            if !is_commit(&resolved) {
                return Err(format!("git named {resolved:?} as the commit"));
            }
            resolved
        }
    };
    let dir = pkg.join(&commit);
    if !dir.exists() {
        // What the checkout would write, from the tree's listing, before it writes it.
        tree_fits(&g.git(&["--git-dir", &repo_s, "ls-tree", "-r", "-l", "-z", &commit])?)
            .map_err(|why| format!("{why} at {}", &commit[..12]))?;
        tell(format!("checking out {}", &commit[..12]));
        let tmp = pkg.join(format!("{commit}.tmp"));
        let index = pkg.join("index.tmp");
        remove_tree(&tmp)?;
        let _ = std::fs::remove_file(&index);
        std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        // The index lives beside the checkout, not in the bare clone.
        let result = git_with_index(&g, &repo_s, &tmp, &index, &commit);
        let _ = std::fs::remove_file(&index);
        if let Err(why) = result {
            let _ = remove_tree(&tmp);
            return Err(why);
        }
        std::fs::rename(&tmp, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        make_read_only(&dir);
    }
    let content = content_of(&dir)?;
    if let Some((_, want)) = &job.exact {
        if *want != content.hash {
            return Err(format!(
                "its content at {} is {}, not {} as packages.lock records: it was not used \
                 (package-update fetches it anew, to trust again)",
                &commit[..12],
                short_hash(&content.hash),
                short_hash(want)
            ));
        }
    }
    Ok(Fetched {
        commit,
        dir,
        content,
    })
}

/// `git checkout COMMIT -- .` into `work` with its own index file.
fn git_with_index(
    g: &Git<'_>,
    repo: &str,
    work: &Path,
    index: &Path,
    commit: &str,
) -> Result<String, String> {
    let args = [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.symlinks=true",
        "--git-dir",
        repo,
        "--work-tree",
        &path_str(work),
        "checkout",
        "--quiet",
        "--force",
        commit,
        "--",
        ".",
    ];
    let mut command = git_command(&args, g.untrusted).env("GIT_INDEX_FILE", path_str(index));
    command.unset.retain(|name| name != "GIT_INDEX_FILE");
    g.run(&command, &args)
}

/// The content of the local directory `dir` a declaration names with `#:load-path`, read as
/// a checkout is ([`content_of`]). Blocks: run it on a worker thread.
pub fn local_content(dir: &Path, progress: &Progress) -> Result<Fetched, String> {
    if !dir.is_dir() {
        return Err(format!("#:load-path {} is not a directory", dir.display()));
    }
    progress(&format!("reading {}", dir.display()));
    let content = content_without(dir, &is_cache)?;
    Ok(Fetched {
        commit: LOCAL.to_owned(),
        dir: dir.to_owned(),
        content,
    })
}

/// What stands for the commit of a package of a local directory (`#:load-path`).
pub const LOCAL: &str = "local";

/// `sha256:1a2b3c4d5e6f`: a content hash as a question shows it.
pub fn short_hash(hash: &str) -> String {
    let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
    // By characters: a planted lock line's hash need not be ASCII (R100).
    let short: String = hex.chars().take(12).collect();
    format!("sha256:{short}")
}

/// Remove the checkouts of `name` other than `keep`, and the package entirely when `keep` is
/// empty.
pub fn prune(store: &Path, name: &str, keep: &[&str]) -> Result<(), String> {
    let pkg = store.join(name);
    if keep.is_empty() {
        return remove_tree(&pkg);
    }
    let Ok(entries) = std::fs::read_dir(&pkg) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        let commit = file.strip_suffix(".tmp").unwrap_or(&file);
        if is_commit(commit) && (file.ends_with(".tmp") || !keep.contains(&commit)) {
            remove_tree(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A feature names the upstream functions the package defines (decision 0197): read as
    /// text with the settings, either first, or alone.
    // spec: packages/model#R8, packages-system/packages#R120
    #[test]
    fn a_feature_lists_the_upstream_functions_it_defines() {
        let dir = std::env::temp_dir().join(format!("edom-store-fns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |provides: &str| {
            std::fs::write(
                dir.join("tx.rkt"),
                format!(
                    "#lang control\n(define-package tx #:version \"1\" #:provides {provides})\n"
                ),
            )
            .unwrap();
            manifest_of(&dir, "tx.rkt").map(|m| m.provides)
        };
        let both = write(
            "((tex #:functions (TeX-master-file TeX-master-directory) \
             #:settings ((TeX-engine tx-engine))) latex)",
        )
        .unwrap();
        assert_eq!(both[0].name, "tex");
        assert_eq!(
            both[0].functions,
            ["TeX-master-file", "TeX-master-directory"]
        );
        assert_eq!(
            both[0].settings,
            [("TeX-engine".to_owned(), "tx-engine".to_owned())]
        );
        assert!(both[1].functions.is_empty());
        let alone = write("((tex #:functions (TeX-master-file)))").unwrap();
        assert_eq!(alone[0].functions, ["TeX-master-file"]);
        assert!(alone[0].settings.is_empty());
        assert!(write("((tex #:functions TeX-master-file))").is_err());
        assert!(write("((tex #:functions (#:x)))").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the checkout would write is read from the tree's listing first: past the bounds
    /// it is refused before anything is written.
    // spec: packages-system/packages#R91
    #[test]
    fn a_tree_too_big_is_refused_from_its_listing() {
        let blob =
            |size: u64, path: &str| format!("100644 blob {} {size:>7}\t{path}\0", "a".repeat(40));
        let small = format!("{}{}", blob(12, "main.rkt"), blob(300, "lib/x.rkt"));
        assert_eq!(tree_fits(&small), Ok(()));
        // A submodule's size is `-`: nothing to write.
        let module = format!("160000 commit {}       -\tsub\0", "b".repeat(40));
        assert_eq!(tree_fits(&format!("{small}{module}")), Ok(()));
        let big = format!("{small}{}", blob(MAX_BYTES, "huge.bin"));
        assert!(tree_fits(&big).unwrap_err().contains("more than"));
        let many: String = (0..=MAX_FILES).map(|i| blob(1, &format!("f{i}"))).collect();
        assert!(tree_fits(&many).unwrap_err().contains("more than"));
    }

    /// The clone's watchdog measures the directory git writes, and stops counting once
    /// past the bound.
    // spec: packages-system/packages#R91
    #[test]
    fn the_disk_a_clone_takes_is_measured() {
        let dir = std::env::temp_dir().join(format!("edom-store-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("objects/pack")).unwrap();
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(dir.join("objects/pack/p.pack"), vec![0u8; 4096]).unwrap();
        assert_eq!(disk_use(&dir, u64::MAX), 4096 + 21);
        assert!(disk_use(&dir, 100) > 100);
        assert_eq!(disk_use(&dir.join("missing"), 100), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file too big is refused from its size, before it is read: one that could not be
    /// read at all is refused as too big, not as unreadable.
    // spec: packages-system/packages#R91
    #[test]
    fn a_file_too_big_is_refused_before_it_is_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-store-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rkt"), "#lang control\n").unwrap();
        let big = dir.join("big.bin");
        // Sparse: it takes no room on the disk.
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        std::fs::set_permissions(&big, std::fs::Permissions::from_mode(0o000)).unwrap();
        let refused = content_of(&dir);
        std::fs::set_permissions(&big, std::fs::Permissions::from_mode(0o600)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let why = refused.unwrap_err();
        assert!(why.contains("more than"), "{why}");
    }

    /// What cargo built in a package's directory is not of the package: neither its size
    /// nor its files count, and only a directory marked as a cache is left out.
    // spec: packages-system/packages#R53
    #[test]
    fn a_local_packages_build_directory_is_not_of_it() {
        let dir = std::env::temp_dir().join(format!("edom-store-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("main.rkt"), "#lang control\n").unwrap();
        let clean = |dir: &Path| local_content(dir, &(Arc::new(|_: &str| {}) as Progress));
        std::fs::File::create(dir.join("target/debug/big"))
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(clean(&dir).unwrap_err().contains("more than"));
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n# made by cargo\n";
        std::fs::write(dir.join("target/CACHEDIR.TAG"), tag).unwrap();
        let content = clean(&dir).unwrap().content;
        let _ = std::fs::remove_dir_all(&dir);
        let files: Vec<&str> = content.files.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(files, ["main.rkt"]);
    }

    /// The store's git runs apart from the owner's git: no hooks, no remote helpers, no
    /// prompt, no global or system configuration, no `GIT_*` of edom's, no `GIT_DIR`; and
    /// for an untrusted source no ssh or git protocol either.
    #[test]
    // spec: security/broker#R18
    fn the_stores_git_runs_apart_from_the_owners() {
        let env = |command: &ProcessCommand, name: &str| {
            command
                .env
                .iter()
                .rev()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        for untrusted in [false, true] {
            let command = git_command(&["fetch"], untrusted);
            let args = command.args.join(" ");
            assert!(args.starts_with("-c core.hooksPath=/dev/null -c protocol.ext.allow=never"));
            assert!(args.ends_with("fetch"), "{args}");
            assert_eq!(
                args.contains("protocol.ssh.allow=never -c protocol.git.allow=never"),
                untrusted,
                "{args}"
            );
            assert_eq!(env(&command, "GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
            assert_eq!(env(&command, "GIT_ASKPASS").as_deref(), Some(""));
            assert_eq!(env(&command, "SSH_ASKPASS").as_deref(), Some(""));
            assert_eq!(
                env(&command, "GIT_CONFIG_GLOBAL").as_deref(),
                Some("/dev/null")
            );
            assert_eq!(env(&command, "GIT_CONFIG_NOSYSTEM").as_deref(), Some("1"));
            assert_eq!(
                env(&command, "GIT_SSH_COMMAND").as_deref(),
                untrusted.then_some("false")
            );
            for name in ["GIT_DIR", "GIT_WORK_TREE", "XDG_CONFIG_HOME"] {
                assert!(command.unset.iter().any(|n| n == name), "{name}");
            }
            for (name, _) in std::env::vars() {
                if name.starts_with("GIT_") && env(&command, &name).is_none() {
                    assert!(command.unset.contains(&name), "{name}");
                }
            }
        }
    }

    // spec: packages-system/packages#R103, packages-system/packages#R105
    #[test]
    fn sources_with_passwords_or_format_characters_are_refused() {
        let error = parse_source("https://me:TOKEN@example.com/x.git", None).unwrap_err();
        assert!(
            error.ends_with("holds a password: name it without one"),
            "{error}"
        );
        assert!(parse_source("ssh://git@example.com/x.git", None).is_ok());
        assert!(parse_source("https://example.com/a\u{202e}b.git", None).is_err());
        let long = format!("https://example.com/{}.git", "a".repeat(1000));
        assert!(parse_source(&long, None).is_err());
    }

    // spec: packages-system/packages#R42, packages-system/packages#R52
    #[test]
    fn sources_are_read_and_dangerous_ones_refused() {
        let home = Path::new("/Users/me");
        let url = |s: &str| parse_source(s, Some(home)).map(|s| s.url);
        assert_eq!(
            url("github:someone/foo").unwrap(),
            "https://github.com/someone/foo.git"
        );
        assert_eq!(
            url("github:someone/foo.git").unwrap(),
            "https://github.com/someone/foo.git"
        );
        assert_eq!(url("codeberg:a/b").unwrap(), "https://codeberg.org/a/b.git");
        assert_eq!(url("sourcehut:~me/b").unwrap(), "https://git.sr.ht/~me/b");
        assert_eq!(
            url("https://example.com/x.git").unwrap(),
            "https://example.com/x.git"
        );
        assert_eq!(
            url("git@github.com:me/x.git").unwrap(),
            "git@github.com:me/x.git"
        );
        assert_eq!(url("~/src/foo").unwrap(), "/Users/me/src/foo");
        assert_eq!(url("/srv/foo").unwrap(), "/srv/foo");
        for bad in [
            "",
            "github:someone",
            "github:a/b/c",
            "github:../x",
            "http://example.com/x",
            "git://example.com/x",
            "ext::sh -c touch% /tmp/pwned",
            "fd::3",
            "-uhttps://x",
            "relative/path",
            "has space",
        ] {
            assert!(parse_source(bad, Some(home)).is_err(), "{bad:?} was taken");
        }
    }

    // spec: packages-system/packages#R50, packages-system/packages#R51
    #[test]
    fn names_pins_and_commits() {
        assert!(valid_name("foo") && valid_name("foo-bar_2") && valid_name("c++"));
        assert!(!valid_name("") && !valid_name("a.b") && !valid_name("a/b") && !valid_name("-x"));
        assert!(valid_pin("v1.2") && valid_pin("release/2") && valid_pin("0123abc"));
        assert!(!valid_pin("--upload-pack=x") && !valid_pin("a..b") && !valid_pin("a b"));
        assert!(is_commit(&"a".repeat(40)) && !is_commit(&"A".repeat(40)) && !is_commit("abc"));
    }

    // spec: packages-system/packages#R99, packages-system/packages#R100
    #[test]
    fn deep_nesting_and_odd_hashes_are_refused_not_crashed_on() {
        let deep = format!("#lang edom\n{}", "(".repeat(100_000));
        let error = read_data(&deep).unwrap_err();
        assert!(
            error.starts_with("lists nested more than 256 deep"),
            "{error}"
        );
        let fine = format!("{}{}", "(".repeat(200), ")".repeat(200));
        assert!(read_data(&fine).is_ok());
        let odd = format!("sha256:{}", "\u{e9}".repeat(20));
        assert_eq!(short_hash(&odd), format!("sha256:{}", "\u{e9}".repeat(12)));
    }

    /// A package in another language says what it is in `edom-package.sexp`: its program,
    /// its arguments and the interpreter its `#!` line names, found after the Lisp files
    /// (decision 0193).
    // spec: packages-system/packages#R122
    #[test]
    fn a_program_manifest_names_its_program_and_its_interpreter() {
        let dir = std::env::temp_dir().join(format!("edom-program-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(
            dir.join("bin/run.py"),
            "#!/opt/py/bin/python3 -u\nprint()\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(PROGRAM_MANIFEST),
            "; data, not code\n(define-package toy #:version \"2\"\n  \
             #:runtime (program \"bin/run.py\" \"--fast\" \"a b\")\n  \
             #:powers ((process \"git\")))\n",
        )
        .unwrap();
        let m = manifest_of(&dir, PROGRAM_MANIFEST).unwrap();
        assert_eq!(m.version.as_deref(), Some("2"));
        assert_eq!(
            m.runtime,
            Some(ProgramRuntime {
                program: "bin/run.py".into(),
                args: vec!["--fast".into(), "a b".into()],
                interpreter: Some("/opt/py/bin/python3".into()),
            })
        );
        assert_eq!(m.powers.map(|p| p.len()), Some(1));
        let content = content_of_files(vec![
            ("bin/run.py".into(), "0".into()),
            (PROGRAM_MANIFEST.into(), "1".into()),
        ]);
        assert_eq!(main_file(&content, "toy", None).unwrap(), PROGRAM_MANIFEST);
        // Without #:runtime it is not a manifest of a program.
        std::fs::write(dir.join(PROGRAM_MANIFEST), "(define-package toy)\n").unwrap();
        assert!(manifest_of(&dir, PROGRAM_MANIFEST)
            .unwrap_err()
            .contains("#:runtime (program FILE ARG ...)"));
        assert_eq!(shebang_interpreter(b"no line").unwrap(), None);
        assert!(shebang_interpreter(b"#!python3\n").is_err());
        assert!(!is_package_path("a/../b") && !is_package_path("/a") && is_package_path("a/b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A package's character literals are read as Racket reads them: `#\(` and `#\)`
    /// open and close nothing (decision 0191).
    // spec: packages-system/packages#R121
    #[test]
    fn characters_that_are_parentheses_are_characters() {
        let data = read_data("(define x '(#\\( #\\) #\\space #\\a))\n(define-package p)").unwrap();
        assert_eq!(data.len(), 2);
        let manifest = "(define-package p #:version \"1\") (member c '(#\\} #\\{ #\\]))";
        assert_eq!(read_data(manifest).unwrap().len(), 2);
    }

    // spec: packages-system/packages#R60, packages-system/packages#R64
    #[test]
    fn manifests_are_read_without_running_anything() {
        let dir = std::env::temp_dir().join(format!("edom-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("foo.rkt"),
            "#lang control\n;; (define-package nope)\n#| (define-package nope) |#\n\
             (define x \"a ) string\")\n\
             (define-package foo #:version \"1.4\" #:description \"Foo [it]\"\n\
               #:depends (dired (bar \"1.2\") (baz \"0.3\" #:source \"github:x/baz\" #:pin \"v0.3\")))\n",
        )
        .unwrap();
        let m = manifest_of(&dir, "foo.rkt").unwrap();
        assert_eq!(m.version.as_deref(), Some("1.4"));
        let names: Vec<&str> = m.depends.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["dired", "bar", "baz"]);
        assert_eq!(m.depends[1].version.as_deref(), Some("1.2"));
        assert_eq!(m.depends[2].source.as_deref(), Some("github:x/baz"));
        assert_eq!(m.depends[2].pin.as_deref(), Some("v0.3"));
        std::fs::write(
            dir.join("bar.el"),
            ";;; bar.el --- Bar  -*- lexical-binding: t -*-\n;; Version: 2.0.1\n\
             ;; Package-Requires: ((emacs \"27.1\") (dash \"2.19\") (s \"1.12\"))\n",
        )
        .unwrap();
        let m = manifest_of(&dir, "bar.el").unwrap();
        assert_eq!(m.version.as_deref(), Some("2.0.1"));
        let names: Vec<&str> = m.depends.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["dash", "s"]);
        std::fs::write(dir.join("none.rkt"), "#lang control\n(define y 1)\n").unwrap();
        assert_eq!(manifest_of(&dir, "none.rkt").unwrap(), Manifest::default());
        std::fs::write(
            dir.join("bad.rkt"),
            "#lang control\n(define-package x #:depends (\n",
        )
        .unwrap();
        assert!(manifest_of(&dir, "bad.rkt").is_err());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(version_at_least("1.2", "1.2") && version_at_least("1.10", "1.9"));
        assert!(version_at_least("v2", "1.9.9") && !version_at_least("1.2", "1.2.1"));
    }

    // spec: packages-system/packages#R48
    #[test]
    fn the_lock_file_round_trips() {
        let mut locks = BTreeMap::new();
        locks.insert(
            "foo".to_owned(),
            Locked {
                source: "https://github.com/x/foo.git".into(),
                pin: Some("v1.2".into()),
                commit: "a".repeat(40),
                content: format!("sha256:{}", "b".repeat(64)),
                previous: Some(("c".repeat(40), format!("sha256:{}", "d".repeat(64)))),
                extra: Vec::new(),
            },
        );
        locks.insert(
            "bar".to_owned(),
            Locked {
                source: "/srv/bar".into(),
                pin: None,
                commit: "e".repeat(40),
                content: format!("sha256:{}", "0".repeat(64)),
                previous: None,
                extra: vec!["a-newer-field".into()],
            },
        );
        let text = lock_text(&locks);
        assert!(text.starts_with("# edom: "));
        assert_eq!(parse_lock(&text), locks);
        // See spec/packages-system/packages#R113.
        assert_eq!(lock_version(&text), LOCK_VERSION);
        assert_eq!(lock_version("# edom: old\nfoo\tx\n"), 0);
        assert!(lock_names(&text).contains("bar"));
        // Lines that are not a lock's are left out.
        assert!(parse_lock("foo\tx\n../x\ta\tb\tc\td\te\tf\n").is_empty());
    }
}
