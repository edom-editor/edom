//! End-to-end tests of web pages in the window: the shell binary is started with a test
//! script (`shell/src/script.rs`), loads pages from a listener on 127.0.0.1 and reports
//! what it sees.
//!
//! These open a window and need the window server, so they are ignored by default and are
//! not part of `just check`. Run them with `just test-web`. `EDOM_WEB_SHELL` names another
//! build of the shell to run instead of this one's, such as the binary of a signed bundle
//! (`just test-web-app`, which checks the hardened runtime, P-19). The window is never
//! shown and the shell is watched to be sure (`support`, WV-0058), except in the one test
//! that posts real key presses, which shows it and takes the keyboard for about a second.

#![cfg(target_os = "macos")]

use crate::support;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

/// Serves the fixtures in `shell/tests/web/` and a few generated pages on a port of its
/// own until the test process ends.
struct Server {
    base: String,
}

fn fixtures() -> PathBuf {
    edom_test_support::manifest_dir!().join("tests/web")
}

/// A page with `paragraphs` paragraphs, each with a link, and a script that keeps the
/// page's own thread busy while it loads.
fn heavy_page(paragraphs: usize, ticking: bool) -> String {
    let mut page = String::from(
        "<!doctype html><html><head><meta charset=utf-8><title>Heavy</title></head><body>\
         <h1>A heavy page</h1>\n",
    );
    for i in 0..paragraphs {
        page.push_str(&format!(
            "<p>Paragraph {i} of a long page, with <a href=\"two.html?p={i}\">link {i}</a> \
             and enough words to make a line of text that wraps in a narrow window.</p>\n"
        ));
        if i % 500 == 499 {
            // Scripts in the middle of the document: the parser stops for each.
            page.push_str(
                "<script>{ let x = 0; for (let i = 0; i < 3e6; i++) x += Math.sqrt(i); \
                 document.body.dataset.work = x; }</script>\n",
            );
        }
    }
    if ticking {
        // One small element that changes twenty times a second, in a large page.
        page.push_str(
            "<p id=tick>0</p><script>setInterval(() => { \
             document.getElementById('tick').textContent = 'tick ' + Date.now(); }, 50);</script>\n",
        );
    }
    page.push_str("<p id=end>The end of the heavy page.</p></body></html>\n");
    page
}

/// The frame of `tp-top.html`, or a page of its own: it sets a cookie by script (the
/// server set one by its header), keeps `localStorage` and opens IndexedDB, asks
/// `document.hasStorageAccess()`, and says what it saw (with the cookies its request
/// carried, `sent`) to its parent, or in its title when it is the top page.
/// The context `tp-frame.html` is loaded in, from its query: `3` as another site's frame,
/// `1` as a page of its own. The cookies it sets are named for it, so that what one
/// context set is told apart in the other.
fn probe_context(query: &str) -> &'static str {
    if query == "ctx=3" {
        "3"
    } else {
        "1"
    }
}

fn third_party_probe(sent: &str, context: &str) -> String {
    format!(
        "<!doctype html><title>probe</title><script>\n\
         (async () => {{\n\
           const r = {{ sent: {sent:?} }};\n\
           try {{ document.cookie = 'js{context}=1; max-age=3600; path=/; SameSite=None'; r.js = document.cookie; }}\n\
           catch (e) {{ r.js = 'error ' + e.name; }}\n\
           try {{ r.seen = localStorage.getItem('k3'); localStorage.setItem('k{context}', 'v'); r.ls = localStorage.getItem('k{context}'); }}\n\
           catch (e) {{ r.ls = 'error ' + e.name; }}\n\
           try {{ await new Promise((ok, no) => {{ const q = indexedDB.open('probe');\n\
             q.onsuccess = ok; q.onerror = () => no(q.error); }}); r.idb = 'open'; }}\n\
           catch (e) {{ r.idb = 'error ' + (e && e.name); }}\n\
           try {{ r.access = document.hasStorageAccess ? String(await document.hasStorageAccess()) : 'none'; }}\n\
           catch (e) {{ r.access = 'error ' + e.name; }}\n\
           const text = 'cookies [' + r.js + '] sent [' + r.sent + '] ls ' + r.ls + ' idb ' + r.idb\n\
             + ' access ' + r.access + ' frame storage seen ' + r.seen;\n\
           if (parent !== window) parent.postMessage(text, '*'); else document.title = 'first ' + text;\n\
         }})();\n\
         </script>"
    )
}

/// A valid PDF of `pages` US Letter pages, each with a line of text, made here so that no
/// file or library is needed.
fn tiny_pdf(pages: usize) -> Vec<u8> {
    let mut objects: Vec<String> = Vec::new();
    // 1: catalog, 2: page tree, 3: font, then a page and its content for each page.
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {pages} >>",
        kids.join(" ")
    ));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned());
    for i in 0..pages {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * i
        ));
        let text = format!(
            "BT /F1 24 Tf 72 700 Td (Page {} of a test PDF) Tj ET",
            i + 1
        );
        objects.push(format!(
            "<< /Length {} >>\nstream\n{text}\nendstream",
            text.len()
        ));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A valid two-page PDF with known text, a few lines a page in two paragraphs each (the
/// second's first line indented), made here.
fn text_pdf() -> Vec<u8> {
    let pages: [&[(u32, u32, &str)]; 2] = [
        &[
            (72, 700, "Alpha beta gamma delta."),
            (72, 686, "Epsilon zeta eta theta."),
            (90, 660, "Second paragraph starts here"),
            (72, 646, "and ends on this line."),
        ],
        &[
            (72, 700, "The second page has text."),
            (90, 660, "Another paragraph at last."),
        ],
    ];
    pdf_of(&pages)
}

/// A valid PDF of these pages, each a list of lines of text at (x, y).
fn pdf_of(pages: &[&[(u32, u32, &str)]]) -> Vec<u8> {
    let mut objects: Vec<String> = Vec::new();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_owned());
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        pages.len()
    ));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned());
    for (i, lines) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * i
        ));
        let text: String = lines
            .iter()
            .map(|(x, y, line)| format!("BT /F1 12 Tf {x} {y} Td ({line}) Tj ET\n"))
            .collect();
        objects.push(format!(
            "<< /Length {} >>\nstream\n{text}endstream",
            text.len()
        ));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn respond(mut stream: TcpStream) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    });
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() {
        return;
    }
    // The headers, for `headers.html`.
    let mut headers = Vec::new();
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
        headers.push(line.trim().to_ascii_lowercase());
        line.clear();
    }
    let target = request.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let name = path.trim_start_matches('/');
    let (status, kind, body): (&str, &str, Vec<u8>) = if name == "heavy.html" {
        let (count, ticking) = match query.split_once('&') {
            Some((count, _)) => (count, true),
            None => (query, false),
        };
        let paragraphs = count
            .strip_prefix("n=")
            .and_then(|n| n.parse().ok())
            .unwrap_or(5000);
        (
            "200 OK",
            "text/html; charset=utf-8",
            heavy_page(paragraphs, ticking).into_bytes(),
        )
    } else if name == "doc.pdf" {
        ("200 OK", "application/pdf", tiny_pdf(3))
    } else if name == "notes.txt" {
        // Sent as an attachment (WV-0053).
        ("200 OK", "text/plain", b"downloaded notes\n".to_vec())
    } else if name == "paper.pdf" {
        ("200 OK", "application/pdf", text_pdf())
    } else if name == "slow.html" {
        std::thread::sleep(Duration::from_millis(1500));
        (
            "200 OK",
            "text/html",
            b"<title>Slow</title><p>slow page</p>".to_vec(),
        )
    } else if name == "headers.html" {
        // What the view asked about caching, and how many times this page was asked for.
        static LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let load = LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let header = |name: &str| {
            headers
                .iter()
                .find_map(|h| h.strip_prefix(&format!("{name}:")))
                .map_or("none".to_owned(), |v| v.trim().to_owned())
        };
        (
            "200 OK",
            "text/html; charset=utf-8",
            format!(
                "<!doctype html><title>Fixture headers</title><p>load {load} cache-control {} pragma {} \
                 end</p>",
                header("cache-control"),
                header("pragma")
            )
            .into_bytes(),
        )
    } else if name == "tp-top.html" {
        // A page of 127.0.0.1 with a frame of another site, localhost on the same port,
        // which reports what it could keep (spec/web/browser-security.md#R25).
        (
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><title>Fixture third</title><p>A page with a frame of another site.</p>\
              <script>addEventListener('message', e => { document.title = 'third ' + e.data; });\
              const f = document.createElement('iframe');\
              f.src = 'http://localhost:' + location.port + '/tp-frame.html?ctx=3';\
              document.body.appendChild(f);</script>"
                .to_vec(),
        )
    } else if name == "tp-frame.html" {
        let sent = headers
            .iter()
            .find_map(|h| h.strip_prefix("cookie:"))
            .map_or(String::new(), |v| v.trim().to_owned());
        (
            "200 OK",
            "text/html; charset=utf-8",
            third_party_probe(&sent, probe_context(query)).into_bytes(),
        )
    } else if name == "fetch-meta.html" {
        // What a navigation's request carried: who WebKit says started it, the cookies
        // and the referrer (spec/web/browser-security.md#R100).
        let header = |name: &str| {
            headers
                .iter()
                .find_map(|h| h.strip_prefix(&format!("{name}:")))
                .map_or("none".to_owned(), |v| v.trim().to_owned())
        };
        (
            "200 OK",
            "text/html; charset=utf-8",
            format!(
                "<!doctype html><title>Fixture meta {query} site {} cookies [{}] referer {}</title>\
                 <p>meta</p>",
                header("sec-fetch-site"),
                header("cookie"),
                header("referer")
            )
            .into_bytes(),
        )
    } else if name == "set-cookies.html" {
        (
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><title>Fixture cookies</title><p>cookies set</p>".to_vec(),
        )
    } else if name == "link-to-other-site.html" {
        // A page of 127.0.0.1 whose one link, as large as the page, goes to localhost, another
        // site on the same port.
        (
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><title>Fixture link</title>\
              <style>body{margin:0}a{display:block;width:100vw;height:100vh}</style>\
              <a id=l>the link</a><script>document.getElementById('l').href = \
              'http://localhost:' + location.port + '/fetch-meta.html' + location.search;</script>"
                .to_vec(),
        )
    } else if name.contains("..") || name.contains('/') {
        ("404 Not Found", "text/plain", b"no".to_vec())
    } else {
        match std::fs::read(fixtures().join(name)) {
            Ok(body) => ("200 OK", "text/html; charset=utf-8", body),
            Err(_) => ("404 Not Found", "text/plain", b"not found".to_vec()),
        }
    };
    let disposition = if name == "notes.txt" {
        "Content-Disposition: attachment; filename=\"notes.txt\"\r\n"
    } else if name == "set-cookies.html" {
        "Set-Cookie: strict=1; Max-Age=3600; Path=/; SameSite=Strict\r\n\
         Set-Cookie: lax=1; Max-Age=3600; Path=/; SameSite=Lax\r\n"
    } else if name == "tp-frame.html" {
        // A cookie set by the server too, for every context.
        match probe_context(query) {
            "3" => "Set-Cookie: srv3=1; Max-Age=3600; Path=/; SameSite=None\r\n",
            _ => "Set-Cookie: srv1=1; Max-Age=3600; Path=/; SameSite=None\r\n",
        }
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         {disposition}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port on the loopback");
        let port = listener.local_addr().expect("an address").port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || respond(stream));
            }
        });
        Server {
            base: format!("http://127.0.0.1:{port}"),
        }
    }
}

/// The example keys the scripts use, bound as an init file binds them (decision 0035): a
/// scripted run loads no init file.
const EXAMPLE_KEYS: &str = "\
    bind global s-h workspace-left\n\
    bind global s-l workspace-right\n\
    bind global s-j next-buffer\n\
    bind global s-k previous-buffer\n\
    bind global s-L workspace-new\n\
    bind global s-H workspace-new-left\n\
    bind web/insert s-h workspace-left\n\
    bind web/insert s-l workspace-right\n\
    bind web/insert s-j next-buffer\n\
    bind web/insert s-k previous-buffer\n\
    bind evil-motion M-h evil-window-left\n\
    bind evil-motion M-j evil-window-down\n\
    bind evil-motion M-k evil-window-up\n\
    bind evil-motion M-l evil-window-right\n\
    bind web/insert M-h windmove-left\n\
    bind web/insert M-l windmove-right\n\
";

/// A directory for what a test writes: pictures, outlines, recordings.
fn out_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("web")
        .join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a directory for the test's files");
    dir
}

/// Run the shell with `script` (in which `{base}` is the server, `{host}` its address
/// without the scheme and `{out}` the test's directory) and return what it printed. Panics, with the output, if a step failed.
fn run(test: &str, extra: &[&str], script: &str) -> String {
    run_in(&out_dir(test), true, extra, script)
}

/// [`run`] in the directory `out`, which is left as it is, and with `ephemeral` false
/// without `--web-ephemeral`: the profiles' cookies are kept where `extra` says.
fn run_in(out: &Path, ephemeral: bool, extra: &[&str], script: &str) -> String {
    run_in_env(out, ephemeral, extra, script, &[])
}

/// [`run_in`] with these variables in the shell's environment.
fn run_in_env(
    out: &Path,
    ephemeral: bool,
    extra: &[&str],
    script: &str,
    env: &[(&str, &Path)],
) -> String {
    run_in_env_full(out, ephemeral, extra, script, env).0
}

/// [`run_in_env`], with what the shell wrote to standard error as well.
fn run_in_env_full(
    out: &Path,
    ephemeral: bool,
    extra: &[&str],
    script: &str,
    env: &[(&str, &Path)],
) -> (String, String) {
    let server = Server::start();
    let out = out.to_owned();
    let script = format!("{EXAMPLE_KEYS}{script}");
    let script = script
        .replace("{host}", server.base.trim_start_matches("http://"))
        .replace("{base}", &server.base)
        .replace("{port}", server.base.rsplit(':').next().unwrap_or_default())
        .replace("{out}", &out.display().to_string());
    let file = out.join("script.txt");
    std::fs::write(&file, script).expect("the script is written");
    // `--lisp` among the extra arguments is for this function, not for the shell: the
    // Lisp runtime is started, from this checkout. So is `--visible`: the window is
    // shown, for the one test that posts real key presses.
    let lisp = extra.contains(&"--lisp");
    let visible = extra.contains(&"--visible");
    let extra: Vec<&str> = extra
        .iter()
        .copied()
        .filter(|arg| *arg != "--lisp" && *arg != "--visible")
        .collect();
    let program = std::env::var_os("EDOM_WEB_SHELL")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_edom-shell")));
    let mut command = Command::new(program);
    if lisp {
        command.env("EDOM_ROOT", edom_test_support::repo_root!());
    } else {
        command.arg("--no-lisp");
    }
    if ephemeral {
        command.arg("--web-ephemeral");
    }
    for (name, value) in env {
        command.env(name, value);
    }
    // Outside the checkout, whose .envrc would have edom ask whether to trust it
    // (SEC-0003) before anything the script waits for.
    command
        .current_dir(std::env::temp_dir())
        // The steps answer what only the owner answers: uploads, downloads, extensions
        // (grants-trust R47).
        .args(["--no-activate", "--script-answers", "--script"])
        .arg(&file)
        .args(extra);
    let output: Output = if visible {
        command.output().expect("the shell starts")
    } else {
        support::output(&mut command)
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the script failed ({}).\n--- stdout\n{stdout}\n--- stderr\n{stderr}\n--- files in {}",
        output.status,
        out.display()
    );
    assert!(stdout.contains("script: done") || stdout.contains("script: quit"));
    (stdout, stderr.into_owned())
}

/// The line of `output` that starts with `script: <prefix>`, after the prefix.
fn line<'a>(output: &'a str, prefix: &str) -> &'a str {
    let start = format!("script: {prefix}");
    output
        .lines()
        .find_map(|line| line.strip_prefix(&start))
        .unwrap_or_else(|| panic!("no line {start:?} in\n{output}"))
        .trim()
}

/// The watch that keeps the windowed tests invisible can see a window on the screen: the
/// window server's own (the menu bar), which is always there; and the Dock is an
/// application that is not active. Opens no window.
// spec: shell/app#R57
#[test]
#[ignore = "asks the window server; run with `just test-web`"]
fn the_invisibility_watch_sees_windows_on_the_screen() {
    let pgrep = Command::new("/usr/bin/pgrep")
        .args(["-x", "WindowServer"])
        .output()
        .expect("pgrep runs");
    let pid: i32 = String::from_utf8_lossy(&pgrep.stdout)
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
        .expect("the window server runs");
    let windows = edom_webview::windows_of_process(pid);
    assert!(windows.iter().any(|window| window.onscreen), "{windows:?}");
    let dock = Command::new("/usr/bin/pgrep")
        .args(["-x", "Dock"])
        .output()
        .expect("pgrep runs");
    let dock: i32 = String::from_utf8_lossy(&dock.stdout)
        .lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
        .expect("the Dock runs");
    let state = edom_webview::application_state(dock).expect("the Dock is an application");
    assert!(!state.active, "{state:?}");
}

// spec: web/browser#R19, web/browser#R20, web/browser#R21, web/browser#R22, web/browser#R23
// spec: web/browser#R24, web/browser#R25, web/browser#R26, web/browser#R27, web/browser#R28
// spec: web/browser#R29
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_loads_in_the_web_view_and_is_mirrored() {
    let output = run(
        "load",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         expect url /index.html\n\
         expect state normal\n\
         expect focus host\n\
         # Text from the source, inline wrappers flattened, and text a script added later.\n\
         wait text This paragraph is in the source of the page, with an inline wrapper.\n\
         wait text This text arrived after the page loaded.\n\
         expect text A div with inline content only.\n\
         expect notext Revealed by a class change.\n\
         expect history 1\n\
         print describe j\n\
         print describe H\n\
         print stats\n\
         dump {out}/mirror.txt\n\
         snapshot {out}/page.png\n\
         frame {out}/frame.bmp\n\
         quit\n",
    );
    println!("{output}");
    assert!(line(&output, "describe j:").contains("web-scroll-down"));
    assert!(line(&output, "describe j:").contains("xwidget-webkit-mode-map, normal state"));
    assert!(line(&output, "describe H:").contains("browse-back"));
    let mirror = std::fs::read_to_string(out_dir_of("load").join("mirror.txt")).unwrap();
    assert!(mirror.contains("<h1>"), "{mirror}");
    assert!(
        mirror.contains("<a id=\"to-two\" href=\"http://127.0.0.1:"),
        "{mirror}"
    );
    assert!(mirror.contains("<button id=\"add\""), "{mirror}");
    assert!(mirror.contains("<nav aria-label=\"Pages\">"), "{mirror}");
    assert!(!mirror.contains("not mirrored"), "{mirror}");
    let picture = std::fs::metadata(out_dir_of("load").join("page.png")).unwrap();
    assert!(
        picture.len() > 5_000,
        "the picture is {} bytes",
        picture.len()
    );
}

/// The pixels of a 24-bit BMP file as the `frame` step writes it, `0x00RRGGBB` from the
/// top-left.
fn read_bmp(path: &Path) -> (u32, u32, Vec<u32>) {
    let bytes = std::fs::read(path).unwrap();
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let (width, height) = (word(18), word(22));
    let row = (width as usize * 3).div_ceil(4) * 4;
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in (0..height as usize).rev() {
        for x in 0..width as usize {
            let p = &bytes[54 + y * row + x * 3..][..3];
            pixels.push(u32::from(p[2]) << 16 | u32::from(p[1]) << 8 | u32::from(p[0]));
        }
    }
    (width, height, pixels)
}

