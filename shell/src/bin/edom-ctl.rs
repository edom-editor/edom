//! `edom-ctl`: drive the running edom from outside it (decision 0070,
//! docs/reference/remote-control.md).
//!
//! It reads the socket and the token from edom's private directory (`$EDOM_CTL_DIR`, else
//! `$TMPDIR/edom-ctl`), sends one request as a JSON line and prints the answer. edom
//! listens only when the owner turned it on: `(remote-control-mode 1)`. Only the standard
//! library, as `edom-edit`: it starts often and must start fast.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage: edom-ctl [--json] [--dir DIR] METHOD ARGS...

  edom-ctl open FILE[:LINE[:COL]] show FILE in edom (a path relative to here is fine),
  edom-ctl open +LINE[:COL] FILE  at LINE and COL, and bring edom to the front
  edom-ctl run COMMAND [ARG...]   run a command (ARGs: integers, #t, #f, or strings)
  edom-ctl keys KEYS              type keys, as 'C-x b' or 'h e l l o'
  edom-ctl version                the API edom speaks

These read edom, and work only while the owner has turned remote-control-reads on (off
by default: open, run and keys then say only whether they did it):

  edom-ctl eval CODE              evaluate control Lisp in edom, as remote-control
  edom-ctl query NAME [KEY=VALUE...]
                                  buffers, buffer [buffer=NAME], settings,
                                  setting setting=NAME, commands, packages,
                                  describe-key key=KEYS, describe-command command=NAME,
                                  describe-setting setting=NAME
  edom-ctl watch [EVENT...]       print events as they happen, one JSON line each, until
                                  edom goes or ^C: buffer-changed, command, message,
                                  mode-line, prompt (all when none is named)

--json prints edom's whole answer. edom listens only after (remote-control-mode 1);
commands of class external wait for the owner's yes in edom.
The directory is $EDOM_CTL_DIR, else $TMPDIR/edom-ctl.
Exit status: 0 done, 1 edom refused or it failed, 2 a usage error or edom not reached.";

/// The API version this client speaks (edom_core::REMOTE_CONTROL_API).
const API: u32 = 4;

// ----- JSON, as much as the answers need ----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
}

fn quote(text: &str) -> String {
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

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Number(n) => f.write_str(n),
            Json::Str(s) => f.write_str(&quote(s)),
            Json::Array(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Json::Object(fields) => {
                f.write_str("{")?;
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{}:{value}", quote(key))?;
                }
                f.write_str("}")
            }
        }
    }
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        if self.text[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 128 {
            return Err("nested too deep".to_owned());
        }
        self.space();
        let bad = |at: usize| format!("bad JSON at byte {at}");
        match self.text.get(self.at) {
            Some(b'n') if self.eat("null") => Ok(Json::Null),
            Some(b't') if self.eat("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.eat("false") => Ok(Json::Bool(false)),
            Some(b'"') => self.string().map(Json::Str),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.eat("]") {
                    return Ok(Json::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    self.space();
                    if self.eat("]") {
                        return Ok(Json::Array(items));
                    }
                    if !self.eat(",") {
                        return Err(bad(self.at));
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                self.space();
                if self.eat("}") {
                    return Ok(Json::Object(fields));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    self.space();
                    if !self.eat(":") {
                        return Err(bad(self.at));
                    }
                    fields.push((key, self.value(depth + 1)?));
                    self.space();
                    if self.eat("}") {
                        return Ok(Json::Object(fields));
                    }
                    if !self.eat(",") {
                        return Err(bad(self.at));
                    }
                }
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let start = self.at;
                while self
                    .text
                    .get(self.at)
                    .is_some_and(|c| c.is_ascii_digit() || b"-+.eE".contains(c))
                {
                    self.at += 1;
                }
                Ok(Json::Number(
                    String::from_utf8_lossy(&self.text[start..self.at]).into_owned(),
                ))
            }
            _ => Err(bad(self.at)),
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u32::from_str_radix(d, 16).ok())
            .ok_or("bad \\u escape")?;
        self.at += 4;
        Ok(digits)
    }

    fn string(&mut self) -> Result<String, String> {
        if !self.eat("\"") {
            return Err(format!("a string expected at byte {}", self.at));
        }
        let mut out = Vec::new();
        loop {
            let Some(&c) = self.text.get(self.at) else {
                return Err("an unterminated string".to_owned());
            };
            self.at += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| "not UTF-8".to_owned()),
                b'\\' => {
                    let Some(&e) = self.text.get(self.at) else {
                        return Err("an unterminated string".to_owned());
                    };
                    self.at += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut code = self.hex4()?;
                            if (0xD800..0xDC00).contains(&code) && self.eat("\\u") {
                                let low = self.hex4()?;
                                code =
                                    0x10000 + ((code - 0xD800) << 10) + (low.wrapping_sub(0xDC00));
                            }
                            char::from_u32(code).unwrap_or('\u{fffd}')
                        }
                        _ => return Err("a bad escape".to_owned()),
                    };
                    let mut buf = [0; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c => out.push(c),
            }
        }
    }
}

