//! One manifest (decision 0187, spec/packages/model.md R20, R21): a native package is
//! `Principal::Package(NAME)`, held to the powers its manifest declares where it acts:
//! files, the network, programs, and other packages' functions, commands, hooks and
//! services. Through `edom_api` only.

use std::sync::Arc;
use std::time::Duration;

use edom_api::net::{NetErrorKind, NetPrincipal, Request};
use edom_api::package::{
    event, service, Access, Manifest, NativePackage, Power, SettingKind, SettingSpec,
};
use edom_api::process::{Principal, ProcessCommand};
use edom_api::{here, AdviceHow, AdviceProps, Command, Effect, Function, Value, WireError};
use edom_core::{Editor, MemFs, MemNet};

/// `reader`: reads `~/notes` and writes `~/drafts`, reaches `example.org` and the server
/// its setting `reader-server` names, runs `wc`. Its functions do what their names say,
/// answering `"ok"` or the error's message.
fn reader_manifest() -> Manifest {
    let mut m = Manifest::new("reader", "1", "Reads for the tests")
        .power(Power::file("~/notes", Access::Read))
        .power(Power::file("~/drafts", Access::Write))
        .power(Power::net("example.org"))
        .power(Power::net_setting("reader-server"))
        .power(Power::process("wc"));
    m.settings = vec![SettingSpec::new(
        "server",
        SettingKind::Str,
        Value::nil(),
        "The server it syncs with.",
    )];
    m
}

fn text_arg(args: &[Value]) -> String {
    match args {
        [Value::Str(s), ..] => s.clone(),
        _ => String::new(),
    }
}

fn answer<E: std::fmt::Display>(result: Result<impl Sized, E>) -> Result<Value, WireError> {
    Ok(Value::Str(match result {
        Ok(_) => "ok".to_owned(),
        Err(e) => e.to_string(),
    }))
}

