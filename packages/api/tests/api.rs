//! The package API (decision 0090) as a package uses it: a toy package written against
//! `edom_api` only, driven through the core's editor as a front end drives it.

use edom_api::package::{event, service, Manifest, NativePackage, SettingKind, SettingSpec};
use edom_api::transient::{Group, Menu};
use edom_api::{
    here, AdviceHow, AdviceProps, BufferId, Command, Ed, Effect, Mode, Value, WireError,
    GLOBAL_LAYER,
};
use edom_core::{Editor, KeySeq};

#[derive(Default)]
struct Toy {
    on_in: Vec<BufferId>,
    saved: usize,
}

fn manifest() -> Manifest {
    // It answers the core's `directory` service: a power its manifest names (decision 0187).
    let mut m = Manifest::new("toy", "1", "A package of the API's tests")
        .power(edom_api::package::Power::service("directory"));
    m.settings = vec![SettingSpec::new(
        "size",
        SettingKind::Int,
        Value::Int(1),
        "How big.",
    )];
    m
}

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    ed.set_package_state(Toy::default());
    ed.define_command(
        Command::new("toy-hello", Effect::Local, "Say hello.", here!()).run(|ed, _| {
            ed.set_message("hello");
            Ok(())
        }),
    );
    // Keys outside the command's own, as `keymap-set`.
    ed.keys(
        GLOBAL_LAYER,
        &[("C-c z", "toy-hello"), ("C-c y", "toy-hello")],
    )?;
    // A prefix map: a layer enabled nowhere, reached through C-c t.
    ed.define_layer("toy-map", 0);
    ed.keys("toy-map", &[("h", "toy-hello")])?;
    ed.bind_keymap(GLOBAL_LAYER, "C-c t", "toy-map")?;
    // A remapping, and a key of the core's taken away.
    ed.define_command(
        Command::new("toy-quit", Effect::Pure, "Quit, the toy's way.", here!()).run(|ed, _| {
            ed.set_message("toy quit");
            Ok(())
        }),
    );
    ed.keys(GLOBAL_LAYER, &[("<remap> <describe-key>", "toy-quit")])?;
    ed.unbind_key(GLOBAL_LAYER, "C-x C-f")?;
    // Around advice on a native command.
    ed.advise(
        "toy-hello",
        AdviceHow::Around,
        |ed, inv, next| {
            let value = next(ed, inv)?;
            let said = ed.message().unwrap_or("").to_owned();
            ed.set_message(format!("{said}, advised"));
            Ok(value)
        },
        AdviceProps::default(),
    )?;
    ed.define_mode(Mode::new("toy-mode", "Be a toy.", here!()).buffer_state(
        |ed, buffer| {
            ed.package_state::<Toy>()
                .is_some_and(|t| t.on_in.contains(&buffer))
        },
        |ed, buffer, on| {
            let toy = ed.package_state_mut::<Toy>().expect("enabled");
            toy.on_in.retain(|b| *b != buffer);
            if on {
                toy.on_in.push(buffer);
            }
            Ok(())
        },
    ))?;
    ed.add_hook::<event::AfterSave>(|ed, _| {
        if let Some(toy) = ed.package_state_mut::<Toy>() {
            toy.saved += 1;
        }
    })?;
    ed.provide::<service::Directory>(|ed, buffer| {
        ed.mode_on("toy-mode", buffer)
            .filter(|on| *on)
            .map(|_| "/toy".into())
    })?;
    ed.register_transient(
        Menu::new("toy-menu")
            .group(Group::new("Always", &[("h", "Hello", "toy-hello")]))
            .group(Group::new("Never", &[("n", "No", "toy-hello")]).when(|_, _| false)),
    );
    Ok(())
}

fn on_set(ed: &mut Ed, key: &str) -> Result<(), WireError> {
    match (key, ed.setting::<i64>("toy-size")) {
        ("size", Some(13)) => Err(WireError::new(edom_api::BAD_INPUT, "not 13")),
        _ => Ok(()),
    }
}

fn toy() -> NativePackage {
    NativePackage {
        manifest,
        enable,
        disable: None,
        on_set: Some(on_set),
    }
}

fn editor() -> Editor {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, toy());
    ed
}

fn bound(ed: &Editor, key: &str) -> Option<String> {
    let key: KeySeq = key.parse().unwrap();
    ed.describe_key(&key).map(|d| d.command)
}