fn parse(text: &str) -> Result<Json, String> {
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
    };
    let value = parser.value(0)?;
    parser.space();
    if parser.at != text.len() {
        return Err(format!("bad JSON at byte {}", parser.at));
    }
    Ok(value)
}

// ----- the request ----------------------------------------------------------------------------

/// An argument of `run` as JSON: an integer, a boolean, else a string.
fn argument(text: &str) -> Json {
    match text {
        "#t" => Json::Bool(true),
        "#f" => Json::Bool(false),
        _ if text.parse::<i64>().is_ok() => Json::Number(text.to_owned()),
        _ => Json::Str(text.to_owned()),
    }
}

/// A whole number from 1.
fn position(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|n| *n >= 1)
}

/// `FILE`, `FILE:LINE` or `FILE:LINE:COLUMN` (a trailing `:`, as grep and compilers write
/// it, is dropped): the file and where in it. A file whose own name ends so is taken whole
/// when it `exists`.
fn location(arg: &str, exists: impl Fn(&str) -> bool) -> (String, Option<u64>, Option<u64>) {
    if exists(arg) {
        return (arg.to_owned(), None, None);
    }
    let text = arg.strip_suffix(':').unwrap_or(arg);
    if let Some((rest, last)) = text.rsplit_once(':') {
        if let Some(last) = position(last) {
            if let Some((file, line)) = rest.rsplit_once(':') {
                if let (Some(line), false) = (position(line), file.is_empty()) {
                    return (file.to_owned(), Some(line), Some(last));
                }
            }
            if !rest.is_empty() {
                return (rest.to_owned(), Some(last), None);
            }
        }
    }
    (arg.to_owned(), None, None)
}

/// `open`'s parameters: `[+LINE[:COL]] FILE[:LINE[:COL]]`, the file relative to `cwd`
/// (which is sent: edom resolves it) unless absolute. After `+LINE` the file is taken as
/// it is written, as emacsclient and edom-edit take it.
fn open_params(args: &[String], cwd: &Path) -> Result<Json, String> {
    let (at, file) = match args {
        [file] => (None, file),
        [plus, file] if plus.starts_with('+') => (Some(&plus[1..]), file),
        _ => return Err("open takes one file: FILE[:LINE[:COL]] or +LINE[:COL] FILE".to_owned()),
    };
    let (path, line, column) = match at {
        Some(at) => {
            let (line, column) = match at.split_once(':') {
                Some((line, column)) => (line, Some(column)),
                None => (at, None),
            };
            let line = position(line).ok_or_else(|| format!("not a line: +{at}"))?;
            let column = match column {
                Some(c) => Some(position(c).ok_or_else(|| format!("not a column: +{at}"))?),
                None => None,
            };
            (file.clone(), Some(line), column)
        }
        None => location(file, |p| cwd.join(p).exists()),
    };
    let cwd = cwd
        .to_str()
        .ok_or_else(|| format!("the working directory is not UTF-8: {}", cwd.display()))?;
    let mut fields = vec![
        ("path".to_owned(), Json::Str(path)),
        ("cwd".to_owned(), Json::Str(cwd.to_owned())),
    ];
    if let Some(line) = line {
        fields.push(("line".to_owned(), Json::Number(line.to_string())));
    }
    if let Some(column) = column {
        fields.push(("column".to_owned(), Json::Number(column.to_string())));
    }
    Ok(Json::Object(fields))
}

