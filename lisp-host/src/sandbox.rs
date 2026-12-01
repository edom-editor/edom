//! A Lisp runtime confined by Seatbelt (SEC-0108): `racket` started through
//! `/usr/bin/sandbox-exec` with the profile in `lisp-host/sandbox/runtime.sb`, which denies
//! by default. What the process may read is the Racket installation and the libraries it
//! links, `<root>/lisp`, and the directories it is given; it writes only to its own data and
//! temporary directories; it has no network, no other program, no fork, no Mach services.
//!
//! This is the spike of the design's first step: [`HostConfig::sandbox`](crate::HostConfig)
//! starts the one runtime so, and [`command`] is the same launch for tests that run other
//! Racket code under the same profile. No `unsafe`: the profile is applied by
//! `sandbox-exec` at exec, and the connection is the child's stdin (decision E10).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// The profile's fixed text; the read roots are appended by [`profile`].
const PROFILE: &str = include_str!("../sandbox/runtime.sb");

/// The program that applies a profile and execs.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The variables a sandboxed runtime is started with, as guarded code sees the owner's
/// (SEC-0092), less `TMPDIR`, which is the sandbox's own. Everything else is cleared.
const PASSED_VARIABLES: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "TZ",
    "TZDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_COLLATE",
    "LC_NUMERIC",
    "LC_TIME",
    "TERM",
    "SHELL",
];

/// Where a sandboxed runtime may write and what more it may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sandbox {
    /// Its data directory: the one place it keeps anything. Created if missing.
    pub data_dir: PathBuf,
    /// Its temporary directory, given as `TMPDIR`. Created if missing.
    pub temp_dir: PathBuf,
    /// Directories it may read besides the installation and `<root>/lisp`: the package
    /// store's directories assigned to it, the packages' own directories.
    pub read_dirs: Vec<PathBuf>,
    /// `HOME` as it sees it; `None` passes the owner's. It cannot read there either way.
    pub home: Option<PathBuf>,
}

impl Sandbox {
    /// A sandbox writing in `data_dir` and `data_dir/tmp`, reading nothing more.
    pub fn new(data_dir: impl Into<PathBuf>) -> Sandbox {
        let data_dir = data_dir.into();
        Sandbox {
            temp_dir: data_dir.join("tmp"),
            data_dir,
            read_dirs: Vec::new(),
            home: None,
        }
    }
}

/// Whether `sandbox-exec` is here and applies a profile. Asked once per process.
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        Command::new(SANDBOX_EXEC)
            .arg("-p")
            .arg("(version 1)(allow default)(deny network*)")
            .arg("/usr/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// `racket` as an absolute, real path: the profile allows exec of exactly that file.
pub fn resolve_racket(racket: &Path) -> io::Result<PathBuf> {
    let found = if racket.components().count() > 1 {
        racket.to_path_buf()
    } else {
        std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .map(|dir| dir.join(racket))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is not on PATH", racket.display()),
                )
            })?
    };
    found.canonicalize()
}

/// The installation of `racket` (`<prefix>/bin/racket`) and the directories of the libraries
/// it links, as real paths: what the process must read and map to start.
pub fn racket_roots(racket: &Path) -> io::Result<Vec<PathBuf>> {
    let prefix = racket
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("racket is not in <prefix>/bin"))?;
    linked_roots(racket, vec![prefix.to_path_buf()])
}

/// `roots`, and the directories of the libraries `image` links, directly or through
/// others, as real paths.
fn linked_roots(image: &Path, mut roots: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    let mut pending = vec![image.to_path_buf()];
    let mut seen = Vec::new();
    while let Some(image) = pending.pop() {
        if seen.contains(&image) || seen.len() > 64 {
            continue;
        }
        seen.push(image.clone());
        for library in linked_libraries(&image)? {
            // The system's libraries are in the dyld cache, allowed by the profile.
            if library.starts_with("/usr/lib") || library.starts_with("/System") {
                continue;
            }
            let Ok(real) = library.canonicalize() else {
                continue;
            };
            pending.push(real.clone());
            if let Some(root) = library_root(&real) {
                if !roots.iter().any(|r| root.starts_with(r)) {
                    roots.push(root);
                }
            }
        }
    }
    Ok(roots)
}

