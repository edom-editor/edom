//! `edom-shell --script`'s keys and commands are the script's, not the owner's at the front
//! end: they answer no question only he answers and run no command kept for his own key
//! (spec/security/principals.md#R91, grants-trust R47, D59). The script runs through
//! `ScriptRun::advance`, as the app's event loop runs it. Skipped, visibly, on a machine
//! with no usable GPU.

use edom_shell::runner::ScriptRun;
use edom_shell::script::parse;
use petra::{Engine, KeyChord, Session};

fn engine(name: &str) -> Option<Engine> {
    match Engine::new(Session::headless(edom_dist::editor())) {
        Ok(engine) => Some(engine),
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn run(engine: &mut Engine, script: &str) {
    let mut run = ScriptRun::new(parse(script).expect("a script"));
    for _ in 0..20 {
        run.advance(engine, None);
    }
}

// spec: security/principals#R91, security/grants-trust#R47
#[test]
fn a_scripts_keys_answer_no_question_only_the_owner_answers() {
    let Some(mut engine) = engine("a_scripts_keys_answer_no_question_only_the_owner_answers")
    else {
        return;
    };
    let dir = std::path::Path::new("/edom-script-keys-test/project");
    assert!(!engine
        .editor_mut()
        .trusted_or_ask(dir, "a test would run its code"));
    // Asked between commands.
    engine.key(KeyChord::ctrl('g'));
    assert!(engine.editor().minibuffer().is_some_and(|m| m.owner_only()));
    run(&mut engine, "type session\nkey RET\n");
    assert!(
        !engine.editor().is_trusted(dir),
        "the script's keys answered the owner's question"
    );
}

// spec: security/principals#R91, security/grants-trust#R47
#[test]
fn a_scripts_command_runs_no_command_kept_for_the_owners_key() {
    let Some(mut engine) = engine("a_scripts_command_runs_no_command_kept_for_the_owners_key")
    else {
        return;
    };
    run(&mut engine, "command trust-directory\n");
    assert!(
        engine.editor().minibuffer().is_none(),
        "the script ran trust-directory: {:?}",
        engine.editor().minibuffer().map(|m| m.prompt().to_owned())
    );
}

/// With `--script-answers` the run stands for the owner, as edom's own windowed tests need:
/// its keys answer his questions.
// spec: security/grants-trust#R47
#[test]
fn a_script_given_the_owners_answers_answers_his_questions() {
    let Some(mut engine) = engine("a_script_given_the_owners_answers_answers_his_questions") else {
        return;
    };
    let dir = std::path::Path::new("/edom-script-answers-test/project");
    assert!(!engine
        .editor_mut()
        .trusted_or_ask(dir, "a test would run its code"));
    engine.key(KeyChord::ctrl('g'));
    let mut run = ScriptRun::new(parse("type session\nkey RET\n").unwrap()).answering(true);
    for _ in 0..20 {
        run.advance(&mut engine, None);
    }
    assert!(
        engine.editor().is_trusted(dir),
        "{:?}",
        engine.editor().message()
    );
}