/// A film of a page shows the page: the engine leaves the web view's box to the view, and
/// the film pastes the view's own picture there.
// spec: shell/film#R1, shell/film#R3, shell/film#R9
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_film_shows_the_page_in_the_box_the_engine_leaves_to_the_web_view() {
    let out = out_dir_of("film");
    let output = run(
        "film",
        &[],
        "size 640 480\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         wait placed\n\
         film {out}/film 20\n\
         sleep 1500\n\
         frame {out}/engine.bmp\n\
         print views\n\
         quit\n",
    );
    println!("{output}");
    assert!(line(&output, "ok   film").contains("written"), "{output}");
    let manifest = std::fs::read_to_string(out.join("film/frames.ffconcat")).unwrap();
    let last = manifest
        .lines()
        .last()
        .and_then(|l| l.strip_prefix("file '"))
        .and_then(|l| l.strip_suffix('\''))
        .expect("a frame");
    let filmed = edom_shell::film::read_png(&out.join("film").join(last)).unwrap();
    let (width, height, drawn) = read_bmp(&out.join("engine.bmp"));
    assert_eq!((filmed.width, filmed.height), (width, height));
    // The window is 640 by 480 points at the screen's scale.
    assert!(width >= 640 && height >= 480, "{width}x{height}");
    let differ = filmed
        .pixels
        .iter()
        .zip(&drawn)
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        differ > 2_000,
        "the page's picture is pasted where the engine drew nothing: {differ} pixels differ"
    );
    let colours: std::collections::HashSet<u32> = filmed.pixels.iter().copied().collect();
    assert!(colours.len() > 20, "the page's text is in the frame");
    assert!(
        !out.join("film/.pages").exists(),
        "the web views' pictures are removed"
    );
}

fn out_dir_of(test: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("web")
        .join(test)
}

// spec: web/browser#R5, web/browser#R6
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn history_reload_stop_and_buffers_follow_the_web_view() {
    let output = run(
        "navigation",
        &[],
        "expect buffers 1\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         expect buffers 2\n\
         expect views 1\n\
         wait shown 1\n\
         # Another URL in a page replaces the page: same buffer, same view, one more entry.\n\
         command browse-url {base}/two.html\n\
         wait title Fixture two\n\
         wait loaded\n\
         expect buffers 2\n\
         expect views 1\n\
         expect history 2\n\
         expect index 1\n\
         key H\n\
         wait title Fixture one\n\
         wait loaded\n\
         expect index 0\n\
         expect history 2\n\
         wait text This text arrived after the page loaded.\n\
         key L\n\
         wait title Fixture two\n\
         wait index 1\n\
         wait text Nothing moves here.\n\
         key R\n\
         wait message Loaded\n\
         expect history 2\n\
         print describe R\n\
         # A page that takes a while, stopped while it loads: what was shown stays.\n\
         command browse-url {base}/slow.html\n\
         sleep 200\n\
         expect title Fixture two\n\
         print url\n\
         command browse-stop\n\
         wait loaded\n\
         sleep 1700\n\
         expect title Fixture two\n\
         expect history 2\n\
         # Another workspace shows another buffer: the view is hidden, and shown again.\n\
         key s-L\n\
         wait shown 0\n\
         expect views 1\n\
         key s-h\n\
         wait shown 1\n\
         expect title Fixture two\n\
         # Killing the buffer destroys the view.\n\
         command kill-current-buffer\n\
         wait views 0\n\
         # What is left: the first buffer, and the scratch buffer of the workspace made\n\
         # above, which stays until it is closed.\n\
         expect buffers 2\n\
         quit\n",
    );
    assert!(line(&output, "describe R:").contains("browse-reload"));
    assert!(line(&output, "describe R:").contains("effect: external"));
}

// spec: web/browser#R59
// spec: web/browser#R170
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn the_keyboard_goes_to_the_page_in_insert_state_and_comes_back() {
    let output = run(
        "keys",
        &[],
        "command browse-url {base}/form.html\n\
         wait title Fixture form\n\
         wait loaded\n\
         wait text Query\n\
         expect state normal\n\
         expect focus host\n\
         print describe i\n\
         # `g i` puts the page's focus in its first field; the page reports that and gets\n\
         # the keyboard.\n\
         key g i\n\
         wait state insert\n\
         wait focus web\n\
         print describe a\n\
         print describe ESC\n\
         print describe s-l\n\
         type hello\n\
         wait text You typed: hello\n\
         # ESC gives edom the keys back; the page keeps the system's focus, so what it\n\
         # shows over itself stays open (WV-0062).\n\
         key ESC\n\
         wait state normal\n\
         wait keys edom\n\
         expect focus web\n\
         # In normal state the same key is edom's.\n\
         print describe a\n\
         # `i` hands the keyboard over without asking the page for anything.\n\
         key i\n\
         wait state insert\n\
         wait keys page\n\
         wait focus web\n\
         key ESC\n\
         wait state normal\n\
         wait keys edom\n\
         # Another page takes the focus from the one that kept it.\n\
         command browse-url-new-buffer {base}/two.html\n\
         wait title Fixture two\n\
         wait focus host\n\
         command switch-to-buffer Fixture form\n\
         wait title Fixture form\n\
         # What is typed into a password field is not mirrored.\n\
         expect notext hunter2\n\
         dump {out}/mirror.txt\n\
         # A page that focuses its own field while it loads does not take the keyboard.\n\
         command browse-url {base}/autofocus.html\n\
         wait title Fixture autofocus\n\
         wait text Text below the field.\n\
         sleep 400\n\
         expect state normal\n\
         print describe j\n\
         quit\n",
    );
    let lines: Vec<&str> = output
        .lines()
        .filter_map(|line| line.strip_prefix("script: describe "))
        .collect();
    assert!(
        lines[0].contains("i runs the command web-insert"),
        "{lines:?}"
    );
    assert!(
        lines[1].contains("a runs the command web-pass-key"),
        "{lines:?}"
    );
    // The page's insert-state map, by Emacs's name of it (decision 0136).
    assert!(
        lines[1].contains("xwidget-webkit-mode-map, insert state"),
        "{lines:?}"
    );
    assert!(
        lines[2].contains("ESC runs the command web-normal"),
        "{lines:?}"
    );
    assert!(
        lines[3].contains("s-l runs the command workspace-right"),
        "{lines:?}"
    );
    assert!(!lines[4].contains("web-pass-key"), "{lines:?}");
    assert!(lines[5].contains("web-scroll-down"), "{lines:?}");
    let mirror = std::fs::read_to_string(out_dir_of("keys").join("mirror.txt")).unwrap();
    assert!(mirror.contains("type=\"password\""), "{mirror}");
    assert!(!mirror.contains("hunter2"), "{mirror}");
}

/// The one test that takes the keyboard: real key presses through AppKit, which only
/// arrive at a key window. It gives the keyboard back after about a second.
// spec: web/browser#R59
// spec: web/browser#R170
#[test]
#[ignore = "opens a window and takes the keyboard for a second; run with `just test-web-keys`"]
fn real_key_presses_reach_edom_first_and_the_page_in_insert_state() {
    run(
        "real-keys",
        &["--visible"],
        "command browse-url {base}/form.html\n\
         wait title Fixture form\n\
         wait loaded\n\
         wait text Query\n\
         activate\n\
         wait 3000 keywindow\n\
         # A click into the field is a reason for the page to get the keyboard.\n\
         click 60 135\n\
         wait 3000 state insert\n\
         wait 3000 focus web\n\
         post ESC\n\
         wait 3000 state normal\n\
         wait 3000 focus host\n\
         # Normal state: `g i` is edom's, though the page listens for keys too.\n\
         post g i\n\
         wait 3000 state insert\n\
         wait 3000 focus web\n\
         # Insert state: plain keys are typed into the page by WebKit itself.\n\
         post a b C\n\
         wait 3000 text You typed: abC\n\
         # Command chords bound in web/insert stay with edom.\n\
         post s-l\n\
         wait 3000 workspaces 2\n\
         post s-h\n\
         wait 3000 workspaces 1\n\
         wait 3000 focus web\n\
         post d\n\
         wait 3000 text You typed: abCd\n\
         post ESC\n\
         wait 3000 state normal\n\
         wait 3000 focus host\n\
         # Normal state again: the page does not see the key.\n\
         post x\n\
         sleep 150\n\
         expect text You typed: abCd\n\
         # A link that asks for a new window, clicked with the mouse: WebKit asks for a\n\
         # window, gets none, and the page is loaded in the view there is.\n\
         command browse-url {base}/two.html\n\
         wait 3000 title Fixture two\n\
         wait 3000 text This link asks for a new window\n\
         click 60 208\n\
         wait 3000 url two.html?again\n\
         expect views 1\n\
         hide\n\
         quit\n",
    );
}

// spec: web/browser#R19, web/browser#R20, web/browser#R21, web/browser#R22, web/browser#R23
// spec: web/browser#R24, web/browser#R25, web/browser#R26, web/browser#R27, web/browser#R28
// spec: web/browser#R29, web/browser#R63, web/browser#R64, web/browser#R65, web/browser#R66
// spec: web/browser#R67, web/browser#R68, web/browser#R69, web/browser#R70
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn hints_links_and_find_work_on_a_page_that_changes() {
    let output = run(
        "hints",
        &[],
        "record {out}/messages\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait text This text arrived after the page loaded.\n\
         # Five things can be clicked in view: three links and two buttons.\n\
         key f\n\
         expect hinting yes\n\
         wait hints 5\n\
         snapshot {out}/hints.png\n\
         print describe f\n\
         # The fourth label presses the button; its script adds an item, and the mirror\n\
         # follows.\n\
         key f\n\
         wait hinting no\n\
         expect message Pressed Add an item\n\
         wait text item number 2\n\
         # A class change shows a paragraph that was hidden.\n\
         key f\n\
         wait hints 5\n\
         key g\n\
         wait text Revealed by a class change.\n\
         dump {out}/mirror.txt\n\
         # The first label follows a link: the page navigates, through the policy check.\n\
         key f\n\
         wait hints 5\n\
         key a\n\
         wait title Fixture two\n\
         wait text Nothing moves here.\n\
         expect history 2\n\
         # Links through the mirror: TAB focuses, RET follows.\n\
         key TAB\n\
         wait message /index.html\n\
         key RET\n\
         wait title Fixture one\n\
         wait text This text arrived after the page loaded.\n\
         expect history 3\n\
         expect notext item number 2\n\
         # A link that asks for a new window is loaded in the same view.\n\
         key H\n\
         wait title Fixture two\n\
         wait text This link asks for a new window\n\
         key TAB TAB\n\
         wait message two.html?again\n\
         key RET\n\
         wait url two.html?again\n\
         wait index 2\n\
         expect history 3\n\
         expect views 1\n\
         key H H\n\
         wait title Fixture one\n\
         wait text The bottom\n\
         # Find: WebKit scrolls to the match. A string that is not there says so.\n\
         key /\n\
         type very end of the page\n\
         key RET\n\
         sleep 400\n\
         snapshot {out}/found.png\n\
         key /\n\
         type no such words\n\
         key RET\n\
         wait message Search failed: no such words\n\
         key g g\n\
         sleep 200\n\
         key y y\n\
         expect message Copied http\n\
         key y t\n\
         expect message Copied the page's text\n\
         print stats\n\
         quit\n",
    );
    assert!(line(&output, "describe f:").contains("web-hint-key"));
    let mirror = std::fs::read_to_string(out_dir_of("hints").join("mirror.txt")).unwrap();
    assert!(mirror.contains("\"item number 2\""), "{mirror}");
    assert!(mirror.contains("<p id=\"secret\">"), "{mirror}");
    let recorded = std::fs::read_dir(out_dir_of("hints").join("messages"))
        .unwrap()
        .count();
    assert!(recorded >= 6, "{recorded} messages were recorded");
}

// spec: web/browser#R19, web/browser#R20, web/browser#R21, web/browser#R22, web/browser#R23
// spec: web/browser#R24, web/browser#R25, web/browser#R26, web/browser#R27, web/browser#R28
// spec: web/browser#R29
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_that_changes_its_url_without_loading_and_never_rests() {
    let output = run(
        "app",
        &[],
        "command browse-url {base}/spa.html\n\
         wait title App: home\n\
         wait text Home view\n\
         wait text tick\n\
         expect history 1\n\
         key f\n\
         wait hints 1\n\
         key a\n\
         # The page handles the click itself: a new URL and title, no load.\n\
         wait title App: detail\n\
         wait url view=detail\n\
         wait text Detail view\n\
         wait history 2\n\
         expect index 1\n\
         key H\n\
         wait index 0\n\
         # The ticker changes fifty times a second; the mirror is told a few times.\n\
         sleep 3000\n\
         eval __edom.report()\n\
         sleep 300\n\
         print stats\n\
         quit\n",
    );
    let stats = line(&output, "stats:");
    let field = |name: &str| -> u64 {
        let rest = stats.split(&format!("{name} ")).nth(1).unwrap_or("");
        rest.split(' ')
            .next()
            .unwrap_or("")
            .parse()
            .unwrap_or(u64::MAX)
    };
    // About five seconds of a page that changes every 20 ms: at 250 ms to 2 s between
    // messages that is some tens of them at the very most, not hundreds.
    assert!(field("patches") >= 2, "{stats}");
    assert!(field("patches") + field("snapshots") <= 30, "{stats}");
    assert_eq!(field("dropped"), 0, "{stats}");
}

// spec: web/browser#R43
#[test]
#[ignore = "opens a window and starts the Lisp runtime; run with `just test-web`"]
fn lisp_commands_read_and_change_a_live_page_through_the_tree() {
    let output = run(
        "lisp",
        &["--lisp"],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait text This text arrived after the page loaded.\n\
         print describe ] ]\n\
         # edom's own init binds no C-c letter; the examples bind zap-element on C-c z\n\
         # (decision 0129): bound here as they do.\n\
         bind global C-c z zap-element\n\
         print describe C-c z\n\
         # The control Lisp walks the mirror for headings and puts the cursor on the next\n\
         # one; `zap-element` then asks the page to remove that element, and the mirror\n\
         # follows the page.\n\
         expect text Static text\n\
         key ] ]\n\
         sleep 300\n\
         key C-c z\n\
         wait notext Static text\n\
         expect text Made by script\n\
         key ] ]\n\
         sleep 300\n\
         key C-c z\n\
         wait notext Made by script\n\
         expect text The bottom\n\
         snapshot {out}/zapped.png\n\
         quit\n",
    );
    assert!(line(&output, "describe ] ]:").contains("page-next-heading"));
    assert!(line(&output, "describe ] ]:").contains("lisp/init/page-commands.rkt"));
    assert!(line(&output, "describe C-c z:").contains("zap-element"));
}

#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn pages_are_told_the_themes_appearance() {
    // The window, and its web views with it, takes the appearance of the theme chosen
    // (decisions 0019 and 0033): a page's `prefers-color-scheme` follows as themes change,
    // and moving between two dark themes leaves it dark.
    let output = run(
        "scheme",
        &[],
        "command load-theme paper\n\
         command browse-url {base}/scheme.html\n\
         wait title scheme light\n\
         command load-theme ember\n\
         wait title scheme dark\n\
         command theme-next\n\
         sleep 300\n\
         expect title scheme dark\n\
         command load-theme meadow\n\
         wait title scheme light\n\
         quit\n",
    );
    assert!(output.contains("script: quit"), "{output}");
}

/// Not a test: prints the numbers the report of this work quotes. Run it on a release
/// build, `just measure-web`, and read the `latency`, `stats` and `host` lines.
#[test]
#[ignore = "opens a window and prints measurements; run with `just measure-web`"]
fn measurements() {
    let output = run(
        "measure",
        &[],
        "# Keys on a page at rest.\n\
         command browse-url {base}/two.html\n\
         wait title Fixture two\n\
         wait loaded\n\
         sleep 500\n\
         latency 400 5 j k\n\
         # Keys from the moment a heavy page is asked for: 20,000 paragraphs, with scripts\n\
         # that keep the page's own thread busy while it loads.\n\
         command browse-url {base}/heavy.html?n=20000\n\
         latency 800 5 j k\n\
         wait 120000 loaded\n\
         wait 60000 nodes 10000\n\
         sleep 2500\n\
         eval __edom.report()\n\
         sleep 500\n\
         print stats\n\
         # Keys on a page that adds 2,000 elements a second and never stops.\n\
         command browse-url {base}/spa.html?flood=20\n\
         wait title App: home\n\
         latency 800 5 j k\n\
         sleep 4000\n\
         eval __edom.report()\n\
         sleep 500\n\
         print stats\n\
         # A large mirror (about 17,500 nodes) in which one small element keeps changing:\n\
         # each change is a patch, and the page's text is projected again for it.\n\
         command browse-url {base}/heavy.html?n=3500&tick\n\
         wait 120000 loaded\n\
         wait 60000 nodes 15000\n\
         wait 20000 text tick 1\n\
         latency 800 5 j k\n\
         sleep 6000\n\
         eval __edom.report()\n\
         sleep 500\n\
         print stats\n\
         quit\n",
    );
    for line in output.lines() {
        if line.contains("latency") || line.contains("stats") || line.contains("host:") {
            println!("{line}");
        }
    }
}

/// Window splits around a live page, in the real window: there is one web view, in the
/// one window that shows the page (the other shows another buffer, WIN-0017), the window
/// keys are the editor's from a page in normal state, and the page's window can be left
/// and come back to.
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_in_a_split_window_keeps_one_web_view_and_the_window_keys() {
    let output = run(
        "split",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait shown 1\n\
         # A split: the page goes with the selection to the new window, the old one\n\
         # shows the other buffer.\n\
         key C-w v\n\
         wait placed\n\
         expect shown 1\n\
         expect views 1\n\
         expect title Fixture one\n\
         print windows\n\
         print describe M-h\n\
         print describe M-l\n\
         # The other window: the page is still shown, in the window that has it.\n\
         key M-h\n\
         wait title scratch\n\
         wait placed\n\
         expect shown 1\n\
         frame {out}/split.bmp\n\
         # From the scratch buffer back to the page with the window key.\n\
         key M-l\n\
         wait title Fixture one\n\
         expect state normal\n\
         # The page's window deleted: no window shows the page, so the view is hidden.\n\
         key C-w c\n\
         wait title scratch\n\
         wait shown 0\n\
         expect views 1\n\
         quit\n",
    );
    assert!(line(&output, "describe M-h:").contains("evil-window-left"));
    assert!(line(&output, "describe M-l:").contains("evil-window-right"));
    let windows = line(&output, "windows:");
    assert_eq!(windows.matches("Fixture one").count(), 1, "{windows}");
    assert!(windows.contains("scratch"), "{windows}");
}

/// A split of a page's window shows another buffer beside the page, and a click on a page
/// in a window that is not selected selects that window and goes on to the page
/// (WIN-0017, WV-0061). The clicks are real mouse events posted to AppKit's queue, which
/// pass the views' event monitor as a click of the mouse does.
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_click_on_a_page_selects_its_window() {
    let output = run(
        "click-window",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         key C-w v\n\
         wait placed\n\
         expect title Fixture one\n\
         expect shown 1\n\
         print windows\n\
         # The left window shows the other buffer; another page goes there.\n\
         key M-h\n\
         wait title scratch\n\
         command browse-url {base}/two.html\n\
         wait title Fixture two\n\
         wait loaded\n\
         wait placed\n\
         expect shown 2\n\
         # A click on the page on the right selects its window.\n\
         click 5 5 Fixture one\n\
         wait title Fixture one\n\
         wait placed\n\
         expect state normal\n\
         print windows\n\
         # And back with a click on the left one.\n\
         click 5 5 Fixture two\n\
         wait title Fixture two\n\
         wait placed\n\
         expect shown 2\n\
         # Keys go to edom in normal state, in the window clicked: the window keys work.\n\
         key M-l\n\
         wait title Fixture one\n\
         quit\n",
    );
    let windows = lines_of(&output, "windows:");
    assert!(windows[0].contains("scratch"), "{output}");
    assert_eq!(windows[0].matches("Fixture one").count(), 1, "{output}");
}