fn params(method: &str, args: &[String]) -> Result<Json, String> {
    let one = |what: &str| -> Result<String, String> {
        match args {
            [one] => Ok(one.clone()),
            _ => Err(format!("{method} takes one argument, {what}")),
        }
    };
    let field = |key: &str, value: Json| Json::Object(vec![(key.to_owned(), value)]);
    Ok(match method {
        "version" if args.is_empty() => Json::Object(Vec::new()),
        "version" => return Err("version takes no argument".to_owned()),
        "eval" => field("code", Json::Str(one("the code")?)),
        "watch" if args.is_empty() => Json::Object(Vec::new()),
        "watch" => field(
            "events",
            Json::Array(args.iter().map(|a| Json::Str(a.clone())).collect()),
        ),
        "keys" => field("keys", Json::Str(one("the keys")?)),
        "open" => {
            let cwd = std::env::current_dir().map_err(|e| format!("no working directory: {e}"))?;
            open_params(args, &cwd)?
        }
        "run" => {
            let (command, rest) = args.split_first().ok_or("run takes a command")?;
            Json::Object(vec![
                ("command".to_owned(), Json::Str(command.clone())),
                (
                    "args".to_owned(),
                    Json::Array(rest.iter().map(|a| argument(a)).collect()),
                ),
            ])
        }
        "query" => {
            let (name, rest) = args.split_first().ok_or("query takes a name")?;
            let mut fields = vec![("name".to_owned(), Json::Str(name.clone()))];
            for pair in rest {
                let (key, value) = pair
                    .split_once('=')
                    .ok_or_else(|| format!("{pair}: query's arguments are KEY=VALUE"))?;
                fields.push((key.to_owned(), Json::Str(value.to_owned())));
            }
            Json::Object(fields)
        }
        other => {
            return Err(format!(
                "no method {other}: open, run, keys, version, eval, query or watch"
            ))
        }
    })
}