fn reader() -> NativePackage {
    NativePackage {
        manifest: reader_manifest,
        enable: |ed| {
            ed.define_function(
                Function::new("reader-read", "Read.", here!()).run(|ed, args| {
                    answer(
                        ed.files()
                            .read(std::path::Path::new(&text_arg(args)), 1 << 20),
                    )
                }),
            )?;
            ed.define_function(Function::new("reader-write", "Write.", here!()).run(
                |ed, args| {
                    let path = text_arg(args);
                    answer(ed.files().write_atomic(std::path::Path::new(&path), b"x"))
                },
            ))?;
            ed.define_function(Function::new("reader-fetch", "Fetch.", here!()).run(
                |ed, args| {
                    let url = edom_core::Url::parse(&text_arg(args)).unwrap();
                    let request = Request {
                        url: url.clone(),
                        max_len: 1 << 20,
                        timeout: Duration::from_secs(5),
                    };
                    // The principal would let every one of these through: what refuses
                    // is the manifest.
                    let principal = NetPrincipal::CoreHosts {
                        what: "reader",
                        hosts: vec![url.host_str().unwrap_or_default().to_owned()],
                    };
                    let got = ed.net().fetch_as(&request, &principal.into());
                    answer(got.map_err(|e| match e.kind {
                        NetErrorKind::Denied => format!("denied: {}", e.message),
                        _ => e.message,
                    }))
                },
            ))?;
            ed.define_function(
                Function::new("reader-run", "Run.", here!()).run(|ed, args| {
                    let command = ProcessCommand::new(text_arg(args));
                    answer(
                        ed.processes()
                            .check(&command, &Principal::Core("reader").into()),
                    )
                }),
            )?;
            ed.define_function(
                Function::new("reader-call", "Call.", here!())
                    .run(|ed, args| answer(ed.call_sync(&text_arg(args), vec![Value::Int(1)]))),
            )?;
            ed.define_function(Function::new("reader-advise", "Advise.", here!()).run(
                |ed, args| {
                    answer(ed.advise(
                        &text_arg(args),
                        AdviceHow::Before,
                        |_, _, _| Ok(Value::nil()),
                        AdviceProps::default(),
                    ))
                },
            ))?;
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

/// `counter`: a function and a command for the others to call and advise.
fn counter() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("counter", "1", "Counts"),
        enable: |ed| {
            ed.define_function(
                Function::new("counter-next", "N + 1.", here!()).run(|_, args| match args {
                    [Value::Int(n)] => Ok(Value::Int(n + 1)),
                    _ => Ok(Value::nil()),
                }),
            )?;
            ed.define_command(
                Command::new("counter-bump", Effect::Pure, "Answer 1.", here!())
                    .returns(|_, _| Ok(Value::Int(1))),
            );
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

fn editor() -> (Editor, Arc<MemFs>, Arc<MemNet>) {
    let mut ed = Editor::new();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/Users/me");
    fs.add_file("/Users/me/notes/a.txt", "a");
    fs.add_file("/Users/me/secret.txt", "s");
    fs.add_dir("/Users/me/drafts");
    ed.set_file_system(fs.clone());
    let net = Arc::new(MemNet::new());
    for url in [
        "https://example.org/a",
        "https://api.example.org/b",
        "https://evil.example/c",
        "https://dav.example/f",
        "https://dav.example:8443/f",
    ] {
        net.serve(url, "text/plain", "x");
    }
    ed.set_fetcher(net.clone());
    edom_api::host::register(&mut ed, counter());
    edom_api::host::register(&mut ed, reader());
    (ed, fs, net)
}

fn call(ed: &mut Editor, function: &str, arg: &str) -> String {
    match ed.call_function_sync(function, vec![Value::Str(arg.to_owned())]) {
        Ok(Value::Str(s)) => s,
        other => panic!("{function}: {other:?}"),
    }
}

// spec: packages/model#R21
#[test]
fn a_native_package_reads_and_writes_only_the_files_its_manifest_declares() {
    let (mut ed, fs, _) = editor();
    assert_eq!(call(&mut ed, "reader-read", "/Users/me/notes/a.txt"), "ok");
    let secret = call(&mut ed, "reader-read", "/Users/me/secret.txt");
    assert!(
        secret.contains("reader may not read /Users/me/secret.txt")
            && secret.contains("its manifest declares no file power"),
        "{secret}"
    );
    // A path that climbs out of a declared directory is the path it names.
    let climbed = call(&mut ed, "reader-read", "/Users/me/notes/../secret.txt");
    assert!(climbed.contains("may not read"), "{climbed}");
    // `~/notes` is declared for reading only.
    let written = call(&mut ed, "reader-write", "/Users/me/notes/b.txt");
    assert!(written.contains("may not write"), "{written}");
    assert!(fs.file("/Users/me/notes/b.txt").is_none());
    assert_eq!(
        call(&mut ed, "reader-write", "/Users/me/drafts/b.txt"),
        "ok"
    );
    // The core's own access is not the package's: it is held to nothing.
    assert!(ed
        .broker()
        .files()
        .read(std::path::Path::new("/Users/me/secret.txt"), 10)
        .is_ok());
}

// spec: packages/model#R21
#[test]
fn a_native_package_reaches_only_the_hosts_and_the_configured_server_its_manifest_declares() {
    let (mut ed, _, net) = editor();
    assert_eq!(call(&mut ed, "reader-fetch", "https://example.org/a"), "ok");
    // A name under a declared host.
    assert_eq!(
        call(&mut ed, "reader-fetch", "https://api.example.org/b"),
        "ok"
    );
    let evil = call(&mut ed, "reader-fetch", "https://evil.example/c");
    assert!(
        evil.starts_with("denied: reader may not reach evil.example"),
        "{evil}"
    );
    // The server its setting names: none until the owner sets it.
    let unset = call(&mut ed, "reader-fetch", "https://dav.example/f");
    assert!(unset.starts_with("denied:"), "{unset}");
    ed.package_set(
        "reader",
        "server",
        Value::Str("https://dav.example/".into()),
    )
    .unwrap();
    assert_eq!(call(&mut ed, "reader-fetch", "https://dav.example/f"), "ok");
    // That server only: another port is another server.
    let port = call(&mut ed, "reader-fetch", "https://dav.example:8443/f");
    assert!(port.starts_with("denied:"), "{port}");
    // Set elsewhere, it follows.
    ed.package_set(
        "reader",
        "server",
        Value::Str("https://dav.example:8443/".into()),
    )
    .unwrap();
    assert!(call(&mut ed, "reader-fetch", "https://dav.example/f").starts_with("denied:"));
    assert_eq!(
        call(&mut ed, "reader-fetch", "https://dav.example:8443/f"),
        "ok"
    );
    assert!(
        !net.fetched().iter().any(|u| u.contains("evil.example")),
        "{:?}",
        net.fetched()
    );
}

// spec: packages/model#R21, packages/model#R20
#[test]
fn a_native_package_runs_only_the_programs_its_manifest_declares() {
    let (mut ed, _, _) = editor();
    assert_eq!(call(&mut ed, "reader-run", "wc"), "ok");
    let curl = call(&mut ed, "reader-run", "curl");
    assert!(curl.contains("may not run curl"), "{curl}");
    let listing = ed.packages_text();
    assert!(
        listing.contains("powers: (file \"~/notes\" read) (file \"~/drafts\" write) (net \"example.org\") (net #:setting \"reader-server\") (process \"wc\")"),
        "{listing}"
    );
}

// spec: packages/model#R85, packages/model#R16, packages/model#R18
#[test]
fn a_native_package_calls_and_advises_another_package_only_as_its_manifest_declares() {
    let (mut ed, _, _) = editor();
    let call_refused = call(&mut ed, "reader-call", "counter-next");
    assert!(
        call_refused.contains("reader may not call the function counter-next")
            && call_refused.contains("its manifest does not declare (function \"counter-next\")"),
        "{call_refused}"
    );
    let advise_refused = call(&mut ed, "reader-advise", "counter-bump");
    assert!(
        advise_refused.contains("its manifest does not declare (advise \"counter-bump\")"),
        "{advise_refused}"
    );
    // The same code, declared.
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || {
                let mut m = reader_manifest()
                    .power(Power::function("counter-next"))
                    .power(Power::advise("counter-bump"));
                m.name = "declared";
                m.settings.clear();
                m
            },
            enable: |ed| {
                ed.define_function(
                    Function::new("declared-call", "Call.", here!())
                        .run(|ed, args| answer(ed.call_sync(&text_arg(args), vec![Value::Int(1)]))),
                )?;
                ed.define_function(Function::new("declared-advise", "Advise.", here!()).run(
                    |ed, args| {
                        answer(ed.advise(
                            &text_arg(args),
                            AdviceHow::Before,
                            |_, _, _| Ok(Value::nil()),
                            AdviceProps::default(),
                        ))
                    },
                ))?;
                Ok(())
            },
            disable: None,
            on_set: None,
        },
    );
    assert!(ed.package_enabled("declared"), "{:?}", ed.packages());
    assert_eq!(call(&mut ed, "declared-call", "counter-next"), "ok");
    assert_eq!(call(&mut ed, "declared-advise", "counter-bump"), "ok");
    // Its own, it needs no power for.
    assert_eq!(call(&mut ed, "reader-call", "reader-read"), "ok");
}

/// A package whose `enable` hears `trust-declined-functions` (only the owner's code hears
/// it) and answers `annotate`, with the powers `powers` names.
fn listener(name: &'static str, declared: bool) -> NativePackage {
    let manifest: fn() -> Manifest = match declared {
        true => || {
            Manifest::new("listener-yes", "1", "Listens")
                .power(Power::hook("trust-declined-functions"))
                .power(Power::service("annotate"))
        },
        false => || Manifest::new("listener-no", "1", "Listens"),
    };
    assert!(name.starts_with("listener-"));
    NativePackage {
        manifest,
        enable: |ed| {
            ed.add_hook::<event::TrustDeclined>(|_, _| {})?;
            ed.provide::<service::Annotate>(|_, _| None)?;
            Ok(())
        },
        disable: None,
        on_set: None,
    }
}

// spec: packages/model#R85, packages/model#R83, packages/model#R84
#[test]
fn a_native_package_hears_and_answers_only_what_its_manifest_declares() {
    let (mut ed, _, _) = editor();
    edom_api::host::register(&mut ed, listener("listener-no", false));
    assert!(!ed.package_enabled("listener-no"));
    let error = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "listener-no")
        .and_then(|p| p.error)
        .unwrap_or_default();
    assert!(
        error.contains("its manifest does not declare (hook \"trust-declined-functions\")"),
        "{error}"
    );
    // Declared, an owner-only hook is heard: the owner built the package in.
    edom_api::host::register(&mut ed, listener("listener-yes", true));
    assert!(ed.package_enabled("listener-yes"), "{:?}", ed.packages());
    // The core's events, and its own, need nothing.
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || Manifest::new("plain", "1", "Hears the core"),
            enable: |ed| {
                ed.add_hook::<event::AfterSave>(|_, _| {})?;
                Ok(())
            },
            disable: None,
            on_set: None,
        },
    );
    assert!(ed.package_enabled("plain"), "{:?}", ed.packages());
    // A service without its power.
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || Manifest::new("teller", "1", "Answers"),
            enable: |ed| {
                ed.provide::<service::Annotate>(|_, _| None)?;
                Ok(())
            },
            disable: None,
            on_set: None,
        },
    );
    let error = ed
        .packages()
        .into_iter()
        .find(|p| p.name == "teller")
        .and_then(|p| p.error)
        .unwrap_or_default();
    assert!(
        error.contains("its manifest does not declare (service \"annotate\")"),
        "{error}"
    );
}