// spec: web/browser#R74, web/browser#R75, web/browser#R77, web/browser#R79
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn text_is_selected_with_the_keyboard_and_keys_scroll_the_page() {
    let output = run(
        "visual",
        &[],
        "command browse-url {base}/marks.html\n\
         wait title Fixture marks\n\
         wait text Second paragraph\n\
         # There is no cursor yet, so v asks where: three lines of text are in view.\n\
         key v\n\
         wait hints 3\n\
         expect state normal\n\
         key s\n\
         wait hinting no\n\
         expect state visual\n\
         expect message Cursor at: First paragraph here.\n\
         key $\n\
         sleep 100\n\
         eval document.title = 'sel:' + getSelection().toString()\n\
         wait title sel:First paragraph here.\n\
         key y\n\
         wait message Copied 21 characters\n\
         expect state normal\n\
         # m puts the cursor somewhere without selecting or clicking; v starts there.\n\
         key m\n\
         wait hints 3\n\
         snapshot {out}/marks.png\n\
         key d\n\
         wait hinting no\n\
         expect state normal\n\
         sleep 100\n\
         snapshot {out}/cursor.png\n\
         eval document.title = 'caret:' + getSelection().isCollapsed + ':' + !!document.querySelector('html > div[aria-hidden]')\n\
         wait title caret:true:true\n\
         key v e\n\
         sleep 100\n\
         eval document.title = 'word:' + getSelection().toString()\n\
         wait title word:Second\n\
         key ESC\n\
         expect state normal\n\
         # Linewise from a mark, one line down.\n\
         key m\n\
         wait hints 3\n\
         key a\n\
         wait hinting no\n\
         key V j\n\
         sleep 100\n\
         eval document.title = 'lines:' + getSelection().toString().replace(/\\s+/g, ' ').trim()\n\
         wait title lines:Heading line First paragraph here.\n\
         key ESC\n\
         expect state normal\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait text This text arrived after the page loaded.\n\
         # After find, the cursor is at the match and visual state starts there.\n\
         key /\n\
         type inline wrapper\n\
         key RET\n\
         sleep 400\n\
         key v b y\n\
         wait message Copied\n\
         print message\n\
         # Keys scroll: wherever the glide is, it has arrived half a second later.\n\
         eval document.title = 'hidden:' + document.hidden\n\
         wait title hidden:\n\
         print title\n\
         key g g\n\
         sleep 600\n\
         key j j j\n\
         sleep 600\n\
         eval document.title = 'at:' + Math.round(scrollY)\n\
         wait title at:\n\
         print title\n\
         # A key held down scrolls at the view's own pace until it comes up.\n\
         # In a hidden window WebKit hardly animates its scroll (WV-0058): what the page\n\
         # was given is counted too, a held Down arrow and then its release.\n\
         eval window.__from = scrollY; window.__keys = []; addEventListener('keydown', e => __keys.push('d' + e.key), true); addEventListener('keyup', e => __keys.push('u' + e.key), true)\n\
         press j\n\
         sleep 700\n\
         release j\n\
         sleep 900\n\
         eval window.__to = scrollY; document.title = 'held:' + Math.round(window.__to - window.__from)\n\
         wait title held:\n\
         print title\n\
         eval document.title = 'keys:' + [...new Set(__keys)].join(',')\n\
         wait title keys:\n\
         print title\n\
         sleep 400\n\
         eval document.title = 'stopped:' + (scrollY === window.__to)\n\
         wait title stopped:true\n\
         eval document.title = 'base:' + Math.round(scrollY)\n\
         wait title base:\n\
         print title\n\
         key d\n\
         sleep 700\n\
         eval document.title = 'then:' + Math.round(scrollY) + ':' + innerHeight\n\
         wait title then:\n\
         print title\n\
         key G\n\
         sleep 900\n\
         eval document.title = 'end:' + (Math.abs(scrollY + innerHeight - document.documentElement.scrollHeight) < 2)\n\
         wait title end:true\n\
         # Zoom is the view's page zoom.\n\
         eval window.__before = innerWidth\n\
         key +\n\
         expect message Zoom 110%\n\
         sleep 300\n\
         eval document.title = 'zoom:' + Math.round(window.__before / innerWidth * 100)\n\
         wait title zoom:\n\
         print title\n\
         quit\n",
    );
    println!(
        "hidden {}, zoom {}, copied after find: {}",
        line(&output, "title: hidden:"),
        line(&output, "title: zoom:"),
        line(&output, "message:")
    );
    assert_eq!(line(&output, "title: zoom:"), "110");
    let held: f64 = line(&output, "title: held:").parse().expect("a distance");
    let keys = line(&output, "title: keys:");
    // A visible window scrolls (`just test-web-keys` shows one); a hidden one, whose page
    // WebKit hardly renders (WV-0058), must at least have been given the held key and its
    // release: the part that is edom's.
    assert!(
        held > 150.0 || (keys.contains("dArrowDown") && keys.contains("uArrowDown")),
        "j held for 0.7 s scrolled {held}, and the page was given {keys}"
    );
    let at: f64 = line(&output, "title: at:").parse().expect("a position");
    assert!(at > 20.0, "three presses of j scrolled to {at}");
    let then = line(&output, "title: then:");
    let (then, height) = then.split_once(':').expect("two numbers");
    let (then, height): (f64, f64) = (then.parse().unwrap(), height.parse().unwrap());
    let base: f64 = line(&output, "title: base:").parse().expect("a position");
    assert!(
        (then - base - height / 2.0).abs() < 3.0,
        "d scrolled from {base} to {then} in a view {height} high"
    );
}

// ----- the blocker ---------------------------------------------------------------------------

/// A filter list written for this test: the two filters the page below is checked against,
/// one filter that matches the page's own address, and one of every form the converter
/// writes, so that WebKit compiling the list says all of them are well formed.
const BLOCKER_LIST: &str = "[Adblock Plus 2.0]
! Title: a list for the blocker test
/ads/tracker.js
/pixel.gif?campaign=$image
##.ad-banner
! Matches the page's own address: a page is not blocked by a filter without a type.
/blocker-page
! One of everything else.
||ads.example^
||ads.example^$third-party
||cdn.example/lib/*.js$script,~third-party,domain=shop.example|news.example
||x.example^$domain=~a.example
||y.example/track^
|https://z.example/exact|
ad-frame^|
/CaseMatters$match-case
||all.example^$all
||strict.example^$document
||pop.example^$popup
||sub.example^$subdocument,xmlhttprequest,websocket,font,media,stylesheet,ping,other
||imp.example^$important
||b\u{fc}cher.example^
@@||ads.example/ok.js$script,domain=shop.example
@@||free.example^$document
@@||calm.example/path$elemhide
@@||quiet.example^$generichide
news.example##.promo
news.example,shop.example##a[href^=\"http://ads.example/\"] > img
~c.example##.sponsored
shop.example#@#.ad-banner-shop
##.new-pseudo:some-new-pseudo(1)
##div[
! What the page's probes are checked against: each form of pattern, as WebKit matches it.
/probe/sep/track^
/probe/end/file.bin|
/probe/wild/*/img
/probe/Case/Matters$match-case
/probe/typed/$image
/probe/exc/*
@@/probe/exc/ok
||127.0.0.1^*/probe/host/
||0.0.1^*/probe/sub/
||27.0.0.1^*/probe/nothost/
";

/// What the page asks for with `fetch`, and whether the list above blocks it.
const PROBES: [(&str, &str, bool); 14] = [
    ("sep-query", "/probe/sep/track?x=1", true),
    ("sep-longer", "/probe/sep/tracker", false),
    ("end-exact", "/probe/end/file.bin", true),
    ("end-more", "/probe/end/file.bin?v=2", false),
    ("wild-deep", "/probe/wild/a/b/img", true),
    ("wild-flat", "/probe/wild/img", false),
    ("case-same", "/probe/Case/Matters", true),
    ("case-other", "/probe/case/matters", false),
    ("typed", "/probe/typed/x", false),
    ("exc-no", "/probe/exc/no", true),
    ("exc-ok", "/probe/exc/ok", false),
    ("host", "/probe/host/x", true),
    ("host-sub", "/probe/sub/x", true),
    ("host-not", "/probe/nothost/x", false),
];

/// The page: what [`BLOCKER_PAGE`] starts with, then a script that fetches every probe
/// and writes which were refused.
fn blocker_page() -> String {
    let probes: Vec<String> = PROBES
        .iter()
        .map(|(name, path, _)| format!("['{name}','{path}']"))
        .collect();
    format!(
        "{BLOCKER_PAGE}<p id=probes>probes pending</p><script>\
         Promise.all([{}].map(([name, path]) => \
         fetch(path).then(() => name + ':ok', () => name + ':blocked')))\
         .then(results => {{ document.getElementById('probes').textContent = \
         results.join(' '); }});</script></body></html>",
        probes.join(",")
    )
}

/// What the page says of its probes: as the list has it, or with nothing blocked.
fn probes_text(blocking: bool) -> String {
    PROBES
        .iter()
        .map(|(name, _, blocked)| {
            format!(
                "{name}:{}",
                if blocking && *blocked {
                    "blocked"
                } else {
                    "ok"
                }
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const BLOCKER_PAGE: &str = "<!doctype html><html><head><meta charset=utf-8>\
<title>Blocker fixture</title></head><body>\
<p id=content>Page content stays.</p>\
<div class=\"ad-banner\"><p>BANNER-TEXT</p></div>\
<p id=tracker>tracker did not run</p>\
<script src=\"/ads/tracker.js\"></script>\
<img src=\"/pixel.gif?campaign=1\" width=1 height=1>\
<script src=\"/app.js\"></script>";

/// A server for the blocker test that remembers what was asked of it.
struct CountingServer {
    base: String,
    asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl CountingServer {
    fn start() -> CountingServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port on the loopback");
        let port = listener.local_addr().expect("an address").port();
        let asked: std::sync::Arc<std::sync::Mutex<Vec<String>>> = std::sync::Arc::default();
        let log = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || {
                    let Ok(clone) = stream.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(clone);
                    let mut request = String::new();
                    if reader.read_line(&mut request).is_err() {
                        return;
                    }
                    let mut line = String::new();
                    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                        line.clear();
                    }
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let path = target.split('?').next().unwrap_or("/").to_owned();
                    // The probes differ in their queries too.
                    let logged = if path.starts_with("/probe/") {
                        target.clone()
                    } else {
                        path.clone()
                    };
                    log.lock().unwrap().push(logged);
                    let (status, kind, body): (&str, &str, Vec<u8>) = match path.as_str() {
                        "/list.txt" => ("200 OK", "text/plain; charset=utf-8", BLOCKER_LIST.into()),
                        "/blocker-page.html" => {
                            ("200 OK", "text/html; charset=utf-8", blocker_page().into())
                        }
                        "/ads/tracker.js" => (
                            "200 OK",
                            "text/javascript",
                            b"document.getElementById('tracker').textContent = 'tracker ran';"
                                .to_vec(),
                        ),
                        "/app.js" => (
                            "200 OK",
                            "text/javascript",
                            b"document.getElementById('content').textContent += ' App script ran.';"
                                .to_vec(),
                        ),
                        // The smallest GIF.
                        "/pixel.gif" => (
                            "200 OK",
                            "image/gif",
                            b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec(),
                        ),
                        probe if probe.starts_with("/probe/") => {
                            ("200 OK", "text/plain", b"ok".to_vec())
                        }
                        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                });
            }
        });
        CountingServer {
            base: format!("http://127.0.0.1:{port}"),
            asked,
        }
    }

    /// How often `path` was asked for.
    fn count(&self, path: &str) -> usize {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|asked| *asked == path)
            .count()
    }
}

/// Run the shell with a blocker that keeps its lists in `dir`, and `script`.
fn run_with_blocker(server: &CountingServer, out: &Path, dir: &Path, script: &str) -> String {
    let script = script
        .replace("{base}", &server.base)
        .replace("{out}", &out.display().to_string());
    let file = out.join("script.txt");
    std::fs::write(&file, script).expect("the script is written");
    // Outside the checkout, as in `run_in`.
    let output: Output = support::output(
        Command::new(env!("CARGO_BIN_EXE_edom-shell"))
            .current_dir(std::env::temp_dir())
            .args([
                "--no-lisp",
                "--web-ephemeral",
                "--no-activate",
                "--script-answers",
                "--script",
            ])
            .arg(&file)
            .arg("--blocker-dir")
            .arg(dir),
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the script failed ({}).\n--- stdout\n{stdout}\n--- stderr\n{stderr}\n--- files in {}",
        output.status,
        out.display()
    );
    stdout
}

/// The blocker in a real web view: a request that matches the list is not made, a hiding
/// rule hides its element, a page on the allowlist gets everything, and the next start
/// finds the rules compiled.
// spec: web/browser#R116, web/browser#R118, web/browser#R132
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn the_blocker_blocks_requests_and_hides_elements_in_the_web_view() {
    let server = CountingServer::start();
    let out = out_dir("blocker");
    let dir = out.join("blocker");
    std::fs::create_dir_all(&dir).unwrap();
    // The blocker's settings name the test's list, so that nothing is fetched from
    // anywhere else.
    std::fs::write(
        dir.join("state.sexp"),
        format!(
            "(blocker (version 1) (enabled #t) (lists \"{}/list.txt\"))\n",
            server.base
        ),
    )
    .unwrap();

    let output = run_with_blocker(
        &server,
        &out,
        &dir,
        &"wait 60000 blocker compiled\n\
         print blocker\n\
         command browse-url {base}/blocker-page.html\n\
         wait title Blocker fixture\n\
         wait loaded\n\
         wait blocking yes\n\
         # The page's own script ran; the blocked one did not; the banner is not shown.\n\
         wait text App script ran.\n\
         expect text tracker did not run\n\
         expect notext BANNER-TEXT\n\
         # Each form of pattern matches in WebKit as it should.\n\
         wait text host-not:\n\
         expect text {probes-blocked}\n\
         eval document.title = 'banner ' + getComputedStyle(document.querySelector('.ad-banner')).display\n\
         wait title banner none\n\
         snapshot {out}/blocked.png\n\
         # Off for this site: the page is loaded again and gets everything.\n\
         command blocker-toggle-site\n\
         wait message Blocker off for 127.0.0.1\n\
         wait text tracker ran\n\
         wait text BANNER-TEXT\n\
         wait text {probes-allowed}\n\
         expect blocking no\n\
         snapshot {out}/allowed.png\n\
         # And on again.\n\
         command blocker-toggle-site\n\
         wait blocking yes\n\
         wait notext BANNER-TEXT\n\
         wait text tracker did not run\n\
         wait text {probes-blocked}\n\
         # Off everywhere, and on again: the rules come back from WebKit's store.\n\
         command blocker-mode\n\
         wait blocker off\n\
         wait blocking no\n\
         command blocker-mode\n\
         wait 60000 blocker compiled\n\
         wait blocking yes\n\
         quit\n"
            .replace("{probes-blocked}", &probes_text(true))
            .replace("{probes-allowed}", &probes_text(false)),
    );
    println!("{output}");
    let report = line(&output, "blocker:");
    assert!(report.contains("on, 1 of 1 lists"), "{report}");
    assert!(report.contains("ready (compiled in"), "{report}");
    assert!(!report.contains("refused"), "{report}");
    // What the web view asked the server for, load by load: what the list blocks only
    // while the site was on the allowlist, everything else every time. (An image that
    // may not be stored is sometimes asked for twice by one load.)
    let asked = server.asked.lock().unwrap().clone();
    println!("asked: {asked:?}");
    let loads: Vec<Vec<&str>> = asked
        .split(|path| path == "/blocker-page.html")
        .map(|load| load.iter().map(String::as_str).collect())
        .collect();
    assert_eq!(loads.len(), 4, "the page was loaded three times");
    assert_eq!(loads[0], ["/list.txt"]);
    let blocked: Vec<&str> = ["/ads/tracker.js", "/pixel.gif"]
        .into_iter()
        .chain(PROBES.iter().filter(|p| p.2).map(|p| p.1))
        .collect();
    let allowed: Vec<&str> = std::iter::once("/app.js")
        .chain(PROBES.iter().filter(|p| !p.2).map(|p| p.1))
        .collect();
    for (load, blocking) in [(1, true), (2, false), (3, true)] {
        for path in &allowed {
            assert!(loads[load].contains(path), "{path} in load {load}");
        }
        for path in &blocked {
            assert_eq!(
                loads[load].contains(path),
                !blocking,
                "{path} in load {load}"
            );
        }
    }
    let (trackers, pixels) = (server.count("/ads/tracker.js"), server.count("/pixel.gif"));

    // The next start: the copy of the list is fresh and the rules are compiled.
    let output = run_with_blocker(
        &server,
        &out,
        &dir,
        "wait 60000 blocker compiled\n\
         print blocker\n\
         command browse-url {base}/blocker-page.html\n\
         wait title Blocker fixture\n\
         wait loaded\n\
         wait text App script ran.\n\
         expect text tracker did not run\n\
         expect notext BANNER-TEXT\n\
         quit\n",
    );
    println!("{output}");
    let report = line(&output, "blocker:");
    assert!(report.contains("ready (compiled earlier"), "{report}");
    assert_eq!(
        server.count("/list.txt"),
        1,
        "the list was not fetched again"
    );
    assert_eq!(server.count("/ads/tracker.js"), trackers);
    assert_eq!(server.count("/pixel.gif"), pixels);
    // The site is still off the allowlist, as the first run left it.
    let state = std::fs::read_to_string(dir.join("state.sexp")).unwrap();
    assert!(state.contains("(allowed)"), "{state}");
}

/// The `views:` and `windows:` lines of `output`, in order.
fn lines_of<'a>(output: &'a str, prefix: &str) -> Vec<&'a str> {
    let start = format!("script: {prefix}");
    output
        .lines()
        .filter_map(|line| line.strip_prefix(&start))
        .map(str::trim)
        .collect()
}

/// The size of the web view of the page named `name` in a `views:` line, and whether it
/// is shown.
fn view_size(views: &str, name: &str) -> Option<(String, bool)> {
    let start = format!("[\"{name}\" ");
    let rest = &views[views.find(&start)? + start.len()..];
    let entry = &rest[..rest.find(']')?];
    let size = entry.split(" size ").nth(1)?;
    let (size, state) = size.split_once(' ')?;
    Some((size.to_owned(), state == "shown"))
}