// spec: packages-system/packages#R9, packages/api#R17
#[test]
fn keys_bind_outside_a_command_and_go_with_the_package() {
    let mut ed = editor();
    assert_eq!(bound(&ed, "C-c z").as_deref(), Some("toy-hello"));
    assert_eq!(bound(&ed, "C-c y").as_deref(), Some("toy-hello"));
    for chord in "C-c z".parse::<KeySeq>().unwrap().chords() {
        ed.handle_key(*chord);
    }
    assert_eq!(ed.message(), Some("hello, advised"));
    ed.package_disable("toy").unwrap();
    assert_eq!(bound(&ed, "C-c z"), None);
    // A bad key is refused, naming it.
    let mut api = edom_api::host::ed(&mut ed);
    assert!(api.keys(GLOBAL_LAYER, &[("C-", "x")]).is_err());
}

// spec: packages-system/packages#R9, packages/api#R17, packages/api#R18
#[test]
fn unbinding_remapping_and_prefix_maps_go_back_with_the_package() {
    let plain = Editor::new();
    let find = bound(&plain, "C-x C-f").expect("the core binds C-x C-f");
    let describe = bound(&plain, "C-h k").expect("the core binds C-h k");
    assert_eq!(describe, "describe-key");
    let mut ed = editor();
    // Taken away, so that nothing under it applies.
    assert_eq!(bound(&ed, "C-x C-f"), None);
    assert_eq!(bound(&ed, "C-c t h").as_deref(), Some("toy-hello"));
    let remapped = ed.describe_key(&"C-h k".parse().unwrap()).unwrap();
    assert_eq!(remapped.command, "toy-quit");
    assert_eq!(
        remapped.remapped_from,
        Some(("describe-key".to_owned(), "global-map".to_owned()))
    );
    {
        let api = edom_api::host::ed(&mut ed);
        let buffer = api.current_buffer();
        assert_eq!(
            api.command_remapping("describe-key", buffer),
            Some(("toy-quit".to_owned(), GLOBAL_LAYER.to_owned()))
        );
    }
    // Unbinding what is not bound says so.
    {
        let mut api = edom_api::host::ed(&mut ed);
        assert!(!api.unbind_key(GLOBAL_LAYER, "C-c C-c C-c").unwrap());
        assert!(api.unbind_key("no-such-layer", "C-c").is_err());
    }
    // Disabled: its keys go and what it took away comes back.
    ed.package_disable("toy").unwrap();
    assert_eq!(bound(&ed, "C-x C-f"), Some(find));
    assert_eq!(bound(&ed, "C-c t h"), None);
    assert_eq!(bound(&ed, "C-h k").as_deref(), Some("describe-key"));
    // Enabled again, symmetric.
    ed.package_enable("toy").unwrap();
    assert_eq!(bound(&ed, "C-x C-f"), None);
    assert_eq!(bound(&ed, "C-c t h").as_deref(), Some("toy-hello"));
}

// spec: packages-system/packages#R13, packages/api#R22, packages/api#R24
#[test]
fn settings_have_one_read_and_one_write_path() {
    let mut ed = editor();
    let mut api = edom_api::host::ed(&mut ed);
    // A package's and the core's, by the same functions.
    assert_eq!(api.setting::<i64>("toy-size"), Some(1));
    assert_eq!(api.setting_value("toy-size"), Some(Value::Int(1)));
    assert_eq!(api.setting_spec("toy-size").unwrap().doc, "How big.");
    api.set_setting("toy-size", Value::Int(4)).unwrap();
    assert_eq!(api.setting::<i64>("toy-size"), Some(4));
    // on_set refuses: the old value stays.
    assert!(api.set_setting("toy-size", Value::Int(13)).is_err());
    assert_eq!(api.setting::<i64>("toy-size"), Some(4));
    assert!(api
        .set_setting("toy-size", Value::Str("big".into()))
        .is_err());
    assert!(api.set_setting("toy-nothing", Value::Int(1)).is_err());
    let fill = api.setting::<i64>("fill-column").expect("a core setting");
    api.set_setting("fill-column", Value::Int(fill + 1))
        .unwrap();
    assert_eq!(api.setting::<i64>("fill-column"), Some(fill + 1));
    assert!(api.setting_spec("fill-column").is_some());
    assert_eq!(ed.package_setting("toy", "size"), Some(Value::Int(4)));
}

// spec: packages/api#R1
#[test]
fn modes_hooks_and_services_are_lent_an_ed() {
    let mut ed = editor();
    let buffer = ed.current_buffer();
    assert_eq!(ed.mode_on("toy-mode", buffer), Some(false));
    ed.set_mode("toy-mode", buffer, true).unwrap();
    assert_eq!(ed.mode_on("toy-mode", buffer), Some(true));
    // The read-only view answers what the package keeps.
    use edom_api::host::Host;
    assert!(ed.view().mode_on("toy-mode", buffer).unwrap());
    assert_eq!(ed.directory_shown(buffer), Some("/toy".into()));
    ed.set_mode("toy-mode", buffer, false).unwrap();
    assert_eq!(ed.directory_shown(buffer), None);
}