/// The directory to allow for a library: its Nix store path, else the directory of its
/// `lib/`.
fn library_root(library: &Path) -> Option<PathBuf> {
    if let Ok(rest) = library.strip_prefix("/nix/store") {
        let name = rest.components().next()?;
        return Some(Path::new("/nix/store").join(name));
    }
    let dir = library.parent()?;
    Some(if dir.ends_with("lib") {
        dir.parent()?.to_path_buf()
    } else {
        dir.to_path_buf()
    })
}

/// The absolute paths among the libraries a thin 64-bit Mach-O image links
/// (`LC_LOAD_DYLIB` and its weak, re-export, lazy and upward forms). Another format links
/// nothing this can see; the profile then allows only the installation.
fn linked_libraries(image: &Path) -> io::Result<Vec<PathBuf>> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LOAD_COMMANDS: [u32; 5] = [0xc, 0x8000_0018, 0x8000_001f, 0x20, 0x8000_0023];
    use std::io::Read;
    let mut file = fs::File::open(image)?;
    let mut header = [0u8; 32];
    if file.read_exact(&mut header).is_err() {
        return Ok(Vec::new());
    }
    let word = |bytes: &[u8], at: usize| -> Option<u32> {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if word(&header, 0) != Some(MH_MAGIC_64) {
        return Ok(Vec::new());
    }
    let count = word(&header, 16).unwrap_or(0) as usize;
    let size = word(&header, 20).unwrap_or(0) as usize;
    if size > 1 << 24 {
        return Ok(Vec::new());
    }
    let mut commands = vec![0u8; size];
    file.read_exact(&mut commands)?;
    let mut libraries = Vec::new();
    let mut at = 0;
    for _ in 0..count {
        let (Some(cmd), Some(len)) = (word(&commands, at), word(&commands, at + 4)) else {
            break;
        };
        let len = len as usize;
        if len < 8 || at + len > commands.len() {
            break;
        }
        if LOAD_COMMANDS.contains(&cmd) {
            let body = &commands[at..at + len];
            if let Some(offset) = word(body, 8) {
                if let Some(name) = body.get(offset as usize..) {
                    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
                    if name.first() == Some(&b'/') {
                        let text = String::from_utf8_lossy(&name[..end]).into_owned();
                        libraries.push(PathBuf::from(text));
                    }
                }
            }
        }
        at += len;
    }
    Ok(libraries)
}

/// Every directory above `paths`, each once, `/` left out (the profiles allow it): what
/// the `ANC_<n>` parameters name, whose names and attributes a sandboxed process may read
/// and nothing else of them (decision 0198).
fn ancestors<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        for dir in path.ancestors().skip(1) {
            if dir.parent().is_some() && !out.iter().any(|d| d == dir) {
                out.push(dir.to_path_buf());
            }
        }
    }
    out.sort();
    out
}

/// One rule per directory above the allowed paths: names and attributes only.
fn ancestor_rules(text: &mut String, ancestors: usize) {
    for n in 0..ancestors {
        text.push_str(&format!(
            "(allow file-read-metadata (literal (param \"ANC_{n}\")))\n"
        ));
    }
}

/// The profile for `libs` installation roots and `reads` read-only directories: the fixed
/// text and one rule per root, naming parameters `LIB_<n>` and `READ_<n>`.
fn profile(libs: usize, reads: usize) -> String {
    let mut text = String::from(PROFILE);
    text.push_str("\n;; Generated: the installation and the directories to read.\n");
    for n in 0..libs {
        text.push_str(&format!(
            "(allow file-read* file-map-executable (subpath (param \"LIB_{n}\")))\n"
        ));
    }
    for n in 0..reads {
        text.push_str(&format!(
            "(allow file-read* (subpath (param \"READ_{n}\")))\n"
        ));
    }
    text
}

/// A real directory, created if missing.
fn real_dir(dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    dir.canonicalize()
}