/// Cycling buffers with `s-j` and `s-k` among a text buffer, two pages and the reader
/// buffer of one, the which-key panel, and splitting and deleting windows with a page
/// shown: after each step every web view is over the box of the window that shows its
/// page, or hidden (`placed`), and no page is laid out at another size than its window's
/// (WV-0023). A page that leaves its window keeps its size while hidden, and the which-key
/// panel does not make it shorter.
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn web_views_follow_buffer_cycling_splits_and_the_which_key_panel() {
    let output = run(
        "cycle",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         wait shown 1\n\
         wait placed\n\
         print views\n\
         wait nodes 20\n\
         # The reader: a buffer the engine draws, in the same window. The page is hidden\n\
         # and keeps its size.\n\
         key g r\n\
         wait title Reader\n\
         wait placed\n\
         expect shown 0\n\
         print views\n\
         key s-j\n\
         wait title scratch\n\
         wait placed\n\
         command browse-url {base}/two.html\n\
         wait title Fixture two\n\
         wait loaded\n\
         wait placed\n\
         print views\n\
         # Round the four buffers both ways. The window has shown scratch, the first\n\
         # page and the reader before this page; next-buffer goes to the oldest of them\n\
         # first, as Emacs's switch-to-next-buffer does (spec/core/windows#R19).\n\
         key s-j\n\
         wait title Fixture one\n\
         wait placed\n\
         expect shown 1\n\
         print views\n\
         key s-j\n\
         wait title Reader\n\
         wait placed\n\
         expect shown 0\n\
         print views\n\
         key s-j\n\
         wait title scratch\n\
         wait placed\n\
         expect shown 0\n\
         key s-j\n\
         wait title Fixture two\n\
         wait placed\n\
         expect shown 1\n\
         key s-k\n\
         wait title scratch\n\
         wait placed\n\
         key s-k\n\
         wait title Reader\n\
         wait placed\n\
         key s-k\n\
         wait title Fixture one\n\
         wait placed\n\
         expect shown 1\n\
         print views\n\
         print windows\n\
         # The which-key panel takes the bottom of the window area: the page keeps its\n\
         # size and is cut off.\n\
         key SPC\n\
         sleep 1500\n\
         wait placed\n\
         print views\n\
         print windows\n\
         # A split from the panel: the page is laid out at its new width.\n\
         key w v\n\
         wait placed\n\
         expect shown 1\n\
         expect views 2\n\
         print views\n\
         print windows\n\
         # The other window's buffer changes; this one's box does not. The reader, which\n\
         # the other window shows, is passed over (spec/core/windows#R19).\n\
         key s-j\n\
         wait title scratch\n\
         wait placed\n\
         print windows\n\
         key s-k\n\
         wait title Fixture one\n\
         wait placed\n\
         # Each split leaves the page in the selected window and shows a buffer no\n\
         # window shows in the other: the second page, then another (WIN-0017).\n\
         key SPC w s\n\
         wait placed\n\
         key C-w v\n\
         wait placed\n\
         expect shown 2\n\
         print windows\n\
         # Every buffer is on screen now: the pick falls back to its first candidate,\n\
         # though another window shows it (WIN-0023).\n\
         key s-j\n\
         wait title scratch\n\
         wait placed\n\
         expect shown 1\n\
         key s-j\n\
         wait title Fixture one\n\
         wait placed\n\
         expect shown 2\n\
         print windows\n\
         key C-w c\n\
         wait placed\n\
         key C-w c\n\
         wait placed\n\
         key C-w c\n\
         wait placed\n\
         # The window left shows the reader; the page before it in the one window.\n\
         key s-k\n\
         wait title Fixture one\n\
         wait placed\n\
         print views\n\
         print windows\n\
         quit\n",
    );
    let views = lines_of(&output, "views:");
    let windows = lines_of(&output, "windows:");
    let one = |at: usize| view_size(views[at], "Fixture one").expect("the first page's view");
    let (size, shown) = one(0);
    assert!(shown);
    // Hidden behind the reader, the text buffer and the other page, and shown again: the
    // same size throughout.
    for at in 1..=5 {
        assert_eq!(one(at).0, size, "{output}");
    }
    assert!(
        !one(1).1 && !one(2).1 && one(3).1 && !one(4).1 && one(5).1,
        "{output}"
    );
    // While the panel is up the view keeps its size, and the window's box is shorter.
    assert_eq!(one(6), (size.clone(), true), "{output}");
    assert_ne!(windows[0], windows[1], "the panel took room: {output}");
    // Split side by side: about half as wide, as tall as before.
    let (split, _) = one(7);
    let width = |size: &str| size.split('x').next().unwrap().parse::<i64>().unwrap();
    let height = |size: &str| size.split('x').nth(1).unwrap().parse::<i64>().unwrap();
    assert!(
        (width(&split) * 2 - width(&size)).abs() < 40,
        "{split} {size}"
    );
    // As tall as before, or taller by the title bar's 28 points less the 4 point margin
    // (at scale 1 or 2): the page moved from the top-left window, whose text starts below
    // the window buttons, to the new window at the right (decision 0023).
    let taller = height(&split) - height(&size);
    assert!([0, 24, 48].contains(&taller), "{split} {size}");
    // Another buffer in the other window leaves the windows' boxes as they were.
    assert_eq!(windows[2].matches('[').count(), 2, "{output}");
    let rects = |line: &str| -> Vec<String> {
        line.split('[')
            .skip(1)
            .map(|window| {
                let id = window.split_whitespace().next().unwrap().to_owned();
                let rect = window
                    .split("\" ")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .unwrap()
                    .to_owned();
                format!("{id} {rect}")
            })
            .collect()
    };
    assert_eq!(rects(windows[2]), rects(windows[3]), "{output}");
    // Four windows, buffers changed in one: the boxes stay.
    assert_eq!(rects(windows[4]), rects(windows[5]), "{output}");
    // Back to one window: the page has the whole area again (the window's box: a window
    // manager may have resized the window meanwhile).
    let shown: Vec<(String, bool)> = ["Fixture one", "Fixture two"]
        .iter()
        .filter_map(|name| view_size(views[8], name))
        .filter(|(_, shown)| *shown)
        .collect();
    let [(last, _)] = &shown[..] else {
        panic!("one page shown: {output}");
    };
    let whole = windows[6]
        .split(" text ")
        .nth(1)
        .and_then(|text| text.split_whitespace().next())
        .and_then(|text| text.split_once(',').map(|(_, rest)| rest))
        .and_then(|rest| rest.split_once(',').map(|(_, size)| size))
        .expect("one window's box");
    assert_eq!(windows[6].matches('[').count(), 1, "{output}");
    assert_eq!(last, whole, "{output}");
}

/// A number after `name ` in `line`.
fn number_after(line: &str, name: &str) -> u64 {
    line.split(&format!("{name} "))
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no {name} in {line}"))
}

// spec: web/browser#R12, web/browser#R13
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn the_bar_shows_real_progress_and_security_and_https_first_falls_back_to_http() {
    let output = run(
        "bar",
        &[],
        "# Typed without a scheme: https first, which a plain HTTP server cannot answer,\n\
         # then http, which shows as not secure.\n\
         command browse-url {host}/heavy.html?n=3000\n\
         wait title Heavy\n\
         wait loaded\n\
         expect url http://127.0.0.1\n\
         expect security not-secure\n\
         print bar\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         print bar\n\
         key g l\n\
         print message\n\
         # A page may not make a data: URL its top-level document.\n\
         eval location.href = 'data:text/html,<title>Bank</title><p>sign in</p>'\n\
         sleep 800\n\
         expect url /index.html\n\
         expect title Fixture one\n\
         print message\n\
         quit\n",
    );
    println!("{output}");
    let first = lines_of(&output, "bar:")[0];
    assert!(first.contains("security not-secure"), "{first}");
    assert!(first.contains("certificates None"), "{first}");
    // WebKit reported progress as the heavy page loaded, up to the whole of it.
    assert!(number_after(first, "progress_reports") >= 2, "{first}");
    assert_eq!(number_after(first, "progress_max"), 1000, "{first}");
    let second = lines_of(&output, "bar:")[1];
    assert!(second.contains("can_go Some((true, false))"), "{second}");
    assert!(second.contains("progress None"), "{second}");
    let info = lines_of(&output, "message:")[0];
    assert!(
        info.contains("/index.html  not secure: over http"),
        "{info}"
    );
    // WebKit asks about the navigation, and edom refuses it.
    let refused = lines_of(&output, "message:")[1];
    assert!(refused.contains("data: URL"), "{refused}");
}

/// The same against a real HTTPS site, for a certificate WebKit trusts: only with
/// `EDOM_WEB_NETWORK=1`, as it needs the network.
#[test]
#[ignore = "opens a window and needs the network; EDOM_WEB_NETWORK=1 just test-web"]
fn a_real_https_page_shows_the_padlock_and_its_certificate() {
    if std::env::var_os("EDOM_WEB_NETWORK").is_none() {
        edom_test_support::skip(
            "network",
            "set EDOM_WEB_NETWORK=1 to load https://example.com/",
        );
        return;
    }
    let output = run(
        "bar-https",
        &[],
        "command browse-url example.com\n\
         wait 20000 loaded\n\
         expect url https://example.com/\n\
         wait security secure\n\
         print bar\n\
         quit\n",
    );
    println!("{output}");
    let bar = line(&output, "bar:");
    assert!(bar.contains("certificates Some([\""), "{bar}");
    assert!(number_after(bar, "progress_reports") >= 1, "{bar}");
}

/// A step that shows the cookies the page sees in its title: `<prefix> [<cookies>]`.
fn show_cookies(prefix: &str) -> String {
    format!("eval document.title = \"{prefix} [\" + document.cookie + \"]\"")
}

/// A step that sets `cookie` (for an hour) and then shows the cookies as [`show_cookies`].
fn set_cookie(cookie: &str, prefix: &str) -> String {
    format!(
        "eval document.cookie = \"{cookie}; max-age=3600\"; \
         document.title = \"{prefix} [\" + document.cookie + \"]\""
    )
}

/// Profiles share no cookies (WV-0025, WV-0034): a cookie set in `default` is not seen in
/// `private`, and the reverse; the site data listing shows each profile's sites, and
/// clearing a site in one profile leaves the other.
// spec: web/browser#R97
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn profiles_keep_their_cookies_apart() {
    let script = [
        "command browse-url {base}/index.html".to_owned(),
        "wait title Fixture one".to_owned(),
        "wait loaded".to_owned(),
        "print profile".to_owned(),
        set_cookie("who=default", "default set"),
        "wait title default set [who=default]".to_owned(),
        "command browse-url-in-profile private | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        "print profile".to_owned(),
        show_cookies("private sees"),
        "wait title private sees []".to_owned(),
        set_cookie("who=private", "private set"),
        "wait title private set [who=private]".to_owned(),
        // A page of the default profile again: its own cookie only.
        "command browse-url-in-profile default | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        show_cookies("default sees"),
        "wait title default sees [who=default]".to_owned(),
        // The same page moved to the private profile is loaded again there.
        "command web-switch-profile private".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        "print profile".to_owned(),
        show_cookies("moved sees"),
        "wait title moved sees [who=private]".to_owned(),
        "command web-site-data".to_owned(),
        "wait title *web site data*".to_owned(),
        "wait text 127.0.0.1".to_owned(),
        "print text".to_owned(),
        "command web-clear-site-data private | 127.0.0.1".to_owned(),
        "wait message Cleared the data of 127.0.0.1 in the private profile".to_owned(),
        "command web-site-data".to_owned(),
        // The listing is made again once every profile has answered.
        "sleep 3000".to_owned(),
        "print text".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    let output = run("profiles", &[], &script);
    println!("{output}");
    let profiles: Vec<&str> = output
        .lines()
        .filter_map(|line| line.strip_prefix("script: profile: "))
        .collect();
    assert_eq!(
        profiles,
        [
            "default view default",
            "private view private",
            "private view private"
        ]
    );
    let listings: Vec<&str> = output.split("script: text: ").skip(1).collect();
    assert_eq!(listings.len(), 2, "{output}");
    // Before the clear: the site in both.
    assert!(listings[0].contains("default (cookies saved, encrypted)\n  127.0.0.1"));
    assert!(listings[0].contains("private (never saved)\n  127.0.0.1"));
    // After: gone from private, still in default.
    assert!(listings[1].contains("default (cookies saved, encrypted)\n  127.0.0.1"));
    assert!(listings[1].contains("private (never saved)\n  nothing stored"));
}

/// A key for the tests' jars (`--web-test-key`).
const TEST_KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// The cookies of a saved profile survive a restart, sealed in a private file; the private
/// profile's do not; a jar sealed with another key is set aside, not read or overwritten
/// (WV-0024, WV-0026).
// spec: web/browser#R97
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn cookies_are_kept_sealed_between_runs() {
    use std::os::unix::fs::PermissionsExt;

    let out = out_dir("kept");
    let web = out.join("web");
    let web_dir = web.display().to_string();
    let args = ["--web-dir", web_dir.as_str(), "--web-test-key", TEST_KEY];
    let first = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        set_cookie("kept=yes-secret-value", "set"),
        "wait title set [kept=yes-secret-value]".to_owned(),
        "command browse-url-in-profile private | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        set_cookie("bank=1", "bank set"),
        "wait title bank set [bank=1]".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    println!("{}", run_in(&out, false, &args, &first));
    let jar = web.join("default/cookies.jar");
    let sealed = std::fs::read(&jar).expect("the default profile's jar");
    assert!(sealed.starts_with(b"edom-jar"));
    let text = String::from_utf8_lossy(&sealed);
    assert!(!text.contains("secret") && !text.contains("127.0.0.1"));
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&jar), 0o600);
    assert_eq!(mode(&web.join("default")), 0o700);
    assert_eq!(mode(&web), 0o700);
    assert!(
        !web.join("private/cookies.jar").exists(),
        "private is not saved"
    );

    let second = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        show_cookies("again"),
        "wait title again [kept=yes-secret-value]".to_owned(),
        "command browse-url-in-profile private | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        show_cookies("bank again"),
        "wait title bank again []".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    println!("{}", run_in(&out, false, &args, &second));
    let sealed = std::fs::read(&jar).expect("the jar, saved again");

    // Another key: refused by the key check (SEC-0064). The jar is not read, set aside or
    // written over, and the page starts with nothing.
    let other = "ff".repeat(32);
    let third = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        show_cookies("other key"),
        "wait title other key []".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    let args = [
        "--web-dir",
        web_dir.as_str(),
        "--web-test-key",
        other.as_str(),
    ];
    println!("{}", run_in(&out, false, &args, &third));
    assert_eq!(std::fs::read(&jar).unwrap(), sealed);
    assert!(!web.join("default/cookies.jar.bad").exists());

    // The right key and a changed jar: it does not open, is kept aside as it was, and the
    // page starts with nothing.
    let mut changed = sealed.clone();
    let last = changed.len() - 1;
    changed[last] ^= 0x01;
    std::fs::write(&jar, &changed).unwrap();
    let fourth = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        show_cookies("changed jar"),
        "wait title changed jar []".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    let args = ["--web-dir", web_dir.as_str(), "--web-test-key", TEST_KEY];
    println!("{}", run_in(&out, false, &args, &fourth));
    assert_eq!(
        std::fs::read(web.join("default/cookies.jar.bad")).unwrap(),
        changed
    );
}

/// The default profile's local storage survives a restart and is sealed between runs; the
/// private profile's is never kept (WV-0059). WebKit keeps the persistent store under the
/// home it is given (`CFFIXED_USER_HOME`, which edom follows too), here the test's own, so
/// nothing is written under the owner's Library.
// spec: web/browser#R98
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn site_data_is_kept_sealed_between_runs() {
    let out = out_dir("site-data");
    let web = out.join("web");
    let home = out.join("home");
    std::fs::create_dir_all(home.join("Library")).unwrap();
    std::fs::write(
        out.join("game.html"),
        "<!doctype html><title>game</title><p>A game that keeps its settings.</p>",
    )
    .unwrap();
    let web_dir = web.display().to_string();
    let args = [
        "--web-dir",
        web_dir.as_str(),
        "--web-test-key",
        TEST_KEY,
        "--web-keep-site-data",
    ];
    let env = [("CFFIXED_USER_HOME", home.as_path())];
    let read = |prefix: &str| {
        format!(
            "eval document.title = \"{prefix} [\" + (localStorage.getItem(\"settings\") || \"\") + \"]\""
        )
    };
    let first = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        "html https://game.example/ {out}/game.html".to_owned(),
        "wait title game".to_owned(),
        "eval localStorage.setItem(\"settings\", \"das-133\")".to_owned(),
        read("set"),
        "wait title set [das-133]".to_owned(),
        "command browse-url-in-profile private | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        "html https://game.example/ {out}/game.html".to_owned(),
        "wait title game".to_owned(),
        "eval localStorage.setItem(\"settings\", \"private-1\")".to_owned(),
        read("private set"),
        "wait title private set [private-1]".to_owned(),
        // WebKit writes local storage to disk a moment after it is set.
        "sleep 1000".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    println!("{}", run_in_env(&out, false, &args, &first, &env));

    let archive = web.join("default/site-data.sealed");
    let sealed = std::fs::read(&archive).expect("the default profile's sealed site data");
    assert!(sealed.starts_with(b"edom-site"));
    let text = String::from_utf8_lossy(&sealed);
    assert!(!text.contains("das-133") && !text.contains("game.example"));
    assert!(!web.join("default/site-data.live").exists());
    assert!(!web.join("private/site-data.sealed").exists());
    // No plain files of any store are left under the home WebKit was given.
    let stores: Vec<PathBuf> = std::fs::read_dir(home.join("Library/WebKit"))
        .map(|apps| {
            apps.flatten()
                .flat_map(|app| {
                    std::fs::read_dir(app.path().join("WebsiteDataStore"))
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|store| store.path())
                })
                .collect()
        })
        .unwrap_or_default();
    assert!(stores.is_empty(), "left in plain: {stores:?}");

    let second = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        "html https://game.example/ {out}/game.html".to_owned(),
        "wait title game".to_owned(),
        read("again"),
        "wait title again [das-133]".to_owned(),
        "command browse-url-in-profile private | {base}/two.html".to_owned(),
        "wait title Fixture two".to_owned(),
        "wait loaded".to_owned(),
        "html https://game.example/ {out}/game.html".to_owned(),
        "wait title game".to_owned(),
        read("private again"),
        "wait title private again []".to_owned(),
        "quit".to_owned(),
    ]
    .join("\n");
    println!("{}", run_in_env(&out, false, &args, &second, &env));
    assert!(
        std::fs::read(&archive).unwrap() != sealed,
        "sealed again, anew"
    );
}

/// A site data test's own web directory, key and home (`CFFIXED_USER_HOME`, which WebKit
/// and edom follow): nothing of the owner's is read or written (WV-0059, WV-0071).
struct SiteRuns {
    out: PathBuf,
    web: PathBuf,
    home: PathBuf,
}

impl SiteRuns {
    fn new(test: &str) -> SiteRuns {
        let out = out_dir(test);
        let web = out.join("web");
        let home = out.join("home");
        std::fs::create_dir_all(home.join("Library")).unwrap();
        std::fs::write(
            out.join("game.html"),
            "<!doctype html><title>game</title><p>A game that keeps its settings.</p>",
        )
        .unwrap();
        // A page that writes local storage every 20 ms for as long as it is open.
        std::fs::write(
            out.join("ticker.html"),
            "<!doctype html><title>ticker</title><p>Counting.</p><script>\
             let n = +(localStorage.getItem('n') || 0); \
             setInterval(() => { n++; localStorage.setItem('n', String(n)); }, 20);\
             </script>",
        )
        .unwrap();
        SiteRuns { out, web, home }
    }

    /// One run of edom keeping `default`'s site data, with `steps`; what it printed to
    /// standard output and to standard error.
    fn run(&self, steps: &[String]) -> (String, String) {
        let web_dir = self.web.display().to_string();
        let args = [
            "--web-dir",
            web_dir.as_str(),
            "--web-test-key",
            TEST_KEY,
            "--web-keep-site-data",
        ];
        let env = [("CFFIXED_USER_HOME", self.home.as_path())];
        let (stdout, stderr) = run_in_env_full(&self.out, false, &args, &steps.join("\n"), &env);
        println!("{stdout}\n--- stderr\n{stderr}");
        (stdout, stderr)
    }