/// The directory to find the socket and the token in, checked to be this user's own.
fn private_dir(given: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = given
        .or_else(|| std::env::var_os("EDOM_CTL_DIR").map(PathBuf::from))
        .unwrap_or_else(|| std::env::temp_dir().join("edom-ctl"));
    let meta = std::fs::symlink_metadata(&dir).map_err(|e| {
        format!(
            "{}: {e} (is edom running, with (remote-control-mode 1)?)",
            dir.display()
        )
    })?;
    // The token a plain file of this user's, not a link, that nobody else may read (R109).
    let token = std::fs::symlink_metadata(dir.join("ctl.token"))
        .ok()
        .filter(|token| token.is_file() && token.mode() & 0o077 == 0);
    let uid = token.as_ref().map(MetadataExt::uid);
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 || uid != Some(meta.uid()) {
        return Err(format!(
            "{} is not edom's private directory (a directory of yours that nobody else may \
             enter, with the token in it)",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Send one request and return its answer; with `events`, then print every event line
/// that follows until the connection ends.
fn send(dir: &Path, method: &str, params: Json) -> Result<Json, String> {
    send_then(dir, method, params, false)
}

fn send_then(dir: &Path, method: &str, params: Json, events: bool) -> Result<Json, String> {
    let token = std::fs::read_to_string(dir.join("ctl.token"))
        .map_err(|e| format!("cannot read the token: {e}"))?;
    let request = Json::Object(vec![
        ("id".to_owned(), Json::Number("1".to_owned())),
        ("api".to_owned(), Json::Number(API.to_string())),
        ("token".to_owned(), Json::Str(token.trim().to_owned())),
        ("method".to_owned(), Json::Str(method.to_owned())),
        ("params".to_owned(), params),
    ]);
    let socket = dir.join("ctl.sock");
    let mut stream = UnixStream::connect(&socket)
        .map_err(|e| format!("cannot reach edom at {}: {e}", socket.display()))?;
    stream
        .write_all(format!("{request}\n").as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| format!("cannot write to edom: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut answer = String::new();
    reader
        .read_line(&mut answer)
        .map_err(|e| format!("no answer from edom: {e}"))?;
    if answer.trim().is_empty() {
        return Err("edom closed the connection".to_owned());
    }
    let answer = parse(answer.trim())?;
    if events && answer.get("ok") == Some(&Json::Bool(true)) {
        let mut out = std::io::stdout();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    }
    Ok(answer)
}

/// What to print for a result.
fn shown(method: &str, result: &Json) -> String {
    match method {
        "eval" => {
            let output = result.get("output").and_then(Json::as_str).unwrap_or("");
            let value = result.get("value").and_then(Json::as_str).unwrap_or("");
            format!("{output}{value}")
        }
        "watch" | "open" => String::new(),
        "run" | "keys" => result
            .get("message")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned(),
        _ => result.to_string(),
    }
}

enum Failure {
    Usage(String),
    Refused(String),
}

fn run(args: Vec<String>) -> Result<(), Failure> {
    let mut json = false;
    let mut dir = None;
    let mut rest = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if rest.is_empty() => json = true,
            "--dir" if rest.is_empty() => {
                dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    Failure::Usage("--dir takes a directory".to_owned())
                })?));
            }
            _ => rest.push(arg),
        }
    }
    let (method, args) = rest
        .split_first()
        .ok_or_else(|| Failure::Usage("no method given".to_owned()))?;
    let params = params(method, args).map_err(Failure::Usage)?;
    let dir = private_dir(dir).map_err(Failure::Usage)?;
    let answer = match method.as_str() {
        "watch" => send_then(&dir, "subscribe", params, true),
        _ => send(&dir, method, params),
    }
    .map_err(Failure::Usage)?;
    if json {
        println!("{answer}");
    }
    if answer.get("ok") == Some(&Json::Bool(true)) {
        if !json {
            let text = shown(method, answer.get("result").unwrap_or(&Json::Null));
            if !text.is_empty() {
                println!("{text}");
            }
        }
        return Ok(());
    }
    let error = answer.get("error");
    let kind = error
        .and_then(|e| e.get("kind"))
        .and_then(Json::as_str)
        .unwrap_or("error");
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Json::as_str)
        .unwrap_or("refused");
    Err(Failure::Refused(format!("{kind}: {message}")))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Refused(message)) => {
            eprintln!("edom-ctl: {message}");
            ExitCode::from(1)
        }
        Err(Failure::Usage(message)) => {
            eprintln!("edom-ctl: {message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: platform/remote-control#R76
    #[test]
    fn answers_parse_and_print_back() {
        let text =
            r#"{"id":1,"ok":true,"result":{"value":"\"a\nb\" é","n":[1,-2.5e3,null,false]}}"#;
        let json = parse(text).unwrap();
        assert_eq!(
            json.get("result").unwrap().get("value"),
            Some(&Json::Str("\"a\nb\" \u{e9}".to_owned()))
        );
        assert_eq!(parse(&json.to_string()).unwrap(), json);
        assert!(parse("{\"a\":").is_err());
        assert!(parse("[1] x").is_err());
    }

    // spec: platform/remote-control#R76
    #[test]
    fn arguments_and_params() {
        assert_eq!(argument("12"), Json::Number("12".to_owned()));
        assert_eq!(argument("#t"), Json::Bool(true));
        assert_eq!(argument("x y"), Json::Str("x y".to_owned()));
        assert_eq!(
            params(
                "query",
                &["buffer".to_owned(), "buffer=*scratch*".to_owned()]
            )
            .unwrap()
            .to_string(),
            r#"{"name":"buffer","buffer":"*scratch*"}"#
        );
        assert!(params("eval", &[]).is_err());
        assert!(params("frob", &[]).is_err());
    }

    // spec: platform/remote-control#R76
    #[test]
    fn open_takes_a_file_a_line_and_a_column() {
        let loc = |arg: &str| location(arg, |_| false);
        assert_eq!(loc("a.rs"), ("a.rs".to_owned(), None, None));
        assert_eq!(loc("a.rs:12"), ("a.rs".to_owned(), Some(12), None));
        assert_eq!(
            loc("/x/a.rs:12:5"),
            ("/x/a.rs".to_owned(), Some(12), Some(5))
        );
        assert_eq!(loc("a.rs:12:5:"), ("a.rs".to_owned(), Some(12), Some(5)));
        // Not numbers, or 0: part of the name.
        assert_eq!(loc("a:b"), ("a:b".to_owned(), None, None));
        assert_eq!(loc("a.rs:0"), ("a.rs:0".to_owned(), None, None));
        assert_eq!(loc(":12"), (":12".to_owned(), None, None));
        // A file whose name ends in :N is itself when it is there.
        assert_eq!(
            location("notes:3", |p| p == "notes:3"),
            ("notes:3".to_owned(), None, None)
        );
        let cwd = Path::new("/work");
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            open_params(&args(&["src/a.rs:3:2"]), cwd)
                .unwrap()
                .to_string(),
            r#"{"path":"src/a.rs","cwd":"/work","line":3,"column":2}"#
        );
        assert_eq!(
            open_params(&args(&["+7", "b:1"]), cwd).unwrap().to_string(),
            r#"{"path":"b:1","cwd":"/work","line":7}"#
        );
        assert_eq!(
            open_params(&args(&["+7:4", "/abs/c"]), cwd)
                .unwrap()
                .to_string(),
            r#"{"path":"/abs/c","cwd":"/work","line":7,"column":4}"#
        );
        assert!(open_params(&args(&["+x", "c"]), cwd).is_err());
        assert!(open_params(&args(&["a", "b"]), cwd).is_err());
        assert!(open_params(&args(&[]), cwd).is_err());
    }
}
