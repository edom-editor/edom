# Writing a native package

A native package is a Rust crate compiled into edom. It has what a Lisp package has
(commands, settings, keys, hooks, modes, advice) under the same names, and it can do what
Lisp should not: work on every keystroke, parse a program's output on a thread, speak a
protocol. edom's own packages are written this way: `edom-lsp`, `edom-magit`, `edom-majutsu`,
`edom-dired`, `edom-helia` and the rest, each in a repository of its own.

This page builds `tally`, a package that counts words. Its source is
`packages/tally/src/lib.rs` (the crate `edom-tally`, also the core's fixture package),
tested by `packages/api/tests/guide.rs`. The reference
is the "Writing a native package" section of [`docs/reference/packages.md`](../reference/packages.md), and the
rustdoc of `packages/api`.

## The crate and the facade

A package depends on `edom-api`, the package API, and never on `edom-core`:

```toml
[package]
name = "edom-tally"
description = "The tally package: count words, over the package API"
version.workspace = true
edition.workspace = true
license.workspace = true
repository.workspace = true
readme.workspace = true
publish.workspace = true

[dependencies]
# The package API, not the core (decision 0039; packages/api/tests/facade.rs).
edom-api.workspace = true

[dev-dependencies]
# Tests drive the whole editor, so they may use the core directly.
edom-core.workspace = true

[lints]
workspace = true
```

Everything a package may do is a method of `edom_api::Ed`, the editor as a package sees it.
The core lends one to every function a package hands it: a command's handler, a hook
function, a service, a mode's state, `enable`, `disable` and `on_set`. `&mut Ed` may change
the editor; `&Ed` only reads it. The core's `Editor` is not reachable from the facade, so
the compiler keeps a package to the API, and `packages/api/tests/facade.rs` fails if a
package's crate depends on the core. The methods are grouped by concept in
`packages/api/src/ed/`: buffers, text, files, keys, commands, settings, hooks, modes,
prompts, processes, windows, the web, capabilities.

To put the crate into an app, name it in a distribution: a crate of its own (the owner's is
`~/edom-packages/dist`) whose `Cargo.toml` names `edom-shell`, `edom-dist` and the package
crates, and whose `main.rs` is one line, `edom_dist::main!(edom_tally)` with the others
(decision 0182). The core registers each after the packages it depends on. edom's own
`tally` sits in `packages/tally/` because the core's tests use it as their fixture package.

## The package

```rust
/// The package's name: its principal, and the prefix of its settings.
pub const PACKAGE: &str = "tally";

/// The registry's entry: what a distribution names (`edom_dist::main!`).
pub fn package() -> NativePackage {
    NativePackage {
        manifest,
        enable,
        disable: None,
        on_set: Some(on_set),
    }
}
```

A `NativePackage` is four functions. `manifest` says what the package is before any of it
runs. `enable` registers what it makes; everything registered there (commands, layers,
keys, hooks, services, modes, its state) is recorded against the package and taken back
when the user disables it, and keys it unbound are bound again. `disable` is for what must
happen before that (stopping a server). `on_set` hears a setting change.

## The manifest, settings and programs

```rust
fn manifest() -> Manifest {
    let mut m = Manifest::new(PACKAGE, "0.1", "Count words");
    // What registering the package grants it to run: wc, by its file name.
    m = m.power(Power::process("wc"));
    m.settings = vec![
        SettingSpec::new(
            "words-per-minute",
            SettingKind::Int,
            Value::Int(200),
            "How many words a minute tally-words reckons the user reads.",
        ),
        // A program edom runs is named by the user, in a setting of kind Program.
        SettingSpec::new(
            "program",
            SettingKind::Program,
            Value::Str("wc".into()),
            "The program tally-file counts a file's words with: it is run as PROGRAM -w FILE.",
        ),
    ];
    m
}
```

The settings are the package's: `tally-words-per-minute` and `tally-program` to the user,
who sets them with `setopt` or `list-settings`, and to the package's own code, which reads
them with `ed.setting::<T>("tally-NAME")` each time it uses them. A package keeps no copy of
a setting (decision 0054).

Programs are the user's to name (decision 0101). A package runs, as its own principal, the
programs its manifest lists (here `wc`, compared by file name) and what its settings of kind
`SettingKind::Program` name as the user set them. It cannot name one itself:
`ed.set_setting("tally-program", ..)` from the package is refused, and so is a fetched Lisp
package's `setopt` of it. Make every setting that names a program a `Program` setting, and
the user can point it at another (`(setopt tally-program "gwc")`) without the package
being able to. `ed.may_run(&Principal::Core(PACKAGE), program)` says whether a program would be allowed now.

Everything else the package reaches is a power of its manifest too, and the core holds it
to them (decision 0187): `Power::file("~/notes", Access::Read)` (or `Write`) for the files
it reads through `ed.files()`, a socket included; `Power::net("example.org")` for the hosts
`ed.net()` reaches, and the names under them; `Power::net_setting("tally-server")` for the
server the user names in a setting; `Power::data_dir(Access::Write)` for edom's own
directory; and `Power::function`, `advise`, `hook` and `service` for another package's
function, command or hook, and a service of the core's (`annotate`, `save`). Its own need
none, nor the core's events. What it lacks is refused, naming the power; run its tests
with `EDOM_POWER_LOG=FILE` to see every power it used. `list-packages` shows them.
`manifest.depends` names packages that must be enabled with it.

`on_set` is called after `enable` for each setting the user set, and whenever one changes.
It is for what must happen at once; an error refuses the value and puts the old one back:

```rust
/// A setting changed: refuse a speed of zero or less (the old value stays).
fn on_set(ed: &mut Ed, name: &str) -> Result<(), WireError> {
    match (name, ed.setting::<i64>("tally-words-per-minute")) {
        ("words-per-minute", Some(n)) if n < 1 => Err(WireError::new(
            BAD_INPUT,
            "tally-words-per-minute is at least 1",
        )),
        _ => Ok(()),
    }
}
```

## Commands and keys

```rust
    ed.define_command(
        Command::new(
            "tally-words",
            Effect::Pure,
            "Say how many words the buffer has, and how long they take to read.",
            here!(),
        )
        .keys(&[(GLOBAL_LAYER, "C-c w")])
        .returns(|ed, inv| {
            let said = words_said(ed, inv.buffer)?;
            ed.set_message(said);
            let count = words(ed, inv.buffer)?;
            let buffer = inv.buffer;
            ed.run_hook::<Counted>(&(buffer, count), |ed, f| f(ed, buffer, count));
            Ok(Value::Int(count as i64))
        }),
    );
    ed.define_hook::<Counted>()?;
    ed.define_function(
        Function::new("tally-count", "The words of the current buffer.", here!())
            .effect(Effect::Pure)
            .run(|ed, _args| {
                let buffer = ed.current_buffer();
                Ok(Value::Int(words(ed, buffer)? as i64))
            }),
    )?;
```

`Command::new` takes the name, the effect class, the docstring and `here!()`, the source
location `describe-key` shows. `.keys` binds keys with the command; `ed.keys(layer, &[(key,
command), ..])` binds others, `ed.unbind_key` is `keymap-unset`, `"<remap> <cmd>"` as a key
remaps a command, and `ed.bind_keymap` binds a key to a prefix map. Evil's layers exist in
every editor, so a package binds its evil keys (`edom_api::evil::EVIL_NORMAL_LAYER`) in
`enable` too. The handler gets the `Invocation`: the buffer, the prefix argument and the
arguments a caller gave. A command's edits through `ed.apply_ops` or `ed.edit` are one undo
step.

The effect class is checked as for Lisp: `tally-words` reads only, so it is `Pure`. A
command that starts a program is `External`.

`.run` takes a handler that returns nothing; `.returns` one with a value, which
`run-command` answers in every language (`(run-command 'tally-words)` is the count).
`ed.define_function` defines a function of the registry (decision 0184): Rust calls it with
`ed.call("tally-count", args, then)` or `ed.call_sync`, the control Lisp as `(tally-count)`,
Elisp as `(funcall 'tally-count)`. Another package calls it only with a `function` grant.

## State, hooks and services

A package that keeps something while it is enabled makes it its state in `enable`:
`ed.set_package_state(value)`, one value per type, read with `ed.package_state::<T>()`. It
goes when the package is disabled. Tally keeps nothing.

A hook is an event many hear: `ed.add_hook::<event::E>(f)`, Emacs's `add-hook`. Each
event's `Hook::Function` says what `f` is called with. `AfterSave` gives the buffer saved:

```rust
    ed.add_hook::<event::AfterSave>(|ed, buffer| {
        if ed.mode_on("tally-mode", buffer) == Some(true) {
            if let Ok(said) = words_said(ed, buffer) {
                ed.set_message(said);
            }
        }
    })?;
```

The events are in `edom_api::package::event`: `PostCommand`, `AfterSave`, `FindFile`,
`KillBuffer`, `ModeChange`, `AfterChangeMajorMode`, `WindowConfigurationChange`,
`BackgroundPoll` and the rest. A service is a question the core asks of whichever package
answers it, `ed.provide::<service::S>(f)`: the directory a buffer stands for
(`service::Directory`), the command a click on a part of the mode line runs
(`service::ModeLineClick`), the annotations beside a prompt's candidates
(`service::Annotate`). A service that only answers is lent `&Ed`.
`packages/api/tests/api.rs` provides one, and defines an event and a service of its own,
for packages built on it (decision 0148).

Tally defines a hook of its own, which `tally-words` runs once it has counted (decision
0186):

```rust
/// The hook `tally-words` runs once it has counted a buffer's words: with the buffer and
/// the count.
pub struct Counted;
impl Hook for Counted {
    const NAME: &'static str = "tally-counted-functions";
    const DOC: &'static str = "Run after tally-words counted a buffer's words, with the buffer \
                               and how many words it has.";
    const ARGS: &'static [&'static str] = &["buffer", "words"];
    type Args = (BufferId, usize);
    type Function = fn(&mut Ed<'_>, BufferId, usize);
}
```

`ed.define_hook::<Counted>()` in `enable` makes it a hook every language hears:
describe-variable lists it, another package subscribes with `ed.add_hook::<Counted>(f)`,
and the control Lisp and Elisp with `(add-hook 'tally-counted-functions f)`. `Args` is what
a run carries as values every language reads, a tuple of `ToValue`s in the order of `ARGS`;
`ed.run_hook::<Counted>(&args, call)` runs the native subscribers with `call` and then the
Lisp functions with `args`. `OWNER_ONLY = true` keeps a hook that carries the owner's data
from guarded packages; another package hears it only with a `hook` grant.

What a package shows on the mode line is a segment (decision 0150):
`ed.define_mode_line_segment("tally", SegmentPlace::Right, 60, 40, |ed, buffer| ...)`
returns the pieces to show for a buffer, each a `SegmentText` with its face and the
command a click runs. The segment is asked each frame, so it reads what the package keeps
and does no I/O.

## A mode

```rust
    ed.define_mode(
        Mode::new(
            "tally-mode",
            "Say the buffer's words each time it is saved.",
            here!(),
        )
        .lighter(" Tally"),
    )?;
```

`define_mode` makes the command `tally-mode`, its setting, `tally-mode-hook`,
`tally-mode-on-hook` and `tally-mode-off-hook`, and its `describe-mode` entry, as
`define-minor-mode` does. The core keeps whether it is on in each buffer, unless
`.buffer_state(get, set)` hands that to the package. `.layer("tally")` names a keymap
layer on wherever the mode is, above the major mode's, with a layer for each input state
(`tally/normal`, above evil's own keys) as a Lisp mode's keymap has, and `tally-mode-map`
is another name of it, Emacs's; `ed.alias_layer` gives a layer of the package
another name (`dired-mode-map` for `dired`). `.global()` makes a global mode, and
`ed.define_major_mode` makes a major mode.

## Programs, progress and cancellation

`tally-file` counts the words of the buffer's file with the user's program, without
holding up the editor:

```rust
fn tally_file(ed: &mut Ed, buffer: BufferId) -> Result<(), WireError> {
    let Some(file) = ed.buffer_file(buffer).map(|f| f.to_owned()) else {
        return Err(WireError::new(
            BAD_INPUT,
            "tally-file: the buffer visits no file",
        ));
    };
    // The user's program, read when it is used.
    let program = ed
        .setting::<String>("tally-program")
        .unwrap_or_else(|| "wc".into());
    let command = ProcessCommand::new(&program)
        .arg("-w")
        .arg(file.display().to_string());
    let access = ed.processes().clone();
    ed.spawn_job(
        Job::new("tally").progress(format!("Counting words with {program}")),
        // On the job's thread: C-g, progress-cancel or a remote cancel kills the program.
        move |ctx| run_counter(&access, &Run::new(command).token(ctx.token().clone())),
        // Back on the editor's thread.
        |ed, said| ed.set_message(said),
    )?;
    Ok(())
}
```

- What the package reaches outside the editor it reaches through one facade per
  capability of the broker (`files()`, `net()`, `processes()`, `secrets()`, `trust()`;
  never the grants, which are the owner's): `ed.processes()` is the process choke point,
  cloned for the job. It starts a program as the package's principal after the checks
  (the manifest's list, the user's settings, a directory's trust when the command says it
  runs a project's code with `runs_code_from`), in the environment of its project. A
  package never uses `std::process`.
- `ed.spawn_job(job, work, then)` runs `work` on a thread of its own and `then`, with what
  `work` returned, back on the editor's thread. The thread cannot touch the editor; what it
  must hand over while it runs it posts (`ctx.post(|ed| ..)`), and that runs before
  `then`. Once the package is disabled nothing of its jobs runs.
- `Job::progress(message)` shows the job in the mode line as Emacs's
  `make-progress-reporter` would, until `work` returns; `ctx.reporter()` is the reporter,
  for `update(n)` with a range.
- `Run` is a program run to its end with bounds: what it prints is kept up to a limit
  (16 MiB unless `.limit(n)` says), `.deadline(d)` kills it when it runs too long, and
  `.token(t)` when the token is cancelled. `run_bounded` says how it ended (`code`,
  `stdout`, `stderr`, `truncated`, `timed_out`, `cancelled`), and the package says that in
  its own words:

```rust
/// Run the counter to its end, or until the job is cancelled, and say what it found.
fn run_counter(access: &ProcessAccess, run: &Run) -> String {
    let program = &run.command.program;
    let out = match access.run_bounded(run, &Principal::Core(PACKAGE).into()) {
        Ok(out) => out,
        Err(e) => return format!("tally: {}", e.message),
    };
    if out.cancelled {
        return format!("tally: {program} was cancelled");
    }
    match (&out.read_error, out.code) {
        (None, Some(0)) => match out.stdout_text().split_whitespace().next() {
            Some(n) => format!("{n} words in the file"),
            None => format!("tally: {program} said nothing"),
        },
        _ => format!("tally: {program} failed: {}", out.stderr.trim()),
    }
}
```

The job's token is how it is cancelled. `C-g` right after the command that started it,
`M-x progress-cancel`, and a remote-control `cancel` of the request that ran it all cancel
the token, and the run kills the program.

## Testing it

A package's tests may use the core: they build an `Editor`, register the package as a
front end would, fake the programs it runs, and drive it with keys and commands:

```rust
/// An editor with tally registered, programs faked by `processes`.
fn editor(processes: &Arc<MemProcesses>) -> Editor {
    let mut ed = Editor::new();
    ed.set_process_runner(processes.clone());
    edom_api::host::register(&mut ed, tally::package());
    ed
}
```

`MemProcesses` stands in for the system's programs: each program is a function from the
command line to what it prints and how it exits, and `.held()` keeps one running until it
is killed. A job's answer comes on another thread, so the test polls as the editor does:

```rust
fn a_cancelled_job_kills_its_program() {
    let processes = Arc::new(MemProcesses::new());
    processes.program("wc", |_| FakeRun::prints("").held());
    let mut ed = editor(&processes);
    let dir = temp_dir("tally-cancel");
    visit(&mut ed, &dir, "x\n");
    ed.run_command("tally-file", None);
    let jobs = ed.api().progress_reporters();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].message, "Counting words with wc");
    assert!(ed.api().cancel_progress(jobs[0].id));
    wait_for_message(&mut ed, "tally: wc was cancelled");
    assert_eq!(processes.kills(), 1);
    assert!(ed.api().progress_reporters().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
```

`editor.api()` lends the test editor as an `Ed`, to call the package API as the package
would; `editor.package_set(PACKAGE, NAME, value)` sets a setting as the user does. The
other tests of `packages/api/tests/guide.rs` check the key, the setting and `on_set`, that a
program is the user's to name, the mode's hook, and that disabling the package takes its
commands and keys away. Run them with `cargo test -p edom-api --test all -- guide::`.

Once the crate is in a distribution, a user's `(use-package tally #:custom
((tally-words-per-minute 250)))` configures it and `#:disabled #t` turns it off, as for any
of edom's packages. `PACKAGE_API_VERSION` is the version of the facade a manifest is
checked against; a change to `packages/api` that breaks packages raises it.

Next: [trust and capabilities](07-trust.md).