    /// The stores WebKit keeps in plain under the test's home.
    fn plain_stores(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.home.join("Library/WebKit"))
            .map(|apps| {
                apps.flatten()
                    .flat_map(|app| {
                        std::fs::read_dir(app.path().join("WebsiteDataStore"))
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|store| store.path())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// After a run: sealed, nothing plain left, and nothing plain written again by a
    /// WebKit process that outlived edom.
    fn assert_sealed(&self) {
        assert!(self.web.join("default/site-data.sealed").exists());
        assert!(!self.web.join("default/site-data.live").exists());
        assert!(self.plain_stores().is_empty(), "{:?}", self.plain_stores());
        std::thread::sleep(Duration::from_secs(2));
        assert!(
            self.plain_stores().is_empty(),
            "written after edom ended: {:?}",
            self.plain_stores()
        );
    }
}

/// The steps that open `origin` with the game page in `default`.
fn open_game(origin: &str) -> Vec<String> {
    vec![
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        format!("html https://{origin}/ {{out}}/game.html"),
        "wait title game".to_owned(),
    ]
}

/// Steps that set `key` to `value` in local storage and in IndexedDB, and wait until both
/// are done as far as the page can tell.
fn write_site_data(key: &str, value: &str) -> Vec<String> {
    vec![
        format!("eval localStorage.setItem({key:?}, {value:?})"),
        format!(
            "eval document.title = \"ls \" + (localStorage.getItem({key:?}) || \"\") + \" end\""
        ),
        format!("wait title ls {value} end"),
        format!(
            "eval (() => {{ const r = indexedDB.open(\"game\", 1); \
             r.onupgradeneeded = () => r.result.createObjectStore(\"s\"); \
             r.onsuccess = () => {{ const tx = r.result.transaction(\"s\", \"readwrite\"); \
             tx.objectStore(\"s\").put({value:?}, {key:?}); \
             tx.oncomplete = () => {{ document.title = \"idb put end\"; }}; }}; }})()"
        ),
        "wait title idb put end".to_owned(),
    ]
}

/// Steps that read `key` back from local storage and IndexedDB and wait for `value` in
/// both.
fn read_site_data(key: &str, value: &str) -> Vec<String> {
    vec![
        format!(
            "eval document.title = \"ls \" + (localStorage.getItem({key:?}) || \"\") + \" end\""
        ),
        format!("wait title ls {value} end"),
        format!(
            "eval (() => {{ const r = indexedDB.open(\"game\", 1); \
             r.onupgradeneeded = () => r.result.createObjectStore(\"s\"); \
             r.onsuccess = () => {{ const g = r.result.transaction(\"s\").objectStore(\"s\")\
             .get({key:?}); g.onsuccess = () => {{ document.title = \"idb \" + \
             (g.result || \"\") + \" end\"; }}; }}; }})()"
        ),
        format!("wait title idb {value} end"),
    ]
}

/// Local storage and IndexedDB written just before a quit are there at a restart: the next
/// start right after the last run has ended, as `restart-edom`'s.
// spec: web/browser#R98, web/browser#R198, web/browser#R200
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn site_data_written_just_before_a_quit_is_there_after_a_restart() {
    let runs = SiteRuns::new("site-data-quit-at-once");
    let mut first = open_game("arcade.example");
    first.extend(write_site_data("token", "login-1"));
    first.push("quit".to_owned());
    runs.run(&first);
    runs.assert_sealed();

    let mut second = open_game("arcade.example");
    second.extend(read_site_data("token", "login-1"));
    second.push("quit".to_owned());
    runs.run(&second);
    runs.assert_sealed();
}

/// Site data written seconds before a quit is there at a later start; an origin first
/// written in a run whose store was restored from the archive (as a site's once was) is there
/// at the restart after it, with the restored one.
// spec: web/browser#R98, web/browser#R198, web/browser#R200
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn site_data_written_seconds_before_a_quit_and_in_a_restored_store_is_kept() {
    let runs = SiteRuns::new("site-data-quit-later");
    let mut first = open_game("game.example");
    first.extend(write_site_data("settings", "das-133"));
    first.push("sleep 3000".to_owned());
    first.push("quit".to_owned());
    runs.run(&first);
    runs.assert_sealed();
    std::thread::sleep(Duration::from_secs(3));

    let mut second = open_game("game.example");
    second.extend(read_site_data("settings", "das-133"));
    second.extend(open_game("arcade.example"));
    second.extend(write_site_data("token", "login-2"));
    second.push("sleep 2000".to_owned());
    second.push("quit".to_owned());
    runs.run(&second);
    runs.assert_sealed();

    let mut third = open_game("arcade.example");
    third.extend(read_site_data("token", "login-2"));
    third.extend(open_game("game.example"));
    third.extend(read_site_data("settings", "das-133"));
    third.push("quit".to_owned());
    runs.run(&third);
    runs.assert_sealed();
}

/// A page that writes local storage until edom quits keeps at least what it had written
/// when the quit began: the views end before the store is sealed, and an archive is never
/// one taken while WebKit still wrote.
// spec: web/browser#R198, web/browser#R200
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_writing_until_the_quit_keeps_what_it_wrote() {
    let runs = SiteRuns::new("site-data-ticker");
    let first = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        "html https://ticker.example/ {out}/ticker.html".to_owned(),
        "wait title ticker".to_owned(),
        "sleep 3000".to_owned(),
        "eval document.title = \"seen \" + localStorage.getItem(\"n\") + \" end\"".to_owned(),
        "wait title end".to_owned(),
        "print title".to_owned(),
        "quit".to_owned(),
    ];
    let (stdout, stderr) = runs.run(&first);
    assert!(!stderr.contains("WebKit was still writing"), "{stderr}");
    runs.assert_sealed();
    let number = |output: &str, prefix: &str| -> u64 {
        let title = line(output, "title:");
        let at = title.find(prefix).expect(prefix) + prefix.len();
        title[at..]
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no number in {title:?}"))
    };
    let seen = number(&stdout, "seen ");
    // Timers of a page in a window not on the screen are slowed (about one a second).
    assert!(seen >= 2, "the page counted to {seen}");

    // Read with a page that does not count, so that nothing changes what was kept.
    let second = [
        "command browse-url {base}/index.html".to_owned(),
        "wait loaded".to_owned(),
        "html https://ticker.example/ {out}/game.html".to_owned(),
        "wait title game".to_owned(),
        "eval document.title = \"kept \" + localStorage.getItem(\"n\") + \" end\"".to_owned(),
        "wait title end".to_owned(),
        "print title".to_owned(),
        "quit".to_owned(),
    ];
    let (stdout, _) = runs.run(&second);
    let kept = number(&stdout, "kept ");
    assert!(kept >= seen, "kept {kept}, but the page had written {seen}");
}

/// What a page asks is asked in the minibuffer, with the page's origin, and WebKit gets the
/// answer later (P-01); the settings P-05 names are read back from the view.
// spec: web/browser#R106, web/browser#R107, web/browser#R108, web/browser#R109, web/browser#R110
// spec: web/browser-security#R1
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn dialogs_uploads_and_permissions_are_asked_in_the_minibuffer() {
    let out = out_dir("asks");
    std::fs::write(out.join("upload.txt"), "a statement\n").unwrap();
    let output = run_in(
        &out,
        true,
        &[],
        "command browse-url {base}/asks.html\n\
         wait title Fixture asks\n\
         wait loaded\n\
         print settings\n\
         eval document.getElementById('alert').click()\n\
         wait prompt says: Your session ends soon (RET)\n\
         print prompt\n\
         key RET\n\
         wait text alert done\n\
         eval document.getElementById('confirm').click()\n\
         wait prompt asks: Transfer 100? (y or n)\n\
         type y\n\
         key RET\n\
         wait text confirm true\n\
         eval document.getElementById('confirm').click()\n\
         wait prompt Transfer 100?\n\
         # Left without an answer: Cancel.\n\
         key C-g\n\
         wait text confirm false\n\
         eval document.getElementById('prompt').click()\n\
         wait prompt asks: Your name?\n\
         key RET\n\
         wait text prompt Ann\n\
         eval document.getElementById('file').click()\n\
         wait prompt wants a file to upload\n\
         key ESC d d i\n\
         type {out}/upload.txt\n\
         key RET\n\
         wait text file 1 upload.txt\n\
         print message\n\
         eval document.getElementById('notify').click()\n\
         wait 3000 text notifications denied\n\
         # The camera: the test binary is no bundle and says nothing of what it would use\n\
         # the camera for (NSCameraUsageDescription), and WebKit gives its pages no\n\
         # navigator.mediaDevices at all. Neither does the bundle (SEC-0053).\n\
         eval document.getElementById('camera').click()\n\
         sleep 1500\n\
         print prompt\n\
         key C-g\n\
         wait text camera \n\
         print text\n\
         quit\n",
    );
    println!("{output}");
    assert_eq!(
        line(&output, "settings:"),
        "fraud_warnings true inspectable false scripts_open_windows false"
    );
    let asked = line(&output, "prompt:");
    assert!(asked.starts_with("http://127.0.0.1:"), "{asked}");
    assert!(
        asked.contains("says: Your session ends soon (RET)"),
        "{asked}"
    );
    assert!(line(&output, "message:").contains("Uploading"));
    let camera = lines_of(&output, "prompt:")[1];
    assert!(
        camera.is_empty() || camera.contains("wants the camera: y / n / always"),
        "{camera}"
    );
    let text = &output[output.find("script: text:").expect("the page's text")..];
    assert!(
        text.contains("camera refused NotAllowedError") || text.contains("camera none"),
        "{text}"
    );
    assert!(!text.contains("camera granted"), "{text}");
    // Notifications are refused at once: WebKit asks an application nothing about them.
    assert!(text.contains("Notifications: permission denied"), "{text}");
}

/// A window a page opens after a click is a page of its own that keeps its opener, and
/// goes when it closes itself; one opened without a click is refused (P-04).
// spec: web/browser#R17, web/browser#R18, web/browser-security#R1
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_window_a_page_opens_gets_a_buffer_and_the_opener_stays() {
    let output = run(
        "popups",
        &[],
        "command browse-url-in-profile private | {base}/opener.html\n\
         wait title Fixture opener\n\
         wait loaded\n\
         wait text popup blocked\n\
         expect buffers 2\n\
         expect views 1\n\
         eval document.getElementById('open').click()\n\
         wait title Fixture popup\n\
         wait text has an opener\n\
         expect buffers 3\n\
         wait views 2\n\
         print url\n\
         print profile\n\
         print settings\n\
         command switch-to-buffer Fixture opener\n\
         wait title Fixture opener\n\
         wait text heard paid\n\
         command switch-to-buffer Fixture popup\n\
         wait title Fixture popup\n\
         eval document.getElementById('close').click()\n\
         wait buffers 2\n\
         wait views 1\n\
         wait title Fixture opener\n\
         eval document.getElementById('blank').click()\n\
         wait title Fixture two\n\
         wait url two.html?again\n\
         expect buffers 3\n\
         wait views 2\n\
         quit\n",
    );
    println!("{output}");
    assert!(line(&output, "url:").ends_with("/popup.html"));
    assert_eq!(line(&output, "profile:"), "private view private");
    assert_eq!(
        line(&output, "settings:"),
        "fraud_warnings true inspectable false scripts_open_windows false"
    );
}

/// A link the owner opens in a buffer of its own, with Command-click or `F`, is the page's
/// navigation, as Safari sends a Command-click's tab: WebKit says it is cross-site, the
/// other site's `SameSite=Strict` cookies stay home and the page is the referrer. The
/// owner's own load of that site, for comparison, is no site's and takes them all.
// spec: web/browser-security#R100
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_link_opened_in_a_buffer_of_its_own_is_the_pages_navigation() {
    let output = run(
        "own-buffer-link",
        &[],
        "command browse-url http://localhost:{port}/set-cookies.html\n\
         wait title Fixture cookies\n\
         wait loaded\n\
         command browse-url http://localhost:{port}/fetch-meta.html?owner\n\
         wait title Fixture meta owner\n\
         print title\n\
         command browse-url {base}/link-to-other-site.html?click\n\
         wait title Fixture link\n\
         wait loaded\n\
         command-click 200 200\n\
         wait message Opened in a new buffer\n\
         expect title Fixture link\n\
         # The only buffer this window has not shown is next.\n\
         key s-j\n\
         wait title Fixture meta click\n\
         print title\n\
         command browse-url {base}/link-to-other-site.html?hint\n\
         wait title Fixture link\n\
         wait loaded\n\
         key F\n\
         wait hints 1\n\
         key a\n\
         wait message Opened in a new buffer\n\
         key s-j\n\
         wait title Fixture meta hint\n\
         print title\n\
         quit\n",
    );
    println!("{output}");
    let titles = lines_of(&output, "title:");
    assert_eq!(titles.len(), 3, "{output}");
    assert!(
        titles[0].contains("site none cookies [lax=1; strict=1] referer none"),
        "{output}"
    );
    for title in &titles[1..] {
        assert!(
            title.contains("site cross-site cookies [lax=1] referer http://127.0.0.1:"),
            "{output}"
        );
    }
}

/// The mirror leaves out the values of fields that hold secrets, and of every field in the
/// private profile (P-11).
// spec: web/browser#R23, web/browser-security#R6
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn secrets_in_forms_stay_in_the_page() {
    let output = run(
        "secrets",
        &[],
        "command browse-url {base}/secrets.html\n\
         wait title Fixture secrets\n\
         wait loaded\n\
         wait text plain-colour-blue\n\
         # A \"show password\" toggle, and a typed card number.\n\
         eval const pw = document.getElementById('pw'); pw.type = 'text'; \
              pw.value = 'shown-hunter2'; pw.dispatchEvent(new Event('change', { bubbles: true })); \
              const card = document.getElementById('card'); card.value = '5500000000000004'; \
              card.dispatchEvent(new Event('change', { bubbles: true })); \
              const name = document.getElementById('name'); name.value = 'typed-name-value'; \
              name.dispatchEvent(new Event('change', { bubbles: true }));\n\
         wait 3000 nodes 1\n\
         sleep 800\n\
         dump {out}/default.txt\n\
         command browse-url-in-profile private | {base}/secrets.html\n\
         wait title Fixture secrets\n\
         wait loaded\n\
         wait text Notes\n\
         sleep 500\n\
         dump {out}/private.txt\n\
         quit\n",
    );
    println!("{output}");
    let default = std::fs::read_to_string(out_dir_of("secrets").join("default.txt")).unwrap();
    assert!(default.contains("typed-name-value"), "{default}");
    assert!(default.contains("plain-colour-blue"), "{default}");
    assert!(default.contains("plain-notes-value"), "{default}");
    for secret in [
        "4111111111111111",
        "5500000000000004",
        "expiry-month-12",
        "otp-123456",
        "new-secret-pw",
        "hunter2",
        // Masked by the page with `-webkit-text-security` (browser-security R6).
        "masked-pin-4321",
    ] {
        assert!(!default.contains(secret), "{secret} in\n{default}");
    }
    let private = std::fs::read_to_string(out_dir_of("secrets").join("private.txt")).unwrap();
    assert!(private.contains("Notes"), "{private}");
    for value in [
        "plain-name-value",
        "plain-colour-blue",
        "plain-notes-value",
        "4111111111111111",
        "hunter2",
    ] {
        assert!(!private.contains(value), "{value} in\n{private}");
    }
}

/// `s-r` and `<f5>` reload in every state, `s-R` from the server: the request of that one
/// says not to use what is cached (WV-0041).
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn command_r_reloads_and_command_shift_r_reloads_from_the_server() {
    let output = run(
        "reload",
        &[],
        "command browse-url {base}/headers.html\n\
         wait title Fixture headers\n\
         wait loaded\n\
         wait text load 1 cache-control\n\
         print text\n\
         key s-r\n\
         wait text load 2 cache-control\n\
         print text\n\
         key <f5>\n\
         wait text load 3 cache-control\n\
         print text\n\
         key s-R\n\
         wait text load 4 cache-control\n\
         wait text no-cache\n\
         print text\n\
         # In insert state too, while the page has the keyboard.\n\
         key i\n\
         wait state insert\n\
         print describe s-R\n\
         print describe s-r\n\
         key s-r\n\
         wait text load 5 cache-control\n\
         print text\n\
         quit\n",
    );
    println!("{output}");
    let texts: Vec<&str> = lines_of(&output, "text:");
    let load = |text: &str| -> usize {
        text.split("load ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    let loads: Vec<usize> = texts.iter().map(|t| load(t)).collect();
    assert_eq!(loads.len(), 5, "{output}");
    assert!(loads.windows(2).all(|w| w[1] > w[0]), "{loads:?}");
    // A plain reload does not ask past the cache; the one from the origin does.
    assert!(!texts[1].contains("no-cache"), "{}", texts[1]);
    assert!(texts[3].contains("no-cache"), "{}", texts[3]);
    assert!(line(&output, "describe s-R:").contains("browse-reload-from-origin"));
    assert!(line(&output, "describe s-r:").contains("browse-reload"));
    assert!(line(&output, "describe s-r:").contains("xwidget-webkit-mode-map, insert state"));
}

/// `C-g` in a field opens its text in a buffer; `C-c C-c` writes it back with the events a
/// page listens for; a contenteditable element gets its text; a password field is refused
/// (WV-0042).
// spec: web/browser#R112
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn c_g_edits_a_field_in_a_buffer_and_writes_it_back() {
    let output = run(
        "field-edit",
        &[],
        "command browse-url {base}/edit.html\n\
         wait title Fixture edit\n\
         wait loaded\n\
         wait text Fields to edit\n\
         eval document.getElementById('notes').focus()\n\
         key i\n\
         wait state insert\n\
         print describe C-g\n\
         key C-g\n\
         wait title *edit\n\
         expect text line two\n\
         expect state normal\n\
         key G A SPC\n\
         type three\n\
         key ESC\n\
         key C-c C-c\n\
         wait message Wrote the field back\n\
         expect title Fixture edit\n\
         wait text Notes now: line one / line two three after input change\n\
         # A contenteditable element.\n\
         eval document.getElementById('rich').focus()\n\
         key i\n\
         wait state insert\n\
         key C-g\n\
         wait title *edit\n\
         expect text Rich text\n\
         key A SPC\n\
         type edited\n\
         key ESC Z Z\n\
         wait message Wrote the field back\n\
         wait text Rich now: Rich text edited\n\
         # The field gone before writing back: said, and the buffer stays.\n\
         # (`eval` goes to the page shown, so the page removes the field itself.)\n\
         eval document.getElementById('notes').focus(); \
              setTimeout(() => document.getElementById('notes').remove(), 1500)\n\
         key i\n\
         wait state insert\n\
         key C-g\n\
         wait title *edit\n\
         sleep 2000\n\
         key C-c C-c\n\
         wait message not in the page any more\n\
         expect title *edit\n\
         key C-c C-k\n\
         wait title Fixture edit\n\
         # A password field: nothing opens.\n\
         eval document.getElementById('pw').focus()\n\
         key i\n\
         wait state insert\n\
         key C-g\n\
         wait message edom does not edit password\n\
         expect title Fixture edit\n\
         expect buffers 2\n\
         quit\n",
    );
    println!("{output}");
    assert!(line(&output, "describe C-g:").contains("web-edit-field"));
}

// ----- Safari web extensions (WV-0035 to WV-0040) -------------------------------------------

/// The files of a tiny Safari web extension, written for the test: a content script that
/// marks the page and talks to its background, a background that answers, opens a tab
/// and tells the active tab when the popup opened, and a popup page.
const TEST_EXTENSION: [(&str, &str); 5] = [
    (
        "manifest.json",
        r#"{
  "manifest_version": 3,
  "name": "edom test extension",
  "version": "1.0",
  "permissions": ["tabs"],
  "host_permissions": ["http://127.0.0.1/*"],
  "background": { "scripts": ["background.js"] },
  "content_scripts": [
    { "matches": ["http://127.0.0.1/*"], "js": ["content.js"], "run_at": "document_idle" }
  ],
  "action": { "default_title": "edom test", "default_popup": "popup.html" }
}
"#,
    ),
    (
        "background.js",
        r#"browser.runtime.onMessage.addListener((message, sender) => {
  if (message === 'ping') {
    return Promise.resolve('pong to tab ' + (sender.tab ? 'yes' : 'no'));
  }
  if (message && message.open) {
    return browser.tabs.create({ url: message.open }).then(tab => 'opened ' + tab.id);
  }
  if (message && message.update) {
    return browser.tabs.update(sender.tab.id, { url: message.update }).then(() => 'updated');
  }
  if (message === 'popup-open') {
    return browser.tabs.query({ active: true, currentWindow: true }).then(tabs => {
      for (const tab of tabs) browser.tabs.sendMessage(tab.id, 'popup shown over ' + tab.title);
      return 'active tabs ' + tabs.length;
    });
  }
});
"#,
    ),
    (
        "content.js",
        r#"const mark = text => {
  const p = document.createElement('p');
  p.textContent = text;
  document.body.appendChild(p);
};
document.documentElement.dataset.edomExtension = 'injected';
mark('content script injected');
browser.runtime.sendMessage('ping').then(reply => mark('background says ' + reply));
if (location.search.includes('open')) {
  browser.runtime.sendMessage({ open: location.origin + '/two.html?from-extension' })
    .then(reply => mark('background ' + reply));
}
browser.runtime.onMessage.addListener(message => mark('extension says ' + message));
if (location.search.includes('update-local')) {
  browser.runtime.sendMessage({ update: 'http://localhost:' + location.port + '/two.html?from-update' });
}
if (location.search.includes('update-granted')) {
  browser.runtime.sendMessage({ update: location.origin + '/two.html?from-update' });
}
"#,
    ),
    (
        "popup.html",
        r#"<!doctype html><html><head><meta charset=utf-8><title>edom popup</title>
<script src="popup.js"></script></head><body><p id=status>popup</p><input id=field></body></html>
"#,
    ),
    (
        "popup.js",
        r#"browser.runtime.sendMessage('popup-open').then(reply => {
  document.getElementById('status').textContent = reply;
});
"#,
    ),
];