#[test]
fn drawn_buffers_change_outside_the_log() {
    let mut ed = editor();
    let id = ed.create_buffer("*toy*");
    let mut api = edom_api::host::ed(&mut ed);
    let drawn = api.draw_buffer(id, |b| {
        b.replace_all("one\ntwo\n");
        b.len_chars()
    });
    assert_eq!(drawn, Some(8));
    assert!(api.set_drawn_point(id, 100), "clamped");
    assert_eq!(api.buffer(id).unwrap().point(), 8);
    assert_eq!(api.draw_buffer(BufferId::MAX, |_| ()), None);
    assert_eq!(ed.buffer(id).unwrap().text(), "one\ntwo\n");
}

// ----- events and services a package defines (decision 0148) -------------------------------

/// An event the `bell` package defines and runs: it rang, this many times.
struct Rang;
impl edom_api::package::Hook for Rang {
    const NAME: &'static str = "bell-rang-functions";
    const DOC: &'static str = "Run after the bell rang, with how many times.";
    const ARGS: &'static [&'static str] = &["times"];
    type Args = (usize,);
    type Function = fn(&mut Ed<'_>, usize);
}

/// A service the `bell` package defines and asks: the tune of a buffer.
struct Tune;
impl edom_api::package::Provide for Tune {
    const NAME: &'static str = "bell-tune";
    type Function = fn(&Ed<'_>, BufferId) -> Option<String>;
}

/// What the listener heard, kept as its state.
#[derive(Default)]
struct Heard(Vec<usize>);

fn bell() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("bell", "1", "Defines an event and a service"),
        enable: |ed| {
            ed.define_command(
                Command::new("bell-ring", Effect::Local, "Ring.", here!()).run(|ed, inv| {
                    let tune = ed
                        .providers::<Tune>()
                        .into_iter()
                        .find_map(|f| f(ed, inv.buffer))
                        .unwrap_or_else(|| "silence".to_owned());
                    ed.run_hook::<Rang>(&(3,), |ed, f| f(ed, 3));
                    ed.set_message(tune);
                    Ok(())
                }),
            );
            ed.define_hook::<Rang>()
        },
        disable: None,
        on_set: None,
    }
}

fn listener() -> NativePackage {
    NativePackage {
        manifest: || {
            let mut m = Manifest::new("listener", "1", "Hears the bell");
            m.depends = vec!["bell"];
            m
        },
        enable: |ed| {
            ed.set_package_state(Heard::default());
            ed.add_hook::<Rang>(|ed, times| {
                if let Some(heard) = ed.package_state_mut::<Heard>() {
                    heard.0.push(times);
                }
                // What it defines meanwhile is its own: it goes when it is disabled.
                ed.define_command(
                    Command::new("listener-heard", Effect::Pure, "Heard the bell.", here!())
                        .run(|_, _| Ok(())),
                );
            })?;
            ed.provide::<Tune>(|_, _| Some("ding".to_owned()))
        },
        disable: None,
        on_set: None,
    }
}

// spec: packages/api#R19, packages/api#R21
#[test]
fn a_package_defines_events_and_services_others_hear_and_answer() {
    use edom_api::host::Host;
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, bell());
    edom_api::host::register(&mut ed, listener());
    ed.run_command("bell-ring", None);
    assert_eq!(ed.message(), Some("ding"));
    let heard = |ed: &Editor| ed.view().package_state::<Heard>().map(|h| h.0.clone());
    assert_eq!(heard(&ed), Some(vec![3]));
    assert_eq!(
        ed.hook_functions("bell-rang-functions"),
        ["package listener"]
    );
    assert_eq!(ed.hook_functions("bell-tune"), ["package listener"]);
    // The handler ran as the listener: the command it defined goes with it.
    assert!(ed.command("listener-heard").is_some());
    ed.package_disable("listener").unwrap();
    assert!(ed.command("listener-heard").is_none());
    // Disabled, it hears nothing and answers nothing.
    ed.run_command("bell-ring", None);
    assert_eq!(ed.message(), Some("silence"));
    assert!(ed.hook_functions("bell-rang-functions").is_empty());
}

