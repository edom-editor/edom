//! Hooks and services: events many packages hear and questions the core asks (decision 0056).

use std::any::TypeId;

use super::*;
use edom_core::package::{HookKind, HookSpec};

use crate::package::HookArgs;

/// # Hooks and services
///
/// Events many packages hear and questions the core asks (decision 0056).
impl Ed<'_> {
    /// Subscribe to event `E` for this package: `ed.add_hook::<event::AfterSave>(|ed,
    /// buffer| ...)`, the core's events and those a package defines alike. The handler runs
    /// only while the package is enabled; outside a package's code (its `enable`) it is
    /// refused.
    pub fn add_hook<E: Hook>(&mut self, handler: E::Function) -> Result<(), WireError> {
        self.core_mut().register_hook(
            TypeId::of::<E>(),
            E::NAME,
            HookKind::Event,
            E::adapt(handler),
        )
    }

    /// Provide service `S` for this package: `ed.provide::<service::Save>(|ed, buffer|
    /// ...)`, the core's services and those a package defines alike. Asked only while the
    /// package is enabled; outside a package's code it is refused.
    pub fn provide<S: Provide>(&mut self, provider: S::Function) -> Result<(), WireError> {
        self.core_mut().register_hook(
            TypeId::of::<S>(),
            S::NAME,
            HookKind::Service,
            S::adapt(provider),
        )
    }

    /// Define hook `E` of this package (decision 0186): describe-variable lists it, and Lisp
    /// and Elisp hear it with `add-hook`, their functions called with its
    /// [`Hook::Args`]. A name the core's or another package's hook has is refused, as is a
    /// call outside the package's code (its `enable`). It goes when the package is disabled.
    pub fn define_hook<E: Hook>(&mut self) -> Result<(), WireError> {
        self.core_mut().define_native_hook(HookSpec {
            name: E::NAME.to_owned(),
            doc: E::DOC.to_owned(),
            args: E::ARGS.iter().map(|a| (*a).to_owned()).collect(),
            owner_only: E::OWNER_ONLY,
        })
    }

    /// Run hook `E`, which this package defines (the core runs its own), with `args`: its
    /// native subscribers, each as its package, in the order they subscribed, with `call`
    /// (`ed.run_hook::<HeadChanged>(&(repo.clone(),), |ed, f| f(ed, &repo))`); then, once
    /// the command or batch that runs it is done, the Lisp functions on it, with `args` as
    /// values (when it was defined with [`Ed::define_hook`]).
    pub fn run_hook<E: Hook>(&mut self, args: &E::Args, call: impl Fn(&mut Ed<'_>, E::Function)) {
        let subscribers = self
            .core()
            .registered_hooks::<E::Function>(TypeId::of::<E>());
        self.core_mut()
            .run_defined_hook(E::NAME, args.values(), |editor| {
                for (package, f) in subscribers {
                    editor.run_registered(package, |editor| call(&mut Ed::new(editor), f));
                }
            });
    }

    /// The providers of service `S`, which a package defines (the core asks its own), in
    /// the order they were provided: `ed.providers::<VcBuffer>().into_iter().find_map(|f|
    /// f(ed, buffer))`.
    pub fn providers<S: Provide>(&self) -> Vec<S::Function> {
        self.core()
            .registered_hooks::<S::Function>(TypeId::of::<S>())
            .into_iter()
            .map(|(_, f)| f)
            .collect()
    }
}