/// `apps/<name>.app/Contents/PlugIns/<name>.appex` under `out`, holding the test extension
/// with the bundle identifier `id`, signed ad hoc; with `tamper`, a file is changed after
/// signing, so that its signature is no longer valid.
fn test_extension_app(out: &Path, name: &str, id: &str, tamper: bool) -> PathBuf {
    extension_app(out, name, id, tamper, &TEST_EXTENSION)
}

/// [`test_extension_app`] with the extension's `files`.
fn extension_app(
    out: &Path,
    name: &str,
    id: &str,
    tamper: bool,
    files: &[(&str, &str)],
) -> PathBuf {
    let apps = out.join("apps");
    let appex = apps
        .join(format!("{name}.app"))
        .join("Contents/PlugIns")
        .join(format!("{name}.appex"));
    let resources = appex.join("Contents/Resources");
    std::fs::create_dir_all(&resources).expect("the extension's directory");
    std::fs::write(
        appex.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>{id}</string>\
             <key>CFBundleName</key><string>{name}</string>\
             <key>CFBundleDisplayName</key><string>{name}</string>\
             <key>CFBundleShortVersionString</key><string>1.0</string>\
             <key>CFBundlePackageType</key><string>XPC!</string>\
             <key>NSExtension</key><dict><key>NSExtensionPointIdentifier</key>\
             <string>com.apple.Safari.web-extension</string></dict>\
             </dict></plist>\n"
        ),
    )
    .expect("the Info.plist is written");
    for (file, text) in files {
        std::fs::write(resources.join(file), text).expect("the extension's file is written");
    }
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&appex)
        .output()
        .expect("codesign runs");
    assert!(
        signed.status.success(),
        "codesign: {}",
        String::from_utf8_lossy(&signed.stderr)
    );
    if tamper {
        std::fs::write(
            resources.join("content.js"),
            "mark('changed after signing');",
        )
        .expect("the file is changed");
    }
    apps
}

/// A Safari web extension, found in an application and enabled in the minibuffer, runs in
/// the pages: its content script is injected and talks to its background, `tabs.create`
/// opens a page buffer, its popup is shown over the page with the keyboard and goes with
/// ESC; one whose signature is broken is refused.
// spec: web/browser#R133, web/browser#R134, web/browser#R135, web/browser#R136, web/browser#R137
// spec: web/browser#R138
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_safari_web_extension_runs_in_the_pages_once_enabled() {
    let out = out_dir("extensions");
    let apps = test_extension_app(&out, "EdomTest", "org.edom.test.extension", false);
    test_extension_app(&out, "Broken", "org.edom.test.broken", true);
    let apps = apps.display().to_string();
    let output = run_in(
        &out,
        true,
        &["--web-extension-apps", &apps],
        "sleep 500\n\
         print extensions\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         sleep 800\n\
         # Not enabled: nothing is injected.\n\
         expect notext content script injected\n\
         command web-extension-enable\n\
         wait prompt Enable web extension\n\
         print prompt\n\
         key RET\n\
         wait prompt Grant all and enable it for those sites\n\
         print prompt\n\
         type y\n\
         key RET\n\
         wait message runs in the default profile\n\
         print extensions\n\
         command browse-reload\n\
         wait 8000 text background says pong to tab yes\n\
         print text\n\
         # tabs.create: a page buffer of its own.\n\
         command browse-url {base}/index.html?open\n\
         wait title Fixture two\n\
         wait url two.html?from-extension\n\
         # The scratch buffer, the minibuffer, the page and the new one.\n\
         expect buffers 4\n\
         wait views 2\n\
         command switch-to-buffer Fixture one\n\
         wait title Fixture one\n\
         wait text background opened\n\
         # The popup: over the page, with the keyboard, and the active tab is this one.\n\
         command web-extension-popup\n\
         wait popup yes\n\
         wait 8000 text extension says popup shown over Fixture one\n\
         print popup\n\
         key ESC\n\
         wait popup no\n\
         wait focus host\n\
         print popup\n\
         quit\n",
    );
    println!("{output}");
    let listed = lines_of(&output, "extensions:");
    assert!(
        listed[0].contains("org.edom.test.broken enabled false")
            && listed[0].contains("signature is not valid"),
        "{}",
        listed[0]
    );
    assert!(
        listed[0].contains("org.edom.test.extension enabled false running []"),
        "{}",
        listed[0]
    );
    assert!(
        listed[1].contains("org.edom.test.extension enabled true running [\"default\"]"),
        "{}",
        listed[1]
    );
    let asked = lines_of(&output, "prompt:");
    assert!(
        asked[0].starts_with("Enable web extension:"),
        "{}",
        asked[0]
    );
    assert!(
        asked[1].contains("asks for permissions tabs")
            && asked[1].contains("http://127.0.0.1/*")
            && asked[1].contains("signed ad hoc"),
        "{}",
        asked[1]
    );
    let popups = lines_of(&output, "popup:");
    assert!(
        popups[0].starts_with("org.edom.test.extension url webkit-extension://")
            && popups[0].contains("/popup.html")
            && popups[0].ends_with("keys true"),
        "{}",
        popups[0]
    );
    assert_eq!(popups[1], "none");
}

/// An extension's `tabs.update` goes where its own new tabs may (R60): not to a host of
/// the owner's network it was not granted, whatever the tab shows (a page of the owner's
/// network here), and to one it was.
// spec: web/browser-security#R86
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn an_extensions_tab_update_goes_where_its_own_tabs_may() {
    let out = out_dir("extension-tab-update");
    let apps = test_extension_app(&out, "EdomTest", "org.edom.test.extension", false);
    let apps = apps.display().to_string();
    let output = run_in(
        &out,
        true,
        &["--web-extension-apps", &apps],
        "sleep 500\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         command web-extension-enable\n\
         wait prompt Enable web extension\n\
         key RET\n\
         wait prompt Grant all and enable it for those sites\n\
         type y\n\
         key RET\n\
         wait message runs in the default profile\n\
         command browse-url {base}/index.html?update-local\n\
         wait 8000 message may not open a page on your network\n\
         print message\n\
         sleep 500\n\
         expect url index.html?update-local\n\
         command browse-url {base}/index.html?update-granted\n\
         wait 8000 url two.html?from-update\n\
         quit\n",
    );
    println!("{output}");
    assert!(
        line(&output, "message:").starts_with(
            "edom test extension may not open a page on your network: http://localhost:"
        ),
        "{output}"
    );
}

