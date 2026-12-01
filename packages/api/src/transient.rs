//! Transient menus (magit's transients): a package defines its menus as data, and opens
//! them with [`Ed::transient_open`].

use edom_core::{BufferId, Editor};

use crate::Ed;

pub use edom_core::transient::{Arg, ArgKind, Suffix};

/// A group of a menu's suffixes, under a title.
#[derive(Clone)]
pub struct Group {
    inner: edom_core::transient::Group,
}

impl Group {
    /// A group titled `title` of `(key, description, command)` suffixes.
    pub fn new(title: &str, suffixes: &[(&str, &str, &str)]) -> Group {
        Group {
            inner: edom_core::transient::Group::new(title, suffixes),
        }
    }

    /// Shown, and its keys bound, only when `condition` says so of the buffer the menu is
    /// for (a rebase in progress).
    pub fn when(
        self,
        condition: impl Fn(&Ed<'_>, BufferId) -> bool + Send + Sync + 'static,
    ) -> Group {
        Group {
            inner: self
                .inner
                .when(move |editor: &Editor, buffer| condition(&Ed::shared(editor), buffer)),
        }
    }
}

/// A menu: the command that opens it, its arguments and its groups of suffixes.
#[derive(Clone)]
pub struct Menu {
    inner: edom_core::transient::Menu,
}

impl Menu {
    /// A menu opened by the command `name`, which is its buffer's name too.
    pub fn new(name: &str) -> Menu {
        Menu {
            inner: edom_core::transient::Menu::new(name),
        }
    }

    pub fn args(self, args: Vec<Arg>) -> Menu {
        Menu {
            inner: self.inner.args(args),
        }
    }

    /// The arguments on when it opens, as passed (`--autostash`).
    pub fn defaults(self, defaults: &[&str]) -> Menu {
        Menu {
            inner: self.inner.defaults(defaults),
        }
    }

    pub fn group(self, group: Group) -> Menu {
        Menu {
            inner: self.inner.group(group.inner),
        }
    }

    /// The command that opens it.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub(crate) fn into_core(self) -> edom_core::transient::Menu {
        self.inner
    }
}
