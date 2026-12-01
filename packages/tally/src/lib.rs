//! The tally package: counting words, the example of docs/guide/06-native-package.md.
//!
//! A crate of its own, `edom-tally`: the core's fixture package (design §8.4), and a module
//! of `packages/api/tests/guide.rs`, which tests it. It uses `edom_api` and nothing of the
//! core.
//!
//! - `tally-words` (`C-c w`): the words of the buffer and the time to read them.
//! - `tally-file`: the words of the buffer's file, counted by the program the user names in
//!   `tally-program` (`wc` by default), on a thread of its own, with a progress reporter
//!   that `C-g` and `progress-cancel` cancel.
//! - `tally-mode`: while it is on in a buffer, saving the buffer says its words.
//! - `tally-count`: a function of the export registry (decision 0184), the words of the
//!   current buffer, which Rust (`ed.call`), the control Lisp (`(tally-count)`) and Elisp
//!   (`(funcall 'tally-count)`) call by name. `tally-words` returns the same count.
//! - `tally-counted-functions`: a hook of the package (decision 0186), run by `tally-words`
//!   with the buffer and its words, which other packages, the control Lisp and Elisp hear
//!   (`(add-hook 'tally-counted-functions f)`).

use edom_api::job::Job;
use edom_api::package::{event, Hook, Manifest, NativePackage, Power, SettingKind, SettingSpec};
use edom_api::process::{Principal, ProcessCommand, Run};
use edom_api::{
    here, BufferId, Command, Ed, Effect, Function, Mode, ProcessAccess, Value, WireError,
    BAD_INPUT, GLOBAL_LAYER,
};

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

fn enable(ed: &mut Ed) -> Result<(), WireError> {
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
    ed.define_command(
        Command::new(
            "tally-file",
            Effect::External,
            "Count the words of the buffer's file with the program of tally-program, in the \
             background.",
            here!(),
        )
        .run(|ed, inv| tally_file(ed, inv.buffer)),
    );
    ed.define_mode(
        Mode::new(
            "tally-mode",
            "Say the buffer's words each time it is saved.",
            here!(),
        )
        .lighter(" Tally"),
    )?;
    ed.add_hook::<event::AfterSave>(|ed, buffer| {
        if ed.mode_on("tally-mode", buffer) == Some(true) {
            if let Ok(said) = words_said(ed, buffer) {
                ed.set_message(said);
            }
        }
    })?;
    Ok(())
}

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

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn words(ed: &Ed, buffer: BufferId) -> Result<usize, WireError> {
    Ok(count_words(&ed.buf(buffer)?.text()))
}

fn words_said(ed: &Ed, buffer: BufferId) -> Result<String, WireError> {
    let words = words(ed, buffer)?;
    let speed = ed.setting::<i64>("tally-words-per-minute").unwrap_or(200);
    let minutes = (words as i64 + speed - 1) / speed;
    Ok(format!("{words} words, {minutes} min to read"))
}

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