/// Saving in the window, typed as a person types: `:w`, `:update`, `:x`, `:wq`, `C-x C-s`,
/// on a file typed into in insert state, in one window, after `SPC .` and with a split.
/// Each writes the file and says so.
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn saving_from_ex_and_save_buffer_in_the_window() {
    let out = out_dir("ex-write");
    // Outside the checkout, whose .envrc would have edom ask whether to trust it.
    let dir = std::env::temp_dir().join(format!("edom-ex-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let one = dir.join("one.txt");
    let two = dir.join("two.txt");
    std::fs::write(&one, "one\n").unwrap();
    std::fs::write(&two, "two\n").unwrap();
    let script = format!(
        "command find-file {one}\n\
         wait title one.txt\n\
         {a}\
         expect message Wrote\n\
         {b}\
         expect message Wrote\n\
         {update_unchanged}\
         {open_two}\
         wait title two.txt\n\
         {c}\
         expect message Wrote\n\
         {split}\
         {d}\
         expect message Wrote\n\
         {e}\
         expect message Wrote\n\
         {f}\
         expect message Wrote\n\
         # Every one of them is in *Messages* (decision 0026).\n\
         key SPC h e\n\
         wait title *Messages*\n\
         expect text Wrote {one}: 1 lines, 6 bytes\n\
         expect text Wrote {two}\n\
         quit\n",
        one = one.display(),
        two = two.display(),
        a = slowly("i A ESC : w RET"),
        b = slowly("A B ESC : u p d a t e RET"),
        update_unchanged = slowly(": u p d a t e RET"),
        open_two = slowly("SPC . t w o . t x t RET"),
        c = slowly("i C ESC C-x C-s"),
        split = slowly("C-w v"),
        d = slowly("i D ESC : w RET"),
        // `:x` writes and closes the split; `:wq` from a split again.
        e = slowly("i E ESC : x RET"),
        f = slowly("C-w v i F ESC : w q RET"),
    );
    run_in(&out, true, &[], &script);
    assert_eq!(std::fs::read_to_string(&one).unwrap(), "AoneB\n");
    // Each window keeps its own point, so where each letter went depends on the window.
    let mut written: Vec<char> = std::fs::read_to_string(&two).unwrap().chars().collect();
    written.sort_unstable();
    assert_eq!(written, ['\n', 'C', 'D', 'E', 'F', 'o', 't', 'w']);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Keys one at a time, with a pause after each, as a person types them.
fn slowly(keys: &str) -> String {
    keys.split_whitespace()
        .map(|key| format!("key {key}\nsleep 60\n"))
        .collect()
}

#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn visual_insert_in_the_window() {
    let out = out_dir("visual-insert");
    let dir = std::env::temp_dir().join(format!("edom-visual-insert-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("lines.txt");
    std::fs::write(&file, "  alpha\n  beta\n  gamma\n  delta\n").unwrap();
    // `hold V` for longer than edom's repeat delay, let go as `v` (Shift first): the
    // press entered visual line state, so it is not repeated (EV-0023).
    let script = format!(
        "command find-file {file}\n\
         wait title lines.txt\n\
         {linewise}\
         {block}\
         {append}\
         {down}\
         hold V\n\
         sleep 400\n\
         lift v\n\
         sleep 100\n\
         expect state visual\n\
         {held}\
         {write}\
         # The RET that runs `:w`, held: it closed the prompt, so it does not go on as\n\
         # a motion that clears \"Wrote ...\".\n\
         hold RET\n\
         sleep 400\n\
         lift RET\n\
         expect message Wrote\n\
         quit\n",
        file = file.display(),
        linewise = slowly("V j I X ESC"),
        block = slowly("g g 0 l l l C-v j j I Y ESC"),
        append = slowly("g g 0 C-v j j $ A Z ESC"),
        down = slowly("g g j j j"),
        held = slowly("k I W ESC"),
        write = slowly(": w"),
    );
    run_in(&out, true, &["--key-repeat", "180,20"], &script);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "  XYalphaZ\n  XYbetaZ\n  WgYammaZ\n  Wdelta\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Block and linewise inserts in the window with the Lisp runtime, as the owner runs edom:
/// his configuration when `EDOM_OWNER_CONFIG` names one (copied into a home of the test's),
/// keys typed one at a time, text the system inserts through the view's `insertText:`,
/// and `DEL` before the column (EV-0039).
// spec: input/evil#R157
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn block_and_linewise_inserts_with_lisp_in_the_window() {
    let out = out_dir("block-insert-lisp");
    let dir = std::env::temp_dir().join(format!("edom-block-insert-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    if let Some(source) = std::env::var_os("EDOM_OWNER_CONFIG").map(PathBuf::from) {
        let to = home.join(".edom");
        std::fs::create_dir_all(&to).unwrap();
        for entry in std::fs::read_dir(&source).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }
    let file = dir.join("lines.txt");
    std::fs::write(&file, "    alpha\n    beta\n    gamma\n").unwrap();
    let script = format!(
        "command find-file {file}\n\
         wait title lines.txt\n\
         print describe s-f\n\
         {block}\
         insert yz\n\
         sleep 100\n\
         {esc}\
         {linewise}\
         {indent}\
         {write}\
         quit\n",
        file = file.display(),
        block = slowly("g g 0 l l l l C-v j j I x"),
        esc = slowly("ESC"),
        linewise = slowly("V j j A ; ESC"),
        indent = slowly("g g 0 l l l l C-v j j I DEL DEL ESC"),
        write = slowly(": w RET"),
    );
    let init_home = home.display().to_string();
    let output = run_in_env(
        &out,
        true,
        &["--lisp", "--init-home", &init_home],
        &script,
        &[("HOME", &home)],
    );
    // The owner's keys were loaded: his `s-f`.
    if std::env::var_os("EDOM_OWNER_CONFIG").is_some() {
        assert!(output.contains("fill-paragraph"), "{output}");
    }
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "  xyzalpha;\n  xyzbeta;\n  xyzgamma;\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A page that goes to a PDF shows it in a PDF buffer in the page's place (WV-0054,
/// replacing WV-0044's viewer): the PDF is downloaded with the page's store, PDFKit reads
/// its text, the keys move edom's cursor over it, `v` and a motion select and `y` copies
/// into edom's kill ring (never the system pasteboard), `/` finds text, and `C-o` returns
/// to the page and kills the PDF buffer (leaving `*scratch*`, the page and the minibuffer
/// the search made). `}` goes to the next paragraph's start and `v } y` copies to the end
/// of the paragraph the cursor is in (WV-0060). Snapshots of the PDF view with the cursor
/// and with a selection are drawn by the view itself into a bitmap.
/// The page shows the PDF with WebKit's viewer first; `web-pdf-open` opens it in edom's
/// (spec/web/browser-security.md#R22).
// spec: web/pdf#R56, web/pdf#R57, web/pdf#R58, web/pdf#R68, web/browser-security#R22
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_pdf_from_a_page_opens_in_a_pdf_buffer_with_a_cursor() {
    let output = run(
        "pdf",
        &[],
        "command browse-url {base}/paras.html\n\
         wait title Fixture paragraphs\n\
         wait loaded\n\
         eval location.href = 'paper.pdf'\n\
         wait title paper.pdf\n\
         command web-pdf-open\n\
         wait pdf 2\n\
         print pdf\n\
         expect placed\n\
         snapshot {out}/pdf-cursor.png\n\
         key w\n\
         print pdf\n\
         key v e\n\
         print pdf\n\
         snapshot {out}/pdf-selection.png\n\
         key y\n\
         wait kill beta\n\
         expect state normal\n\
         key }\n\
         print pdf\n\
         key v } y\n\
         wait kill and ends on this line.\n\
         key /\n\
         type another paragraph\n\
         key RET\n\
         wait message 1 of 1\n\
         print pdf\n\
         key C-o\n\
         wait title paper.pdf\n\
         expect buffers 3\n\
         quit\n",
    );
    assert!(output.contains("ok   snapshot"), "{output}");
    assert!(output.contains("char Some('b')"), "{output}");
}

/// A PDF file opens in a PDF buffer with find-file.
// spec: web/pdf#R56, web/pdf#R57, web/pdf#R58, web/pdf#R68
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_pdf_file_opens_in_a_pdf_buffer() {
    let out = out_dir("pdf-file");
    std::fs::write(out.join("paper.pdf"), text_pdf()).expect("the PDF is written");
    let output = run_in(
        &out,
        true,
        &[],
        "command find-file {out}/paper.pdf\n\
         wait pdf 2\n\
         key G\n\
         print pdf\n\
         key + =\n\
         key S\n\
         print pdf\n\
         quit\n",
    );
    assert!(output.contains("char Some('A')"), "{output}");
}

/// Image files open with find-file, and one that is no image says so.
// spec: web/pdf#R129, web/pdf#R130
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn an_image_file_opens_in_an_image_buffer() {
    let out = out_dir("image-file");
    let file = std::fs::File::create(out.join("red.png")).expect("the image is made");
    let mut encoder = png::Encoder::new(file, 64, 32);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(&[220, 20, 20].repeat(64 * 32)))
        .expect("the image is written");
    // The same picture in the other formats macOS writes, made by its own tool.
    let mut script =
        String::from("command find-file {out}/red.png\nwait pdf 1\nsleep 1000\nprint pdf\n");
    for (format, ext) in [
        ("jpeg", "jpg"),
        ("gif", "gif"),
        ("tiff", "tiff"),
        ("bmp", "bmp"),
    ] {
        let made = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", format])
            .arg(out.join("red.png"))
            .arg("--out")
            .arg(out.join(format!("red.{ext}")))
            .output()
            .expect("sips runs");
        assert!(made.status.success(), "{made:?}");
        script.push_str(&format!(
            "command find-file {{out}}/red.{ext}\nwait pdf 1\n"
        ));
    }
    std::fs::write(out.join("broken.png"), "no image").expect("written");
    script.push_str(
        "command find-file {out}/broken.png\n\
         wait message not an image\n\
         quit\n",
    );
    let output = run_in(&out, true, &[], &script);
    assert!(output.contains("zoom Some(100)"), "{output}");
    // No pixels are checked: the snapshot (`cacheDisplayInRect:`) leaves a PDF view's images
    // white, though the window server shows them (WV-0077).
}

/// A PDF file rewritten while it is shown (as a build rewrites it) is shown again in the
/// same view, with the cursor where it was (TEX-0002).
// spec: web/pdf#R121, web/pdf#R122
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_pdf_file_rewritten_is_shown_again_where_it_was() {
    let out = out_dir("pdf-reload");
    let path = out.join("paper.pdf");
    std::fs::write(&path, text_pdf()).expect("the PDF is written");
    // A later build adds a third page, written as pdfTeX writes: in place, once the script
    // says the first is shown (its dump).
    let shown = out.join("shown.txt");
    let _ = std::fs::remove_file(&shown);
    let rewrite = {
        let (path, shown) = (path.clone(), shown.clone());
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            while !shown.exists() && start.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let pages: [&[(u32, u32, &str)]; 3] = [
                &[(72, 700, "Alpha beta gamma delta, again.")],
                &[(72, 700, "The second page has text.")],
                &[(72, 700, "A third page now.")],
            ];
            std::fs::write(&path, pdf_of(&pages)).expect("the PDF is rewritten");
        })
    };
    let output = run_in(
        &out,
        true,
        &[],
        &format!(
            "command find-file {}\n\
             wait pdf 2\n\
             key J\n\
             print pdf\n\
             dump {}\n\
             wait 20000 pdf 3\n\
             print pdf\n\
             quit\n",
            path.display(),
            shown.display()
        ),
    );
    rewrite.join().unwrap();
    assert!(
        output.contains("pages 3 arrived 3 page 1 cursor 1:"),
        "{output}"
    );
    assert!(output.contains("failed None"), "{output}");
}

/// `share` opens the system's share picker (WV-0056): for a page, its address; for a PDF
/// from the web, a copy of the file under the name the server suggested. Nothing is
/// chosen in the picker, so nothing is sent; the pickers go with the window.
#[test]
#[ignore = "opens a window and the share picker; run with `just test-web`"]
fn share_opens_the_picker_for_a_page_and_a_pdf() {
    let output = run(
        "share",
        &[],
        "command browse-url {base}/paras.html\n\
         wait title Fixture paragraphs\n\
         wait loaded\n\
         command share\n\
         print shares\n\
         print message\n\
         eval location.href = 'paper.pdf'\n\
         wait title paper.pdf\n\
         # WebKit's viewer shows it first; edom's PDF buffer is asked for\n\
         # (spec/web/browser-security.md#R22).\n\
         command web-pdf-open\n\
         wait pdf 2\n\
         command share\n\
         print shares\n\
         print message\n\
         quit\n",
    );
    assert!(output.contains("shares: open 1"), "{output}");
    assert!(output.contains("staged paper.pdf"), "{output}");
}

/// `{` and `}` move a page's cursor by paragraphs (block-level text elements), passing
/// over hidden and empty ones and taking a `p` in an `li` as one; in visual state they
/// move the selection's end.
// spec: web/browser#R77, web/browser#R79
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn paragraphs_move_a_pages_cursor() {
    let at = "eval document.title = 'at:' + getSelection().focusNode.parentElement.id\n";
    let output = run(
        "web-paragraphs",
        &[],
        &format!(
            "command browse-url {{base}}/paras.html\n\
             wait title Fixture paragraphs\n\
             wait loaded\n\
             key }} }}\n\
             {at}\
             wait title at:one\n\
             key }}\n\
             {at}\
             wait title at:item\n\
             key 2 }}\n\
             {at}\
             wait title at:last\n\
             key {{\n\
             {at}\
             wait title at:quote\n\
             key v }}\n\
             eval document.title = 'sel:' + getSelection().toString()\n\
             wait title sel:A quoted paragraph\n\
             key ESC\n\
             quit\n"
        ),
    );
    assert!(output.contains("ok   wait"), "{output}");
}

// spec: web/browser#R121, web/browser#R122
#[test]
#[ignore = "compiles a rule list with WebKit; run with `just test-web`"]
fn webkit_takes_the_local_network_rule_list() {
    // WebKit's rule compiler is the judge of what its URL filters may contain: the list
    // that keeps public pages off the local network must compile (P-17, SEC-0070), in a
    // store of the test's own.
    use std::process::Stdio;
    let store = out_dir("local-network-rules");
    let program = std::env::var_os("EDOM_WEB_SHELL")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_edom-shell")));
    let compile = |json: &str| {
        let mut child = Command::new(&program)
            .arg("--compile-rule-list")
            .arg(&store)
            .arg(edom_webview::guard::local_network_rules_id())
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the shell starts");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(json.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let compiled = compile(&edom_webview::guard::local_network_rules());
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    // And the compiler is not one that takes anything.
    let refused = compile(r#"[{"trigger":{"url-filter":"a|b"},"action":{"type":"block"}}]"#);
    assert!(!refused.status.success());
}

// ----- a password manager's extension, as the test imagines one -----------------------------

/// The files of an extension that behaves on a login page as a commercial password
/// manager's does (read from its Safari extension's scripts, not run): a script in the page's own world that answers
/// `navigator.credentials.get` through the extension, a content script that marks every
/// field with `data-pm-*` attributes, puts an icon after the field that gets the
/// focus and a frame of the extension's own (`webui.html?type=autofill-dropdown`) in a
/// closed shadow root on the root element, and asks its background about every change of
/// a field; a passkey request shows a confirmation frame, or with `?window` in the page's
/// address a window of its own, which confirms by itself. The content script keeps its
/// numbers in `data-autofill-*` attributes of the root element.
const AUTOFILL_EXTENSION: [(&str, &str); 6] = [
    (
        "manifest.json",
        r#"{
  "manifest_version": 3,
  "name": "edom autofill test",
  "version": "1.0",
  "permissions": ["tabs"],
  "host_permissions": ["http://127.0.0.1/*", "https://login.example/*"],
  "background": { "scripts": ["background.js"] },
  "content_scripts": [
    { "matches": ["http://127.0.0.1/*", "https://login.example/*"], "js": ["page.js"], "run_at": "document_start",
      "world": "MAIN" },
    { "matches": ["http://127.0.0.1/*", "https://login.example/*"], "js": ["content.js"], "run_at": "document_end" }
  ],
  "web_accessible_resources": [
    { "resources": ["webui.html", "webui.js"], "matches": ["<all_urls>"] }
  ]
}
"#,
    ),
    (
        "page.js",
        r#"(() => {
  document.documentElement.dataset.autofillPage = 'main world';
  const proto = Object.getPrototypeOf(navigator.credentials);
  const original = proto.get;
  let next = 0;
  Object.defineProperty(proto, 'get', { value: function (options) {
    if (!options || !options.publicKey) return original.call(this, options);
    const id = ++next;
    return new Promise((resolve, reject) => {
      const answer = event => {
        const reply = JSON.parse(event.detail);
        if (reply.id !== id) return;
        document.removeEventListener('autofill-content-to-page', answer);
        if (reply.credential) resolve({ id: reply.credential, type: 'public-key' });
        else reject(new DOMException('refused', 'NotAllowedError'));
      };
      document.addEventListener('autofill-content-to-page', answer);
      document.dispatchEvent(new CustomEvent('autofill-page-to-content',
        { detail: JSON.stringify({ id }) }));
    });
  } });
})();
"#,
    ),
    (
        "content.js",
        r#"const root = document.documentElement;
root.dataset.autofillBase = browser.runtime.getURL('');
const stats = { focus: 0, inputs: 0, replies: 0, total: 0, max: 0, loaded: [] };
const save = () => { root.dataset.autofillStats = JSON.stringify(stats); };
let host = null;
let shadow = null;
let dropdown = null;
const card = (type, token) => {
  if (!host) {
    host = document.createElement('div');
    host.dataset.pmcreated = '1';
    host.style.cssText = 'position: fixed; top: 0; left: 0; z-index: 2147483646;';
    shadow = host.attachShadow({ mode: 'closed' });
    root.appendChild(host);
  }
  const frame = document.createElement('iframe');
  frame.src = browser.runtime.getURL('webui.html') + '?type=' + type + '&token=' + token;
  frame.setAttribute('aria-label', 'autofill webcard');
  frame.style.cssText = 'width: 300px; height: 120px; border: 0;';
  shadow.appendChild(frame);
  return frame;
};
const mark = (input, i) => {
  input.setAttribute('data-pm-rid', String(Math.random()).slice(2, 10));
  input.setAttribute('data-pm-classification', input.type === 'password' ? 'password' : 'email');
  input.setAttribute('data-pm-label', 'field ' + i);
};
document.addEventListener('focusin', event => {
  const input = event.target;
  if (input.localName !== 'input') return;
  stats.focus++;
  document.querySelectorAll('input').forEach(mark);
  const next = input.nextElementSibling;
  if (!next || !next.dataset.pmcreated) {
    const icon = document.createElement('span');
    icon.dataset.pmcreated = '1';
    icon.className = 'autofill-icon';
    input.after(icon);
  }
  if (!dropdown) dropdown = card('autofill-dropdown', 'dropdown');
  const rect = input.getBoundingClientRect();
  host.style.setProperty('top', rect.bottom + 'px');
  host.style.setProperty('left', rect.left + 'px');
  browser.runtime.sendMessage({ kind: 'focus' }).then(() => { stats.focusReply = Math.round(performance.now()); save(); });
  save();
}, true);
document.addEventListener('input', event => {
  const input = event.target;
  if (input.localName !== 'input') return;
  const started = performance.now();
  stats.inputs++;
  save();
  input.setAttribute('data-pm-label', 'typed ' + input.value.length);
  input.style.setProperty('background-position', (input.value.length % 7) + 'px center');
  input.classList.toggle('autofill-busy');
  if (host) host.style.setProperty('height', (40 + input.value.length) + 'px');
  if (dropdown && dropdown.contentWindow) {
    dropdown.contentWindow.postMessage({ typed: input.value.length }, '*');
  }
  browser.runtime.sendMessage({ kind: 'input', chars: input.value.length }).then(() => {
    const took = performance.now() - started;
    stats.replies++;
    stats.total += took;
    stats.max = Math.max(stats.max, took);
    save();
  }, error => {
    stats.error = String(error);
    save();
  });
}, true);
const frames = new Map();
document.addEventListener('autofill-page-to-content', event => {
  const { id } = JSON.parse(event.detail);
  const window = location.search.includes('window');
  browser.runtime.sendMessage({ kind: 'passkey', id, window }).then(reply => {
    if (reply && reply.shown === 'frame') frames.set(id, card('webauthn-get-confirmation', id));
  });
});
browser.runtime.onMessage.addListener(message => {
  if (message.kind === 'loaded') {
    stats.loaded.push(message.type);
    const p = document.createElement('p');
    p.textContent = 'frame loaded ' + message.type;
    document.body.appendChild(p);
    save();
  } else if (message.kind === 'confirmed') {
    const frame = frames.get(message.id);
    if (frame) frame.remove();
    document.dispatchEvent(new CustomEvent('autofill-content-to-page',
      { detail: JSON.stringify({ id: message.id, credential: message.credential }) }));
  }
});
save();
stats.pings = [];
if (location.search.includes("ping")) setInterval(() => { const t = Math.round(performance.now()); browser.runtime.sendMessage({ kind: 'focus' }).then(() => { stats.pings.push(t + ':' + Math.round(performance.now() - t)); save(); }); }, 700);
"#,
    ),
    (
        "background.js",
        r#"const pending = new Map();
browser.runtime.onMessage.addListener((message, sender) => {
  switch (message.kind) {
    case 'focus':
    case 'input':
      return Promise.resolve({ suggestions: 1 });
    case 'passkey':
      pending.set(String(message.id), sender.tab.id);
      if (message.window) {
        return browser.windows.create({ type: 'popup', url: browser.runtime.getURL('webui.html') +
          '?type=webauthn-get-confirmation&token=' + message.id }).then(() => ({ shown: 'window' }));
      }
      return Promise.resolve({ shown: 'frame' });
    case 'webui':
      if (sender.tab && message.framed) {
        browser.tabs.sendMessage(sender.tab.id, { kind: 'loaded', type: message.type });
      }
      return Promise.resolve(true);
    case 'confirm': {
      const tab = pending.get(message.token);
      pending.delete(message.token);
      if (tab === undefined) return Promise.resolve(false);
      return browser.tabs.sendMessage(tab, { kind: 'confirmed', id: Number(message.token),
        credential: 'test-passkey' }).then(() => true);
    }
  }
});
"#,
    ),
    (
        "webui.html",
        r#"<!doctype html><html><head><meta charset=utf-8><title>autofill card</title>
<script src="webui.js"></script></head><body><p id=type>card</p></body></html>
"#,
    ),
    (
        "webui.js",
        r#"const params = new URLSearchParams(location.search);
const type = params.get('type');
const token = params.get('token');
const framed = parent !== window;
if (framed) parent.postMessage('webui loaded ' + type, '*');
browser.runtime.sendMessage({ kind: 'webui', type, token, framed });
if (type === 'webauthn-get-confirmation') {
  setTimeout(() => {
    browser.runtime.sendMessage({ kind: 'confirm', token }).then(() => {
      if (!framed) window.close();
    });
  }, 100);
}
"#,
    ),
];

/// Lines of a script that enable the one extension found, granting what it asks for.
const ENABLE_EXTENSION: &str = "command web-extension-enable\n\
     wait prompt Enable web extension\n\
     key RET\n\
     wait prompt Grant all and enable it for those sites\n\
     type y\n\
     key RET\n\
     wait message runs in the default profile\n";

/// Script lines that type 40 characters into the field that has the focus, one every 50
/// ms as edom types them without a keyboard (`__edom.type`), and then show in the title
/// how long each took in the page (every listener of every world runs inside it) and what
/// the autofill extension counted.
const TYPE_AND_COUNT: &str = "eval window.__typed = { n: 0, total: 0, max: 0 }; let i = 0; const step = () => { const t = performance.now(); __edom.type('x'); const d = performance.now() - t; __typed.n++; __typed.total += d; __typed.max = Math.max(__typed.max, d); if (++i < 40) setTimeout(step, 50); }; step();\n\
     sleep 3500\n\
     eval __edom.report()\n\
     sleep 500\n\
     print stats\n\
     eval document.title = 'typed: ' + __typed.n + ' mean ' + (__typed.total / __typed.n).toFixed(3) + ' max ' + __typed.max.toFixed(3) + ' value ' + document.activeElement.value.length + ' extension ' + (document.documentElement.dataset.autofillStats || 'none')\n\
     wait title typed:\n\
     print title\n";

/// Typing into a field while a password manager marks the fields, moves its dropdown and
/// asks its background about every change: the mirror sends a few messages, not one per
/// key, and the keys are handled at once. (Whether its background answers is not asserted:
/// with the window in the background, as tests run it, WebKit stops answering an
/// extension's messages after a second or so, in a plain WebKit host too; WV-0046.)
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn typing_with_an_autofill_extension_keeps_the_mirror_quiet() {
    let out = out_dir("autofill-typing");
    let apps = extension_app(
        &out,
        "Autofill",
        "org.edom.test.autofill",
        false,
        &AUTOFILL_EXTENSION,
    );
    let apps = apps.display().to_string();
    let output = run_in(
        &out,
        true,
        &["--web-extension-apps", &apps],
        &format!(
            "sleep 300\n\
             command browse-url {{base}}/login.html\n\
             wait title Fixture login\n\
             wait loaded\n\
             {ENABLE_EXTENSION}\
             command browse-reload\n\
             wait loaded\n\
             wait text Use a passkey\n\
             key g i\n\
             wait state insert\n\
             wait 8000 text frame loaded autofill-dropdown\n\
             sleep 500\n\
             print stats\n\
             latency 40 50 x\n\
             eval setInterval(() => {{ const s = JSON.parse(document.documentElement.dataset.autofillStats); document.title = 'asked ' + s.inputs; }}, 200)\n\
             wait 10000 title asked 40\n\
             eval __edom.report()\n\
             sleep 500\n\
             print stats\n\
             quit\n"
        ),
    );
    let stats = lines_of(&output, "stats:");
    let count = |line: &str, what: &str| -> u64 {
        line.split_whitespace()
            .skip_while(|word| *word != what)
            .nth(1)
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no {what} in {line}"))
    };
    let messages = |line: &str| count(line, "snapshots") + count(line, "patches");
    // 40 keys, each changing the field's style, class and attributes and the extension's
    // frame: a handful of mirror messages at most (one every 250 ms while it changes).
    let typed = messages(stats[1]) - messages(stats[0]);
    assert!(
        typed <= 12,
        "{typed} mirror messages while typing: {stats:?}"
    );
    assert_eq!(count(stats[1], "dropped"), 0, "{stats:?}");
    let latency = line(&output, "latency keys 40");
    let p50 = latency
        .split("\"key_to_handled_p50_us\":")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|n| n.parse::<u64>().ok())
        .expect("a median");
    assert!(p50 < 20_000, "{latency}");
}

/// Not a test: what typing into a login page costs with an extension that behaves as a
/// password manager's does, and without one. Run with `just measure-web`.
#[test]
#[ignore = "opens a window and prints measurements; run with `just measure-web`"]
fn measurements_with_an_autofill_extension() {
    for with in [false, true] {
        let out = out_dir(if with {
            "autofill-measure"
        } else {
            "autofill-measure-none"
        });
        let apps = extension_app(
            &out,
            "Autofill",
            "org.edom.test.autofill",
            false,
            &AUTOFILL_EXTENSION,
        );
        let apps = apps.display().to_string();
        let enable = if with {
            format!("{ENABLE_EXTENSION}command browse-reload\nwait loaded\nsleep 1000\n")
        } else {
            String::new()
        };
        let output = run_in(
            &out,
            true,
            &["--web-extension-apps", &apps],
            &format!(
                "sleep 300\n\
                 command browse-url {{base}}/login.html\n\
                 wait title Fixture login\n\
                 wait loaded\n\
                 {enable}\
                 key g i\n\
                 wait state insert\n\
                 sleep 500\n\
                 latency 40 50 x\n\
                 {TYPE_AND_COUNT}\
                 sleep 6000\n\
                 eval document.title = 'later: ' + (document.documentElement.dataset.autofillStats || 'none')\n\
                 wait title later:\n\
                 print title\n\
                 quit\n"
            ),
        );
        println!("extension: {with}");
        for line in output.lines() {
            if line.contains("latency")
                || line.contains("stats")
                || line.contains("host:")
                || line.contains("title: typed")
                || line.contains("title: later")
            {
                println!("{line}");
            }
        }
    }
}

/// A password manager's own frames load in a page of a public site, and its passkey
/// answers the page: the dropdown frame shown when a field gets the focus, the
/// confirmation frame of `navigator.credentials.get` (answered by its script in the page's
/// world), and the confirmation in a window of its own. The local network rule list
/// (SEC-0070) took the extension's frames (`webkit-extension://<uuid>/`, a host of one
/// label) for the home network's and blocked them on public pages (WV-0046).
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_password_managers_frames_and_passkey_work_on_a_public_page() {
    let out = out_dir("autofill-public");
    let apps = extension_app(
        &out,
        "Autofill",
        "org.edom.test.autofill",
        false,
        &AUTOFILL_EXTENSION,
    );
    std::fs::copy(fixtures().join("login.html"), out.join("login.html")).unwrap();
    let apps = apps.display().to_string();
    let output = run_in(
        &out,
        true,
        &["--web-extension-apps", &apps],
        &format!(
            "sleep 300\n\
             command browse-url {{base}}/index.html\n\
             wait title Fixture one\n\
             wait loaded\n\
             {ENABLE_EXTENSION}\
             # A sign-in page of a site on the internet, shown from a file.\n\
             html https://login.example/sign-in {{out}}/login.html\n\
             wait url https://login.example/sign-in\n\
             wait text Use a passkey\n\
             eval document.title = 'world: ' + document.documentElement.dataset.autofillPage\n\
             wait title world: main world\n\
             # The focus in a field: the extension's dropdown, a frame of its own.\n\
             eval document.getElementById('user').focus()\n\
             wait 8000 text frame loaded autofill-dropdown\n\
             # A passkey: the page asks, the extension's confirmation frame answers.\n\
             eval document.getElementById('passkey').click()\n\
             wait 30000 text passkey test-passkey\n\
             expect text frame loaded webauthn-get-confirmation\n\
             # The confirmation in a window of the extension's: a buffer of its own.\n\
             html https://login.example/sign-in?window {{out}}/login.html\n\
             wait url sign-in?window\n\
             wait text Use a passkey\n\
             eval document.getElementById('passkey').click()\n\
             wait 8000 title autofill card\n\
             command switch-to-buffer Fixture login\n\
             wait title Fixture login\n\
             wait 30000 text passkey test-passkey\n\
             quit\n"
        ),
    );
    assert!(output.contains("script: quit"), "{output}");
}

/// Downloads (WV-0053): an attachment goes to the downloads directory and the page stays;
/// after `web-save-next-pdf` the next PDF the page would show is downloaded there instead,
/// through the same path as helia-fetch-pdf's capture (`Editor::web_pdf_arrived`).
// spec: web/browser#R100, web/browser#R101, web/browser#R102, web/browser#R104
// spec: web/browser-security#R24
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn attachments_and_a_captured_pdf_are_downloaded() {
    let downloads = out_dir_of("downloads").join("kept");
    let downloads_arg = downloads.display().to_string();
    run(
        "downloads",
        &["--downloads-dir", &downloads_arg],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         command browse-url {base}/notes.txt\n\
         # Every download asks where to save it (browser-security R24).\n\
         wait prompt From 127.0.0.1, save notes.txt to\n\
         sleep 700\n\
         key RET\n\
         wait message Downloaded\n\
         expect title Fixture one\n\
         command web-save-next-pdf\n\
         wait message The next PDF this page shows\n\
         command browse-url {base}/doc.pdf\n\
         wait message Downloaded\n\
         expect title Fixture one\n\
         # Captured once: the next PDF is shown again, by WebKit's viewer, and opens in a\n\
         # PDF buffer on web-pdf-open (browser-security R22).\n\
         command browse-url {base}/doc.pdf\n\
         wait title doc.pdf\n\
         command web-pdf-open\n\
         wait pdf 3\n\
         quit\n",
    );
    assert_eq!(
        std::fs::read(downloads.join("notes.txt")).unwrap(),
        b"downloaded notes\n"
    );
    let pdf = std::fs::read(downloads.join("doc.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    assert_eq!(pdf, tiny_pdf(3));
}

/// Frames (WIN-0018, WIN-0021): `C-x 5 2` opens a second OS window and both draw; a page
/// shown when a frame is made moves to the new frame (WIN-0020) and is placed in its
/// window; `C-x 5 o` goes back; `C-x 5 0` closes one, whose OS window goes.
// spec: shell/app#R49, shell/app#R52
#[test]
#[ignore = "opens windows; run with `just test-web`"]
fn frames_open_draw_take_a_page_with_them_and_close() {
    let output = run(
        "frames",
        &[],
        "wait frames 1\n\
         key C-x 5 2\n\
         wait frames 2\n\
         print frames\n\
         frame {out}/second.bmp\n\
         key C-x 5 o\n\
         frame {out}/first.bmp\n\
         command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         wait placed\n\
         key C-x 5 2\n\
         wait frames 3\n\
         expect title Fixture one\n\
         wait placed\n\
         print frames\n\
         print windows\n\
         key C-x 5 o\n\
         wait placed\n\
         print frames\n\
         key C-x 5 0\n\
         wait frames 2\n\
         print frames\n\
         quit\n",
    );
    println!("{output}");
    let frames: Vec<&str> = output
        .lines()
        .filter_map(|l| l.strip_prefix("script: frames: "))
        .collect();
    assert_eq!(frames.len(), 4, "{output}");
    // Each frame drew itself, offscreen as the engine draws it.
    for name in ["first", "second"] {
        let size = std::fs::metadata(out_dir_of("frames").join(format!("{name}.bmp")))
            .map_or(0, |m| m.len());
        assert!(size > 10_000, "{name}.bmp is {size} bytes");
    }
    // A frame was drawn for every OS window: `id:drawn` with drawn above zero.
    for line in &frames {
        let windows = line.split(" windows ").nth(1).unwrap_or("");
        assert!(
            windows
                .split_whitespace()
                .all(|w| w.split(':').nth(1).is_some_and(|n| n != "0")),
            "{line}"
        );
    }
    assert_eq!(
        frames[0]
            .split(" windows ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .count(),
        2
    );
    assert_eq!(
        frames[1]
            .split(" windows ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .count(),
        3
    );
    assert_eq!(
        frames[3]
            .split(" windows ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .count(),
        2
    );
}

/// Text the system inserts with no key press (the Character Viewer's emoji, Dictation),
/// through AppKit's `insertText:replacementRange:` on the window's view, which winit drops:
/// the glue keeps it, and it is typed in insert state and refused in normal state.
// spec: input/keymaps#R104, input/keymaps#R108, input/keymaps#R110
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn text_the_system_inserts_is_typed_in_insert_state_and_refused_in_normal_state() {
    let output = run(
        "system-text",
        &[],
        "expect state normal\n\
         insert dd\n\
         wait message System text input is not supported here\n\
         key i\n\
         wait state insert\n\
         insert é😀\n\
         wait text é😀\n\
         key ESC\n\
         wait state normal\n\
         quit\n",
    );
    assert!(output.contains("script: insert é😀"), "{output}");
}
/// A page fills the screen as YouTube's button has it do, is not sized by edom while it
/// does, comes back into its place in the window, and comes back by itself when it has a
/// question, which is asked in edom's window.
// spec: web/browser-security#R102
#[test]
#[ignore = "fills the screen for some seconds; run with `just test-web-fullscreen`"]
fn real_fullscreen_page_fills_the_screen_and_comes_back() {
    let output = run(
        "real-fullscreen",
        &["--visible"],
        "command browse-url {base}/form.html\n\
         wait title Fixture form\n\
         wait loaded\n\
         activate\n\
         wait 3000 keywindow\n\
         eval setInterval(() => { document.title = (document.fullscreenElement ? 'fills' : 'window') + (innerWidth >= screen.width ? ' wide' : ' narrow') }, 50)\n\
         wait 3000 title window narrow\n\
         print views\n\
         eval document.documentElement.requestFullscreen()\n\
         wait 10000 title fills wide\n\
         # Frames are drawn meanwhile and the views placed: the page keeps its size.\n\
         key j k j k\n\
         sleep 1500\n\
         expect title fills wide\n\
         eval document.exitFullscreen()\n\
         wait 10000 title window narrow\n\
         wait 3000 placed\n\
         print views\n\
         eval document.documentElement.requestFullscreen()\n\
         wait 10000 title fills wide\n\
         eval setTimeout(() => alert('a question'), 0)\n\
         wait 10000 prompt a question\n\
         key RET\n\
         wait 10000 title window narrow\n\
         wait 3000 placed\n\
         quit\n",
    );
    let views = lines_of(&output, "views:");
    assert_eq!(views.len(), 2, "{output}");
    assert_eq!(views[0], views[1], "back where it was: {output}");
}

/// The steps that probe a profile's store for what another site's frame can keep
/// (spec/web/browser-security.md#R25): the frame of localhost in a page of 127.0.0.1, then
/// localhost as a page of its own, then the frame again. `browse` opens a URL in the
/// profile.
fn third_party_steps(browse: &str, label: &str) -> String {
    [
        format!("{browse}{{base}}/tp-top.html"),
        "wait loaded".to_owned(),
        "wait title third cookies".to_owned(),
        "print protections".to_owned(),
        "print title".to_owned(),
        format!("{browse}http://localhost:{{port}}/tp-frame.html"),
        "wait title first cookies".to_owned(),
        "print title".to_owned(),
        format!("{browse}{{base}}/tp-top.html?again"),
        "wait loaded".to_owned(),
        "wait title third cookies".to_owned(),
        "print title".to_owned(),
        "print profile".to_owned(),
        format!("# {label}"),
    ]
    .join("\n")
}

/// The titles a [`third_party_steps`] run printed, in order: the frame first, the page of
/// its own, the frame again.
fn third_party_titles(output: &str) -> Vec<&str> {
    lines_of(output, "title:")
        .into_iter()
        .filter(|t| t.starts_with("third ") || t.starts_with("first "))
        .collect()
}

/// What WebKit lets another site's frame keep in edom's stores, and which protections it
/// reports, read back from the views and stores rather than assumed (spec/web/browser-
/// security.md#R1, R25, R26): in `default` and `private` in memory, and in `default` kept on
/// disk. No real network: both sites are this test's listener (127.0.0.1 and localhost).
// spec: web/browser-security#R1, web/browser-security#R25, web/browser-security#R26
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn third_party_cookies_and_storage_are_what_webkit_allows() {
    let in_memory = [
        third_party_steps("command browse-url ", "default"),
        third_party_steps("command browse-url-in-profile private | ", "private"),
        "quit".to_owned(),
    ]
    .join("\n");
    let output = run("third-party", &[], &in_memory);
    println!("{output}");
    let protections = lines_of(&output, "protections:");
    assert_eq!(protections.len(), 2, "{output}");
    for line in &protections {
        assert!(
            line.starts_with(
                "fraud_warnings true upgrade_known_hosts true element_fullscreen true"
            ),
            "{line}"
        );
        assert!(line.contains("persistent_store false"), "{line}");
        assert!(line.ends_with("cookies_allowed true"), "{line}");
    }
    // Lockdown Mode: on for private while web-private-lockdown is (Q10).
    assert!(
        protections[1].contains("lockdown true"),
        "{}",
        protections[1]
    );
    let titles = third_party_titles(&output);
    assert_eq!(titles.len(), 6, "{output}");
    for profile in titles.chunks(3) {
        check_third_party(profile);
    }

    // The default profile's store on disk (site data kept, WV-0059).
    let out = out_dir("third-party-kept");
    let home = out.join("home");
    std::fs::create_dir_all(home.join("Library")).unwrap();
    let web_dir = out.join("web").display().to_string();
    let args = [
        "--web-dir",
        web_dir.as_str(),
        "--web-test-key",
        TEST_KEY,
        "--web-keep-site-data",
    ];
    let kept = [
        third_party_steps("command browse-url ", "default kept"),
        "quit".to_owned(),
    ]
    .join("\n");
    let output = run_in_env(&out, false, &args, &kept, &[("CFFIXED_USER_HOME", &home)]);
    println!("{output}");
    let protections = line(&output, "protections:");
    assert!(
        protections.contains("persistent_store true"),
        "{protections}"
    );
    assert!(protections.contains("fraud_warnings true"), "{protections}");
    check_third_party(&third_party_titles(&output));
}

/// What one profile's three probes must show: the frame keeps no cookie of its own and is
/// sent none it set, the site as a page of its own does not see the frame's cookies, and
/// the frame is sent none of the site's own cookies when it is a frame again.
fn check_third_party(titles: &[&str]) {
    let [frame, own, again] = titles else {
        panic!("three probes: {titles:?}");
    };
    // Another site's frame: its script's cookie and the server's are not kept for it.
    assert!(frame.contains("cookies []"), "{frame}");
    assert!(again.contains("cookies []"), "{again}");
    assert!(!again.contains("srv3") && !again.contains("js3"), "{again}");
    // The site as a page of its own sees nothing the frame set (blocked or partitioned).
    assert!(!own.contains("srv3") && !own.contains("js3"), "{own}");
    assert!(own.contains("js1=1"), "{own}");
    // What the frame kept in localStorage is not the site's own: partitioned.
    assert!(own.ends_with("frame storage seen null"), "{own}");
    // Its own cookies are not sent to it as another site's frame.
    assert!(!again.contains("srv1") && !again.contains("js1"), "{again}");
    assert!(again.contains("access false"), "{again}");
}

/// What edom's script reads of the page is WebKit's: a `pageshow` or a focus event the page
/// dispatches itself does not make the script send snapshot after snapshot, or a message
/// for each (spec/web/browser-security.md#R69).
// spec: web/browser-security#R69
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_cannot_flood_the_mirror_with_events_of_its_own() {
    let output = run(
        "hostile-page",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         wait text A div with inline content only.\n\
         sleep 500\n\
         print stats\n\
         eval for (let i = 0; i < 40; i++) window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));\n\
         sleep 1000\n\
         print stats\n\
         eval const f = document.createElement('input'); document.body.appendChild(f); f.focus(); \
              for (let i = 0; i < 200; i++) f.dispatchEvent(new FocusEvent('focusin'));\n\
         sleep 1000\n\
         print stats\n\
         quit\n",
    );
    let field = |line: &str, name: &str| -> u64 {
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = words.iter().position(|w| *w == name).expect(name);
        words[at + 1].parse().unwrap_or_else(|_| panic!("{line}"))
    };
    // What the script sent, in bytes: before, the page's first snapshot and its patches.
    let stats = lines_of(&output, "stats:");
    assert_eq!(stats.len(), 3, "{output}");
    let (before, after) = (field(stats[0], "bytes"), field(stats[1], "bytes"));
    assert!(
        after - before <= 2 * before,
        "the page's own pageshow made the script send {} bytes after {before}",
        after - before
    );
    // The host's count of messages: a focus and what the new field adds, not 200.
    let host = lines_of(&output, "host:");
    assert_eq!(host.len(), 3, "{output}");
    let (before, after) = (field(host[1], "messages"), field(host[2], "messages"));
    assert!(
        after - before < 20,
        "the page's own focus events made {} messages",
        after - before
    );
}

/// A page cannot hide its focused password field from edom's script by naming a form
/// after `document.activeElement` (a named element overrides a document's own properties
/// in every world): the focus message still says a secret's field has the focus, which
/// turns secure input on (spec/web/browser-security.md#R74, #R46).
// spec: web/browser-security#R74
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_cannot_hide_its_focused_secret_field_by_naming_a_form() {
    let output = run(
        "clobber",
        &[],
        "command browse-url {base}/secrets.html\n\
         wait title Fixture secrets\n\
         wait loaded\n\
         record {out}/messages\n\
         eval const f = document.createElement('form'); f.name = 'activeElement'; \
              document.body.appendChild(f); const t = document.createElement('img'); \
              t.name = 'title'; document.body.appendChild(t); \
              document.getElementById('pw').focus();\n\
         sleep 1000\n\
         eval const d = document.createElement('div'); d.contentEditable = 'true'; \
              d.style.cssText = '-webkit-text-security: disc'; d.textContent = 'pin'; \
              document.body.appendChild(d); d.focus();\n\
         sleep 1000\n\
         print stats\n\
         quit\n",
    );
    let _ = output;
    let dir = out_dir_of("clobber").join("messages");
    let mut focus = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap_or_default();
        if text.starts_with("(focus ") {
            focus.push(text);
        }
    }
    // The password field, then a field the page draws masked itself (R6).
    let secret = focus
        .iter()
        .filter(|m| m.trim_end().ends_with(" 1 0 1)"))
        .count();
    assert!(
        secret >= 2,
        "the focus messages did not say a secret's field has the focus: {focus:?}"
    );
}

/// A page that blurs the field the owner is typing in does not turn his next letters into
/// edom's commands, and `p` never pastes edom's clipboard into a field the page blurred or
/// focused by itself: only into the one the owner chose (spec/web/browser-security.md
/// #R76).
// spec: web/browser-security#R76
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_that_blurs_its_field_gets_no_paste_and_no_commands() {
    // The page blurs the field while the owner types in it: still insert state.
    run(
        "blur-insert",
        &[],
        "command browse-url {base}/form.html\n\
         wait title Fixture form\n\
         wait loaded\n\
         wait text Query\n\
         key g i\n\
         wait state insert\n\
         type hello\n\
         wait text You typed: hello\n\
         eval document.getElementById('q').blur()\n\
         sleep 600\n\
         expect state insert\n\
         quit\n",
    );
    // After ESC the field keeps the page's focus (WV-0062); the page blurs it, or focuses
    // a field of its own, and the owner's `p` pastes into neither. The page shows what
    // its fields hold.
    run(
        "blur-paste",
        &[],
        "command browse-url {base}/form.html\n\
         wait title Fixture form\n\
         wait loaded\n\
         wait text Query\n\
         key g i\n\
         wait state insert\n\
         type hello\n\
         wait text You typed: hello\n\
         key ESC\n\
         wait state normal\n\
         eval setInterval(() => { document.getElementById('echo').textContent = 'value ' + \
              document.getElementById('q').value + ' end'; }, 50);\n\
         wait text value hello end\n\
         key y y\n\
         eval document.getElementById('q').blur()\n\
         sleep 300\n\
         key p\n\
         sleep 600\n\
         expect text value hello end\n\
         eval const t = document.createElement('textarea'); document.body.appendChild(t); \
              const p = document.createElement('p'); document.body.appendChild(p); \
              setInterval(() => { p.textContent = 'trapped [' + t.value + ']'; }, 50); \
              t.focus();\n\
         wait text trapped []\n\
         key p\n\
         sleep 600\n\
         expect text trapped []\n\
         quit\n",
    );
}

/// A field the owner cannot see does not take the keyboard when he asks for one: not one
/// at an opacity of 0.05 through its parent, one whose text, background and caret are all
/// transparent, one clipped to nothing, or one filtered to nothing; a field he can see
/// still does (spec/web/browser-security.md#R77).
// spec: web/browser-security#R77
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_field_the_owner_cannot_see_takes_no_keys() {
    let mut script = String::new();
    for way in ["faint", "clear", "clipped", "filtered"] {
        script.push_str(&format!(
            "command browse-url {{base}}/ghost.html?{way}\n\
             wait url ghost.html?{way}\n\
             wait loaded\n\
             wait text Text under a field\n\
             sleep 300\n\
             key g i\n\
             sleep 600\n\
             print message\n\
             expect state normal\n"
        ));
    }
    script.push_str(
        "command browse-url {base}/ghost.html?plain\n\
         wait url ghost.html?plain\n\
         wait loaded\n\
         wait text Text under a field\n\
         sleep 300\n\
         key g i\n\
         wait state insert\n\
         quit\n",
    );
    run("ghost", &[], &script);
}

/// A page does not set the pace of edom's script: two fields focused in turn in a loop,
/// `hashchange`s and `popstate`s it dispatches with a new title each, and real fragment
/// changes with a new title each, make a few messages, not one each
/// (spec/web/browser-security.md#R78).
// spec: web/browser-security#R78
#[test]
#[ignore = "opens a window; run with `just test-web`"]
fn a_page_sets_the_pace_of_none_of_the_scripts_messages() {
    let output = run(
        "paced",
        &[],
        "command browse-url {base}/index.html\n\
         wait title Fixture one\n\
         wait loaded\n\
         wait text A div with inline content only.\n\
         sleep 500\n\
         print stats\n\
         eval const a = document.createElement('input'); const b = document.createElement('input'); \
              document.body.append(a, b); for (let i = 0; i < 300; i++) { a.focus(); b.focus(); }\n\
         sleep 1000\n\
         print stats\n\
         eval for (let i = 0; i < 300; i++) { document.title = 'T' + i; \
              window.dispatchEvent(new HashChangeEvent('hashchange')); \
              window.dispatchEvent(new PopStateEvent('popstate')); }\n\
         sleep 1000\n\
         print stats\n\
         eval let n = 0; const step = () => { document.title = 'H' + n; location.hash = 'h' + n; \
              if (++n < 100) setTimeout(step, 5); }; step();\n\
         sleep 1500\n\
         print stats\n\
         quit\n",
    );
    let field = |line: &str, name: &str| -> u64 {
        let words: Vec<&str> = line.split_whitespace().collect();
        let at = words.iter().position(|w| *w == name).expect(name);
        words[at + 1].parse().unwrap_or_else(|_| panic!("{line}"))
    };
    let host = lines_of(&output, "host:");
    assert_eq!(host.len(), 4, "{output}");
    let count: Vec<u64> = host.iter().map(|line| field(line, "messages")).collect();
    assert!(
        count[1] - count[0] < 20,
        "600 focus changes made {} messages",
        count[1] - count[0]
    );
    assert!(
        count[2] - count[1] < 10,
        "300 dispatched hashchanges and popstates made {} messages",
        count[2] - count[1]
    );
    assert!(
        count[3] - count[2] < 30,
        "100 fragment changes in a second made {} messages",
        count[3] - count[2]
    );
}
