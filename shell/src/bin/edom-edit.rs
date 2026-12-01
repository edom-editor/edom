//! `edom-edit`: open files in the edom that runs this terminal, and wait until they are
//! finished, as `emacsclient` does for Emacs (docs/design/decisions/terminal.md, TERM-0025).
//!
//! edom's terminals name this program in `EDITOR` and `VISUAL`, and say where edom listens
//! in `EDOM_EDIT_SOCKET` and which terminal this is in `EDOM_TERMINAL`. A program that runs
//! `$EDITOR FILE` (Claude Code's `C-g`, `git commit`) then edits FILE in an edom buffer in
//! the terminal's window. This program exits 0 when the buffer is finished (`C-c C-c`,
//! `Z Z`, or killing it) and 1 when it is cancelled (`C-c C-k`, `Z Q`) or edom cannot be
//! reached. Only the standard library: it starts often and must start fast.
//!
//! Each request carries the server's token (SEC-0111): the one in `edit.token` beside the
//! socket, which edom writes anew each start (so a shell that outlived an edom still
//! reaches the next), else `EDOM_EDIT_TOKEN`.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
usage: edom-edit [+LINE] FILE...

Open each FILE in the edom this terminal belongs to and wait until it is finished there:
C-c C-c or Z Z when done (exit 0), C-c C-k or Z Q to cancel (exit 1).
The socket is $EDOM_EDIT_SOCKET, which edom's terminals set.";

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The server's token: from the file beside `socket` if it is a plain file only this user
/// may read (a link is not followed), else from `EDOM_EDIT_TOKEN`.
fn token(socket: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let file = socket.with_file_name("edit.token");
    // A plain file nobody else may read, of the user whose private directory holds it
    // (remote-control R109).
    let dir_uid = file
        .parent()
        .and_then(|dir| std::fs::symlink_metadata(dir).ok())
        .map(|meta| meta.uid());
    let from_file = std::fs::symlink_metadata(&file)
        .ok()
        .filter(|meta| meta.is_file() && meta.mode() & 0o077 == 0 && Some(meta.uid()) == dir_uid)
        .and_then(|_| std::fs::read_to_string(&file).ok())
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty());
    from_file.or_else(|| {
        std::env::var("EDOM_EDIT_TOKEN")
            .ok()
            .filter(|token| !token.is_empty())
    })
}

/// The request line: the files, absolute, with the line each should open at.
fn request(
    args: &[String],
    cwd: &std::path::Path,
    terminal: Option<u64>,
    token: &str,
) -> Result<String, String> {
    let mut files = Vec::new();
    let mut line: Option<u64> = None;
    for arg in args {
        if let Some(number) = arg.strip_prefix('+') {
            // `+LINE` or `+LINE:COLUMN`, as emacsclient takes it; the column is ignored.
            let number = number.split(':').next().unwrap_or("");
            line = Some(number.parse().map_err(|_| format!("not a line: {arg}"))?);
            continue;
        }
        let path = PathBuf::from(arg);
        let path = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        let path = path
            .to_str()
            .ok_or_else(|| format!("not UTF-8: {}", path.display()))?
            .to_owned();
        let mut file = format!("{{\"path\":{}", json_string(&path));
        if let Some(line) = line.take() {
            file.push_str(&format!(",\"line\":{line}"));
        }
        file.push('}');
        files.push(file);
    }
    if files.is_empty() {
        return Err("no file given".to_owned());
    }
    let mut out = format!(
        "{{\"token\":{},\"files\":[{}]",
        json_string(token),
        files.join(",")
    );
    if let Some(terminal) = terminal {
        out.push_str(&format!(",\"terminal\":{terminal}"));
    }
    out.push_str("}\n");
    Ok(out)
}

fn run(args: &[String]) -> Result<(), String> {
    let socket = std::env::var_os("EDOM_EDIT_SOCKET")
        .filter(|socket| !socket.is_empty())
        .ok_or("EDOM_EDIT_SOCKET is not set: run this from a terminal of edom")?;
    let terminal = std::env::var("EDOM_TERMINAL")
        .ok()
        .and_then(|serial| serial.parse().ok());
    let cwd = std::env::current_dir().map_err(|error| format!("no working directory: {error}"))?;
    let socket = PathBuf::from(socket);
    let token =
        token(&socket).ok_or("no token of edom's edit server: run this from a terminal of edom")?;
    let line = request(args, &cwd, terminal, &token)?;
    let mut stream = UnixStream::connect(&socket)
        .map_err(|error| format!("cannot reach edom at {}: {error}", socket.display()))?;
    stream
        .write_all(line.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|error| format!("cannot write to edom: {error}"))?;
    let mut answer = String::new();
    BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(|error| format!("no answer from edom: {error}"))?;
    if answered_ok(&answer) {
        return Ok(());
    }
    let compact: String = answer.chars().filter(|c| !c.is_whitespace()).collect();
    if answer.trim().is_empty() {
        return Err("edom closed the connection".to_owned());
    }
    // `{"ok":false,"message":"..."}`: the message, roughly unquoted.
    let message = compact
        .split("\"message\":")
        .nth(1)
        .map(|rest| rest.trim_matches(|c| c == '"' || c == '}').to_owned())
        .unwrap_or(compact);
    Err(message)
}

/// Whether `answer`, a JSON object, has the member `"ok": true` of its own: not text inside a
/// string (a message quoting a path that holds `"ok":true`), nor a member of a nested value.
fn answered_ok(answer: &str) -> bool {
    // The answer without whitespace outside strings, each string that is not a key emptied.
    let mut skeleton = String::new();
    let mut chars = answer.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut text = String::new();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                }
                text.push(c);
            }
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            skeleton.push('"');
            if chars.peek() == Some(&':') {
                skeleton.push_str(&text);
            }
            skeleton.push('"');
        } else if !c.is_whitespace() {
            skeleton.push(c);
        }
    }
    let mut depth = 0usize;
    for (at, c) in skeleton.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            '"' if depth == 1 && skeleton[at..].starts_with("\"ok\":true") => {
                let after = skeleton[at + "\"ok\":true".len()..].chars().next();
                if matches!(after, Some(',' | '}')) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("edom-edit: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::answered_ok;

    // spec: platform/remote-control#R75, platform/remote-control#R78
    #[test]
    fn only_an_ok_member_of_its_own_is_success() {
        assert!(answered_ok("{\"ok\":true}\n"));
        assert!(answered_ok("{ \"ok\" : true , \"files\": 2 }"));
        assert!(answered_ok("{\"message\":\"x\",\"ok\":true}"));
        assert!(!answered_ok(
            "{\"ok\":false,\"message\":\"cannot open /tmp/\\\"ok\\\":true\"}"
        ));
        assert!(!answered_ok(
            "{\"ok\":false,\"message\":\"a \\\"ok\\\": true b\"}"
        ));
        assert!(!answered_ok("{\"ok\":false,\"nested\":{\"ok\":true}}"));
        assert!(!answered_ok("{\"ok\":trueish}"));
        assert!(!answered_ok(""));
    }
}