/// The command that starts `racket` (any real path [`resolve_racket`] gives) under the
/// profile, with collections from `<root>/lisp` only (`-U -S`, SEC-0085) and the
/// environment cleared to [`PASSED_VARIABLES`], `TMPDIR` and `EDOM_ROOT`. The caller adds
/// the program and its arguments, and the standard streams.
pub fn command(racket: &Path, root: &Path, sandbox: &Sandbox) -> io::Result<Command> {
    let racket = resolve_racket(racket)?;
    let root = root.canonicalize()?;
    let lisp = root.join("lisp");
    let data = real_dir(&sandbox.data_dir)?;
    let temp = real_dir(&sandbox.temp_dir)?;
    let libs = racket_roots(&racket)?;
    let mut reads = vec![lisp.clone()];
    for dir in &sandbox.read_dirs {
        reads.push(dir.canonicalize()?);
    }
    for path in libs.iter().chain(&reads).chain([&data, &temp, &racket]) {
        if path.to_str().is_none() {
            return Err(io::Error::other(format!(
                "a sandbox path must be UTF-8: {}",
                path.display()
            )));
        }
    }

    let mut command = Command::new(SANDBOX_EXEC);
    command.arg("-p").arg(profile(libs.len(), reads.len()));
    let define = |command: &mut Command, name: &str, value: &Path| {
        let mut pair = OsString::from(format!("{name}="));
        pair.push(value);
        command.arg("-D").arg(pair);
    };
    define(&mut command, "RACKET", &racket);
    define(&mut command, "DATA", &data);
    define(&mut command, "TMP", &temp);
    for (n, dir) in libs.iter().enumerate() {
        define(&mut command, &format!("LIB_{n}"), dir);
    }
    for (n, dir) in reads.iter().enumerate() {
        define(&mut command, &format!("READ_{n}"), dir);
    }
    command.arg(&racket).arg("-U").arg("-S").arg(&lisp);

    command.env_clear();
    for name in PASSED_VARIABLES {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(home) = &sandbox.home {
        command.env("HOME", home);
    }
    let mut tmpdir = temp.into_os_string();
    tmpdir.push("/");
    command.env("TMPDIR", tmpdir).env("EDOM_ROOT", &root);
    Ok(command)
}

/// The profile of a package's program runtime (decision 0193).
const PROGRAM_PROFILE: &str = include_str!("../sandbox/program.sb");

/// How a package's program runtime is started (decision 0193): the program its manifest
/// names, from the checked copy of the package's files in `code_dir`, which only the core
/// writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramLaunch {
    /// The program, a file below `code_dir`.
    pub program: PathBuf,
    /// The interpreter its `#!` line names (an absolute path), when it has one.
    pub interpreter: Option<PathBuf>,
    /// The manifest's arguments, after the core's.
    pub args: Vec<String>,
    /// The package's files, checked: the one directory the program reads besides the
    /// system's and its own data.
    pub code_dir: PathBuf,
}

/// The profile of a program runtime for `libs` library roots and `reads` read-only
/// directories, and an interpreter if `interpreter`.
fn program_profile(libs: usize, reads: usize, interpreter: bool, ancestors: usize) -> String {
    let mut text = String::from(PROGRAM_PROFILE);
    text.push_str("\n;; Generated: the interpreter, the libraries and the directories to read.\n");
    if interpreter {
        text.push_str("(allow process-exec (literal (param \"INTERP\")))\n");
        text.push_str("(allow file-read* file-map-executable (literal (param \"INTERP\")))\n");
    }
    for n in 0..libs {
        text.push_str(&format!(
            "(allow file-read* file-map-executable (subpath (param \"LIB_{n}\")))\n"
        ));
    }
    for n in 0..reads {
        text.push_str(&format!(
            "(allow file-read* (subpath (param \"READ_{n}\")))\n"
        ));
    }
    ancestor_rules(&mut text, ancestors);
    text
}

/// Whether `root` may be opened to a program runtime: not `/`, and not a directory that
/// holds the owner's home (`home`), whose files are his (decision 0193).
fn root_allowed(root: &Path, home: Option<&Path>) -> bool {
    root.parent().is_some() && !home.is_some_and(|home| home.starts_with(root))
}

