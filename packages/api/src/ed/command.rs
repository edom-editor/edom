//! Commands: defining commands, asking about them and running them (decision 0059).

use super::*;

/// # Commands
///
/// Defining commands, asking about them and running them (decision 0059).
impl Ed<'_> {
    /// Run a command by name with arguments for `principal`, as work kept for it runs
    /// later (API 30, spec/security/principals.md#R76): pass what [`Ed::principal`] said
    /// when the work was kept. The owner's proof is replayed here whatever is passed: a
    /// key's proof lasts its event (R91).
    pub fn run_command_as(
        &mut self,
        principal: crate::principal::Principal,
        name: &str,
        prefix_arg: Option<i64>,
        args: Vec<Value>,
    ) -> KeyOutcome {
        self.core_mut()
            .run_command_as(principal.replayed(), name, prefix_arg, args)
    }

    /// Have the Lisp command `name` run with `args` once the command that calls this has
    /// returned, as the rest of the same key (Emacs's `call-interactively` of it in the
    /// command's last place). Ignored when the calling command fails, or was itself run by
    /// another command. Only a command declared external may hand on to an external one.
    /// Fails when there is no such command, when it evaluates code, and for anyone but the
    /// owner: nobody's code gets a command run with more rights than its own this way.
    pub fn then_run_lisp(&mut self, name: &str, args: Vec<Value>) -> Result<(), WireError> {
        let refused = |why: String| Err(WireError::new("not-allowed", why));
        if self.core().principal().is_guarded() {
            return refused(format!("Only the owner's key goes on with {name}"));
        }
        if self.core().command_evaluates(name) {
            return refused(format!("{name} evaluates code: no command goes on with it"));
        }
        if self.core().command(name).is_none() {
            return refused(format!("There is no command {name}"));
        }
        self.core_mut().then_run_lisp(name, args);
        Ok(())
    }

    /// Define a native command (decision 0059):
    /// `ed.define_command(Command::new(name, effect, doc, here!()).keys(..).run(f))`.
    /// Defining a command again replaces it.
    pub fn define_command(&mut self, command: Command) {
        self.core_mut().define_command(command.into_core())
    }

    /// Put advice on the command or function `name` (decision 0185, Emacs's
    /// `advice-add`): `how` is one of nadvice's combinators, `props` its `depth` and `name`.
    /// `advice` is called with the editor, the invocation (a function's arguments are its
    /// `args`) and `next`, the rest of the advice and the original, which `:around` advice
    /// runs or not; its value is what the combinator makes of it (the new argument list for
    /// `:filter-args`; for `:filter-return` it is called with the value as its only
    /// argument). The advice runs wherever the command or function is run through the
    /// registry, at any depth, as this package, held to the command's effect class. What
    /// it advises need not exist yet, but must be native: a Lisp runtime's command or
    /// function is refused with `not-sync`. Advising another principal's is decided for the
    /// request served now (spec/packages/model.md#R18).
    #[track_caller]
    pub fn advise(
        &mut self,
        name: &str,
        how: AdviceHow,
        advice: impl Fn(
                &mut Ed<'_>,
                &Invocation,
                &dyn Fn(&mut Ed<'_>, &Invocation) -> Result<Value, WireError>,
            ) -> Result<Value, WireError>
            + Send
            + Sync
            + 'static,
        props: AdviceProps,
    ) -> Result<AdviceId, WireError> {
        let caller = std::panic::Location::caller();
        let run: AdviceFn = Arc::new(
            move |editor: &mut Editor,
                  inv: &Invocation,
                  next: &dyn Fn(&mut Editor, &Invocation) -> Result<Value, WireError>| {
                let next = |ed: &mut Ed<'_>, inv: &Invocation| next(ed.core_mut(), inv);
                advice(&mut Ed::new(editor), inv, &next)
            },
        );
        self.core_mut().advise(NativeAdvice {
            name: name.to_owned(),
            how,
            props,
            source: SourceLoc {
                file: caller.file().to_owned(),
                line: caller.line(),
            },
            run,
        })
    }

    /// Take back advice [`Ed::advise`] added. Returns whether it was there.
    pub fn unadvise(&mut self, id: AdviceId) -> bool {
        self.core_mut().unadvise(id)
    }

    /// Take back the advice this package put on `name` with the `name` property `label`.
    /// Returns whether there was one.
    pub fn unadvise_named(&mut self, name: &str, label: &str) -> bool {
        self.core_mut().unadvise_named(name, label)
    }
}
