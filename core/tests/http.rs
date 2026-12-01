//! The real HTTP transport ([`RealNet`], `ureq`) against a listener on 127.0.0.1, and a slow
//! server behind [`Editor::browse`]. Nothing leaves the machine.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Editor, Fetcher, KeyChord, NetErrorKind, RealNet, Request, Url};

/// How long the server waits before answering `/slow`.
const SLOW: Duration = Duration::from_millis(400);

struct Server {
    base: String,
    requests: Arc<AtomicUsize>,
}

fn respond(mut stream: TcpStream, requests: &AtomicUsize) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    // The rest of the head.
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(n) if n > 2 => {}
            _ => break,
        }
    }
    requests.fetch_add(1, Ordering::SeqCst);
    let path = request_line.split(' ').nth(1).unwrap_or("/").to_owned();
    let (status, headers, body): (&str, String, Vec<u8>) = match path.as_str() {
        "/" => (
            "200 OK",
            "Content-Type: text/html; charset=utf-8\r\n".to_owned(),
            b"<title>Local</title><p>served locally</p>".to_vec(),
        ),
        "/moved" => ("302 Found", "Location: /\r\n".to_owned(), Vec::new()),
        "/big" => (
            "200 OK",
            "Content-Type: text/plain\r\n".to_owned(),
            vec![b'x'; 5000],
        ),
        "/slow" => {
            std::thread::sleep(SLOW);
            (
                "200 OK",
                "Content-Type: text/plain\r\n".to_owned(),
                b"slow but here".to_vec(),
            )
        }
        _ => (
            "404 Not Found",
            "Content-Type: text/plain\r\n".to_owned(),
            b"no".to_vec(),
        ),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn serve() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let counter = counter.clone();
            std::thread::spawn(move || respond(stream, &counter));
        }
    });
    Server { base, requests }
}

fn request(url: &str, max_len: u64) -> Request {
    Request {
        url: Url::parse(url).unwrap(),
        max_len,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_http_transport_fetches_follows_redirects_and_keeps_to_the_size_limit() {
    let server = serve();
    let page = RealNet
        .fetch(&request(&format!("{}/", server.base), 10_000))
        .unwrap();
    assert_eq!(page.body, b"<title>Local</title><p>served locally</p>");
    assert_eq!(
        page.content_type.as_deref(),
        Some("text/html; charset=utf-8")
    );

    // The transport hands a redirect back; the network choke point checks where it goes,
    // then follows it (SEC-0096).
    let handed = RealNet
        .fetch(&request(&format!("{}/moved", server.base), 10_000))
        .unwrap_err();
    assert_eq!(handed.kind, NetErrorKind::Redirect);
    let editor = Editor::new();
    let moved = editor
        .broker()
        .net()
        .fetch_as(
            &request(&format!("{}/moved", server.base), 10_000),
            &edom_core::net::NetPrincipal::Owner,
        )
        .unwrap();
    assert_eq!(moved.body, page.body);
    assert_eq!(
        moved.url.as_str(),
        format!("{}/", server.base),
        "the URL after the redirect"
    );

    let missing = RealNet
        .fetch(&request(&format!("{}/nothing", server.base), 10_000))
        .unwrap_err();
    assert_eq!(missing.kind, NetErrorKind::Status(404));
    let big = RealNet
        .fetch(&request(&format!("{}/big", server.base), 4999))
        .unwrap_err();
    assert_eq!(big.kind, NetErrorKind::TooLarge);
    assert!(RealNet
        .fetch(&request(&format!("{}/big", server.base), 5000))
        .is_ok());

    // Nobody listening: an error, not a hang.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}/", closed.local_addr().unwrap());
    drop(closed);
    let refused = RealNet.fetch(&request(&dead, 100)).unwrap_err();
    assert_eq!(refused.kind, NetErrorKind::Failed);
}

#[test]
fn a_slow_server_does_not_hold_up_the_editor() {
    let server = serve();
    let mut editor = Editor::new();
    let scratch = editor.current_buffer();
    let (wake_tx, wake_rx) = std::sync::mpsc::channel();
    editor.set_background_waker(Arc::new(move || {
        let _ = wake_tx.send(());
    }));

    let started = Instant::now();
    let buffer = editor.browse(&format!("{}/slow", server.base)).unwrap();
    let returned = started.elapsed();
    edom_test_support::timing_assert!(returned < SLOW / 4, "browse took {returned:?}");

    // While the server sleeps, every key is handled at once.
    editor.switch_to_buffer(scratch).unwrap();
    let mut slowest = Duration::ZERO;
    let mut typed = 0;
    while started.elapsed() < SLOW / 2 {
        let key = Instant::now();
        editor.handle_key(KeyChord::char('k'));
        editor.poll_background();
        slowest = slowest.max(key.elapsed());
        typed += 1;
    }
    edom_test_support::timing_assert!(typed > 50, "{typed} keys in {:?}", SLOW / 2);
    edom_test_support::timing_assert!(
        slowest < Duration::from_millis(50),
        "slowest key {slowest:?}"
    );
    assert_eq!(editor.text().len(), typed);
    assert!(editor.page(buffer).unwrap().loading().is_some());

    // The fetch thread wakes the host when the answer is there.
    wake_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("woken when the page arrived");
    assert!(started.elapsed() >= SLOW);
    assert!(editor.poll_background());
    editor.switch_to_buffer(buffer).unwrap();
    assert_eq!(editor.text(), "slow but here");
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

/// The one test that leaves the machine: TLS against a real server. Not run by `just check`;
/// run it by hand with `cargo test -p edom-core --test all -- --ignored http::real_https`.
#[test]
#[ignore = "uses the network"]
fn real_https_fetch_works() {
    let request = Request {
        url: Url::parse("https://example.com/").expect("url"),
        max_len: 1 << 20,
        timeout: Duration::from_secs(20),
    };
    let response = RealNet.fetch(&request).expect("fetch over TLS");
    let body = String::from_utf8_lossy(&response.body);
    assert!(body.contains("Example Domain"), "unexpected body: {body}");
    assert!(response
        .content_type
        .as_deref()
        .is_some_and(|t| t.starts_with("text/html")));
}

/// The real transport, asked to keep to public addresses, connects to no address on this
/// machine, whatever name leads there: the resolver it connects through drops them
/// (spec/security/broker.md#R84, D44).
// spec: security/broker#R84
#[test]
fn the_real_transport_keeps_to_public_addresses_when_asked() {
    let server = serve();
    let port = server.base.rsplit(':').next().unwrap().to_owned();
    for url in [
        format!("http://localhost:{port}/"),
        format!("{}/", server.base),
    ] {
        RealNet
            .fetch(&request(&url, 10_000))
            .expect("reached as itself");
        let refused = RealNet
            .fetch_public(&request(&url, 10_000))
            .expect_err("a local address");
        assert!(
            refused.message.contains("local network"),
            "{url}: {refused}"
        );
        // An exchange (WebDAV's) is held to public addresses as a fetch is.
        let exchange = edom_core::net::Exchange {
            method: "GET".to_owned(),
            url: Url::parse(&url).unwrap(),
            headers: Vec::new(),
            body: None,
            max_len: 10_000,
            timeout: Duration::from_secs(5),
        };
        RealNet.exchange(&exchange).expect("reached as itself");
        let refused = RealNet
            .exchange_public(&exchange)
            .expect_err("a local address");
        assert!(
            refused.message.contains("local network"),
            "{url}: {refused}"
        );
    }
    assert!(edom_core::net::public_addresses(&format!("localhost:{port}")).is_err());
}