/// The command that starts a package's program runtime under its profile (decision 0193):
/// `sandbox-exec -p PROFILE -D ... PROGRAM`, the environment cleared to
/// [`PASSED_VARIABLES`] and its own `TMPDIR` (no `EDOM_ROOT`: it has no business with edom's
/// files). The caller adds the arguments and the standard streams. The program reads its
/// package's checked copy and the libraries it and its interpreter link; it writes only its
/// data and temporary directories; it runs nothing else, and has no network.
pub fn program_command(launch: &ProgramLaunch, sandbox: &Sandbox) -> io::Result<Command> {
    let code = launch.code_dir.canonicalize()?;
    let program = launch.program.canonicalize()?;
    if !program.starts_with(&code) || !program.is_file() {
        return Err(io::Error::other(format!(
            "the program {} is not a file of the package's checked copy",
            launch.program.display()
        )));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data = real_dir(&sandbox.data_dir)?;
    let temp = real_dir(&sandbox.temp_dir)?;
    let mut libs = linked_roots(&program, Vec::new())?;
    let interpreter = match &launch.interpreter {
        None => None,
        Some(interpreter) => {
            let real = interpreter.canonicalize()?;
            // Not a program that runs as another user, root among them: under the profile
            // or not, the package's code never runs with rights the owner does not have.
            let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&real)?.permissions());
            if mode & 0o6000 != 0 {
                return Err(io::Error::other(format!(
                    "its interpreter {} is set-user-ID or set-group-ID",
                    real.display()
                )));
            }
            // Its installation (`<prefix>/bin/NAME`, or its Nix store path), unless that is
            // the system's (`/`, `/usr`), which the profile has already.
            let prefix = real
                .strip_prefix("/nix/store")
                .ok()
                .and_then(|rest| rest.components().next())
                .map(|name| Path::new("/nix/store").join(name))
                .or_else(|| {
                    real.parent()
                        .filter(|bin| bin.ends_with("bin"))
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                })
                .filter(|prefix| prefix != Path::new("/") && prefix != Path::new("/usr"));
            libs = linked_roots(&real, std::mem::take(&mut libs))?;
            if let Some(prefix) = prefix {
                if !libs.iter().any(|r| prefix.starts_with(r)) {
                    libs.push(prefix);
                }
            }
            Some(real)
        }
    };
    let reads = vec![code];
    for path in libs.iter().chain(&reads) {
        if !root_allowed(path, home.as_deref()) {
            return Err(io::Error::other(format!(
                "the program would read {}, which holds your home directory",
                path.display()
            )));
        }
    }
    for path in libs
        .iter()
        .chain(&reads)
        .chain([&data, &temp, &program])
        .chain(interpreter.as_ref())
    {
        if path.to_str().is_none() {
            return Err(io::Error::other(format!(
                "a sandbox path must be UTF-8: {}",
                path.display()
            )));
        }
    }

    let above = ancestors(
        libs.iter()
            .chain(&reads)
            .chain([&data, &temp, &program])
            .chain(interpreter.as_ref()),
    );
    let mut command = Command::new(SANDBOX_EXEC);
    command.arg("-p").arg(program_profile(
        libs.len(),
        reads.len(),
        interpreter.is_some(),
        above.len(),
    ));
    let define = |command: &mut Command, name: &str, value: &Path| {
        let mut pair = OsString::from(format!("{name}="));
        pair.push(value);
        command.arg("-D").arg(pair);
    };
    define(&mut command, "PROGRAM", &program);
    if let Some(interpreter) = &interpreter {
        define(&mut command, "INTERP", interpreter);
    }
    define(&mut command, "DATA", &data);
    define(&mut command, "TMP", &temp);
    for (n, dir) in libs.iter().enumerate() {
        define(&mut command, &format!("LIB_{n}"), dir);
    }
    for (n, dir) in reads.iter().enumerate() {
        define(&mut command, &format!("READ_{n}"), dir);
    }
    for (n, dir) in above.iter().enumerate() {
        define(&mut command, &format!("ANC_{n}"), dir);
    }
    // `sandbox-exec` execs it by its path: the kernel runs its interpreter, if it names one.
    command.arg(&program);

    command.env_clear();
    for name in PASSED_VARIABLES {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(home) = &sandbox.home {
        command.env("HOME", home);
    }
    let mut tmpdir = temp.into_os_string();
    tmpdir.push("/");
    command.env("TMPDIR", tmpdir);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: security/broker#R89, security/broker#R93
    #[test]
    fn a_programs_profile_runs_only_it_and_its_interpreter_and_reaches_no_network() {
        let text = program_profile(1, 1, true, 2);
        assert!(text.contains("(allow process-exec (literal (param \"PROGRAM\")))"));
        assert!(text.contains("(allow process-exec (literal (param \"INTERP\")))"));
        assert!(text.contains("(param \"LIB_0\")"));
        assert!(text.contains("(param \"READ_0\")"));
        assert!(text.contains("(deny default)"));
        let plain = program_profile(0, 1, false, 0);
        assert!(!plain.contains("INTERP\")))\n"));
        // Names and attributes of the directories above what it reads and writes, of
        // nothing else (decision 0198).
        assert!(text.contains("(allow file-read-metadata (literal (param \"ANC_1\")))"));
        assert!(!text.contains("ANC_2"));
        assert!(!plain
            .lines()
            .any(|l| l.trim() == "(allow file-read-metadata)"));
        for rule in [
            "network",
            "mach-lookup",
            "process-fork",
            "dynamic-code-generation",
        ] {
            assert!(
                !plain
                    .lines()
                    .any(|l| l.starts_with("(allow") && l.contains(rule)),
                "{rule} is allowed"
            );
        }
        // Only the program is executed, and nothing is written but its own directories.
        let execs: Vec<&str> = plain
            .lines()
            .filter(|l| l.starts_with("(allow process-exec"))
            .collect();
        assert_eq!(
            execs,
            ["(allow process-exec (literal (param \"PROGRAM\")))"]
        );
        let writes: Vec<&str> = plain
            .lines()
            .filter(|l| l.starts_with("(allow") && l.contains("file-write"))
            .collect();
        assert_eq!(
            writes,
            [
                "(allow file-read* file-write-data (literal \"/dev/null\"))",
                "(allow file-read* file-write* (subpath (param \"DATA\")) (subpath (param \"TMP\")))"
            ]
        );
    }

    // spec: security/broker#R89
    #[test]
    fn a_set_user_id_interpreter_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("edom-suid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("code")).unwrap();
        let program = dir.join("code/run");
        fs::write(&program, "#!/x\n").unwrap();
        let interpreter = dir.join("interp");
        fs::write(&interpreter, "").unwrap();
        fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o4755)).unwrap();
        let launch = ProgramLaunch {
            program,
            interpreter: Some(interpreter),
            args: Vec::new(),
            code_dir: dir.join("code"),
        };
        let error = program_command(&launch, &Sandbox::new(dir.join("data"))).unwrap_err();
        assert!(error.to_string().contains("set-user-ID"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    // spec: security/broker#R89
    #[test]
    fn a_program_never_reads_the_root_or_a_directory_holding_the_home() {
        let home = Path::new("/Users/me");
        assert!(!root_allowed(Path::new("/"), Some(home)));
        assert!(!root_allowed(Path::new("/Users"), Some(home)));
        assert!(!root_allowed(Path::new("/Users/me"), Some(home)));
        assert!(root_allowed(Path::new("/Users/me/code"), Some(home)));
        assert!(root_allowed(
            Path::new("/nix/store/abc-python3"),
            Some(home)
        ));
    }

    // spec: lisp/runtime#R6, security/broker#R34
    #[test]
    fn the_profile_names_parameters_and_no_paths() {
        let text = profile(2, 1);
        assert!(text.contains("(param \"LIB_1\")"));
        assert!(text.contains("(param \"READ_0\")"));
        assert!(!text.contains("READ_1"));
        assert!(text.contains("(deny default)"));
        for rule in ["network", "mach-lookup", "process-fork"] {
            assert!(
                !text
                    .lines()
                    .any(|l| l.starts_with("(allow") && l.contains(rule)),
                "{rule} is allowed"
            );
        }
    }

    /// The directories above the allowed paths, each once, without `/`.
    // spec: security/broker#R93
    #[test]
    fn the_directories_above_are_each_named_once() {
        let paths = [
            PathBuf::from("/nix/store/abc-racket/lib"),
            PathBuf::from("/Users/me/edom/lisp"),
            PathBuf::from("/Users/me/edom/target/data"),
        ];
        let above = ancestors(&paths);
        let shown: Vec<&str> = above.iter().map(|p| p.to_str().unwrap()).collect();
        assert_eq!(
            shown,
            [
                "/Users",
                "/Users/me",
                "/Users/me/edom",
                "/Users/me/edom/target",
                "/nix",
                "/nix/store",
                "/nix/store/abc-racket",
            ]
        );
    }

    // spec: security/broker#R35
    #[test]
    fn library_roots_are_store_paths_or_the_directory_above_lib() {
        assert_eq!(
            library_root(Path::new("/nix/store/abc-zlib-1.3/lib/libz.dylib")),
            Some(PathBuf::from("/nix/store/abc-zlib-1.3"))
        );
        assert_eq!(
            library_root(Path::new("/opt/racket/lib/libfoo.dylib")),
            Some(PathBuf::from("/opt/racket"))
        );
    }

    // spec: security/broker#R35
    #[test]
    fn a_file_that_is_not_mach_o_links_nothing() {
        let dir = std::env::temp_dir().join(format!("edom-sb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-an-image");
        fs::write(&file, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(linked_libraries(&file).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
