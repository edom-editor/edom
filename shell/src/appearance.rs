//! The window's appearance and the editor's theme (decision 0019).
//!
//! With the theme on `auto` the window keeps the system's appearance, and the editor is
//! told it at start and whenever it changes (winit's `ThemeChanged`). With `light` or
//! `dark` chosen the window is given that appearance (`NSWindow.appearance`), so that its
//! web views, which follow the window, answer `prefers-color-scheme` with the editor's
//! theme. winit reports no system change while the window has an appearance of its own;
//! the system's is read again when the theme goes back to `auto`.

use petra::{Appearance, ThemeChoice};
use winit::window::Theme;

/// The editor's name for a window theme.
pub fn appearance_of(theme: Theme) -> Appearance {
    match theme {
        Theme::Light => Appearance::Light,
        Theme::Dark => Appearance::Dark,
    }
}

/// The appearance to give the window for a choice: none of its own for `auto`.
pub fn window_theme_for(choice: ThemeChoice) -> Option<Theme> {
    match choice {
        ThemeChoice::Light => Some(Theme::Light),
        ThemeChoice::Dark => Some(Theme::Dark),
        ThemeChoice::Auto => None,
    }
}

/// What the window was last given.
#[derive(Debug, Default)]
pub struct WindowAppearance {
    applied: Option<Option<Theme>>,
}

impl WindowAppearance {
    /// The appearance to give the window now for `choice`, if it is not what the window
    /// has: `Some(None)` takes the window's own appearance away.
    pub fn update(&mut self, choice: ThemeChoice) -> Option<Option<Theme>> {
        let wanted = window_theme_for(choice);
        (self.applied != Some(wanted)).then(|| {
            self.applied = Some(wanted);
            wanted
        })
    }

    /// Whether the window follows the system: a system change is then the editor's to
    /// know. Before the window was given anything, it does.
    pub fn follows_system(&self) -> bool {
        self.applied.flatten().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: engine/faces-themes#R45, shell/app#R56
    #[test]
    fn the_window_is_given_an_appearance_only_when_the_choice_changes() {
        let mut window = WindowAppearance::default();
        assert!(window.follows_system());
        assert_eq!(window.update(ThemeChoice::Auto), Some(None));
        assert_eq!(window.update(ThemeChoice::Auto), None);
        assert_eq!(window.update(ThemeChoice::Dark), Some(Some(Theme::Dark)));
        assert!(!window.follows_system());
        assert_eq!(window.update(ThemeChoice::Dark), None);
        assert_eq!(window.update(ThemeChoice::Light), Some(Some(Theme::Light)));
        assert_eq!(window.update(ThemeChoice::Auto), Some(None));
        assert!(window.follows_system());
    }

    // spec: engine/faces-themes#R45
    #[test]
    fn the_system_appearance_reaches_the_editor_while_auto() {
        let mut editor = petra::Editor::new();
        let mut window = WindowAppearance::default();
        window.update(editor.theme_choice());
        if window.follows_system() {
            editor.set_system_appearance(appearance_of(Theme::Dark));
        }
        assert_eq!(editor.appearance(), Appearance::Dark);
        // Chosen light, the window is light whatever the system says.
        editor.set_theme_choice(ThemeChoice::Light);
        assert_eq!(
            window.update(editor.theme_choice()),
            Some(Some(Theme::Light))
        );
        assert!(!window.follows_system());
        assert_eq!(editor.appearance(), Appearance::Light);
    }
}