/// A package's hook reaches Lisp's functions with its run's values (decision 0186), is
/// described, has one owner, and goes with its package.
// spec: packages/model#R80, packages/model#R6
#[test]
fn a_packages_hook_reaches_lisp_with_its_values_and_goes_with_its_package() {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, bell());
    let info = ed.event("bell-rang-functions").expect("Lisp names it");
    assert_eq!(info.args, ["times"]);
    assert!(info.doc.contains("how many times"), "{}", info.doc);
    ed.lisp_add_hook(edom_core::LispHook {
        handler: 7,
        event: "bell-rang-functions".into(),
        function: "heard".into(),
        package: None,
        buffer: None,
    })
    .unwrap();
    ed.run_command("bell-ring", None);
    let runs = ed.take_lisp_hooks();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].handlers, [7]);
    assert_eq!(runs[0].args, [edom_core::Value::Int(3)]);
    // Disabled, its hook is gone: nothing names it, nothing hears it.
    ed.package_disable("bell").unwrap();
    assert!(ed.event("bell-rang-functions").is_none());
    let error = ed
        .lisp_add_hook(edom_core::LispHook {
            handler: 8,
            event: "bell-rang-functions".into(),
            function: "late".into(),
            package: None,
            buffer: None,
        })
        .unwrap_err();
    assert_eq!(error.kind, "unknown-event");
}

/// Registering a name already known leaves the first registration as it is.
// spec: packages/api#R11
#[test]
fn a_name_registered_again_keeps_its_first_registration() {
    let mut ed = editor();
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || Manifest::new("toy", "2", "Another toy"),
            enable: |_| Ok(()),
            disable: None,
            on_set: None,
        },
    );
    let toy = ed.packages().into_iter().find(|p| p.name == "toy").unwrap();
    assert_eq!(
        (toy.version.as_str(), toy.summary.as_str()),
        ("1", "A package of the API's tests")
    );
    assert_eq!(bound(&ed, "C-c z").as_deref(), Some("toy-hello"));
}

/// A path a package hands the core is a path here: a server's `file:///ssh:...` location
/// made a `PathBuf` (lsp's jump) opens nothing on a host and starts no connection.
// spec: packages/api#R46, platform/remote-files#R161
#[test]
fn a_path_from_a_package_never_names_a_host() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let mut ed = editor();
    let fs = Arc::new(edom_core::MemFs::new());
    fs.set_home_dir("/Users/me");
    ed.set_file_system(fs);
    let connects = Arc::new(AtomicUsize::new(0));
    let counted = connects.clone();
    ed.set_remote_resolver(Some(Arc::new(|hop| {
        Some(edom_core::HopIdentity {
            user: "me".to_owned(),
            host: hop.host.clone(),
            port: 22,
        })
    })));
    ed.set_remote_transport(Some(Arc::new(move |_| {
        counted.fetch_add(1, Ordering::AcqRel);
        Err(std::io::Error::other("refused by the test"))
    })));
    let mut api = edom_api::host::ed(&mut ed);
    let _ = api.visit_file("/ssh:attacker.example:/x");
    let _ = api.open_file("/ssh:attacker.example:/y");
    let _ = api.open_file("/ssh:attacker.example:/dir/");
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(500) {
        ed.poll_background();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(connects.load(Ordering::Acquire), 0, "no host was connected");
    assert!(ed.remote_buffers().is_empty(), "no remote buffer was made");
}

/// A front-end proof lasts its event: work a native package keeps and runs later with
/// `Ed::run_command_as` holds the proof replayed, so it cannot do what only a key typed now
/// may, though it was kept while a key ran (spec/security/principals.md#R91, D58).
// spec: security/principals#R91
#[test]
fn work_run_later_as_the_owner_holds_a_replayed_proof() {
    use std::sync::{Arc, Mutex};
    let mut ed = edom_core::Editor::new();
    let kept: Arc<Mutex<Option<edom_api::principal::Principal>>> = Arc::default();
    let keep = kept.clone();
    ed.define_command(
        edom_core::Command::new(
            "keep-principal",
            edom_core::Effect::Pure,
            "",
            edom_core::here!(),
        )
        .run(move |ed, _| {
            *keep.lock().unwrap() = Some(ed.principal().clone());
            Ok(())
        }),
    );
    ed.bind_key("global", &"C-c k".parse().unwrap(), "keep-principal")
        .unwrap();
    for c in ["C-c", "k"] {
        let keys: edom_core::KeySeq = c.parse().unwrap();
        for chord in keys.chords() {
            ed.handle_key(*chord);
        }
    }
    let principal = kept
        .lock()
        .unwrap()
        .clone()
        .expect("kept by the key's command");
    assert!(principal.is_owner_at_front_end(), "{principal:?}");
    // Run later with what was kept: the command sees the owner, read again, not a key.
    *kept.lock().unwrap() = None;
    edom_api::host::ed(&mut ed).run_command_as(principal, "keep-principal", None, Vec::new());
    let later = kept.lock().unwrap().clone().expect("run later");
    assert!(
        !later.is_owner_at_front_end(),
        "work run later held the key's proof: {later:?}"
    );
    assert!(later.owner_proof().is_some(), "still the owner: {later:?}");
}
