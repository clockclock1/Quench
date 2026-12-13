//! Every global keyboard shortcut, in one table.
//!
//! `app.rs` installs the live `KeyBinding`s and this module describes them for the
//! `F1` cheat sheet. [`SHORTCUTS`] is the only source the cheat sheet reads from,
//! and `every_shortcut_is_bound_by_app` compares the table against `app.rs` itself,
//! so a keystroke can never drift between what ships and what the sheet promises.

use crate::i18n::TextKey;

/// Cheat-sheet section a shortcut belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutGroup {
    /// Conversations and the running turn.
    Session,
    /// Panels, search and settings.
    Navigation,
    /// The message composer.
    Composer,
}

impl ShortcutGroup {
    /// Localized section header.
    pub const fn label_key(self) -> TextKey {
        match self {
            Self::Session => TextKey::ShortcutsGroupSession,
            Self::Navigation => TextKey::ShortcutsGroupNavigation,
            Self::Composer => TextKey::ShortcutsGroupComposer,
        }
    }
}

/// One global shortcut the workbench installs.
#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    /// GPUI keystroke syntax, exactly as passed to `KeyBinding::new`.
    pub keystroke: &'static str,
    /// Localized one-line description.
    pub label_key: TextKey,
    /// Section the cheat sheet files it under.
    pub group: ShortcutGroup,
}

/// Every global shortcut, in cheat-sheet order.
pub const SHORTCUTS: &[Shortcut] = &[
    Shortcut {
        keystroke: "escape",
        label_key: TextKey::ShortcutStop,
        group: ShortcutGroup::Session,
    },
    Shortcut {
        keystroke: "ctrl-n",
        label_key: TextKey::ShortcutNewChat,
        group: ShortcutGroup::Session,
    },
    Shortcut {
        keystroke: "ctrl-k",
        label_key: TextKey::ShortcutSearch,
        group: ShortcutGroup::Navigation,
    },
    Shortcut {
        keystroke: "ctrl-b",
        label_key: TextKey::ShortcutSidebar,
        group: ShortcutGroup::Navigation,
    },
    Shortcut {
        keystroke: "ctrl-,",
        label_key: TextKey::ShortcutSettings,
        group: ShortcutGroup::Navigation,
    },
    Shortcut {
        keystroke: "f1",
        label_key: TextKey::ShortcutShowShortcuts,
        group: ShortcutGroup::Navigation,
    },
    Shortcut {
        keystroke: "ctrl-shift-a",
        label_key: TextKey::ShortcutAttachImage,
        group: ShortcutGroup::Composer,
    },
    Shortcut {
        keystroke: "ctrl-v",
        label_key: TextKey::ShortcutPasteImage,
        group: ShortcutGroup::Composer,
    },
];

/// Cheat-sheet sections in display order.
pub const SHORTCUT_GROUPS: [ShortcutGroup; 3] = [
    ShortcutGroup::Session,
    ShortcutGroup::Navigation,
    ShortcutGroup::Composer,
];

/// The shortcuts of one section, in [`SHORTCUTS`] order.
pub fn shortcuts_in(group: ShortcutGroup) -> Vec<&'static Shortcut> {
    SHORTCUTS.iter().filter(|s| s.group == group).collect()
}

/// Renders a GPUI keystroke the way a keyboard label reads it.
///
/// `ctrl-shift-a` becomes `Ctrl+Shift+A`, `escape` becomes `Esc`, and a bare
/// punctuation key (`ctrl-,`) keeps its punctuation, and `f1` reads as `F1`.
pub fn pretty_keystroke(keystroke: &str) -> String {
    keystroke
        .split('-')
        .map(|part| match part {
            "ctrl" | "control" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" | "opt" | "option" => "Alt".to_string(),
            "cmd" | "super" | "win" => "Cmd".to_string(),
            "escape" => "Esc".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "backspace" => "Backspace".to_string(),
            "delete" => "Del".to_string(),
            "pageup" => "PgUp".to_string(),
            "pagedown" => "PgDn".to_string(),
            "up" => "Up".to_string(),
            "down" => "Down".to_string(),
            "left" => "Left".to_string(),
            "right" => "Right".to_string(),
            f_key
                if matches!(
                    f_key,
                    "f1" | "f2"
                        | "f3"
                        | "f4"
                        | "f5"
                        | "f6"
                        | "f7"
                        | "f8"
                        | "f9"
                        | "f10"
                        | "f11"
                        | "f12"
                ) =>
            {
                f_key.to_ascii_uppercase()
            }
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(only), None) => only.to_uppercase().to_string(),
                    _ => other.to_string(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::{SHORTCUT_GROUPS, SHORTCUTS, pretty_keystroke, shortcuts_in};
    use crate::i18n::{ALL_LOCALES, t};

    /// The live binding list. Read as text so the table cannot drift from it.
    const APP_SOURCE: &str = include_str!("app.rs");

    #[test]
    fn every_shortcut_is_bound_by_app() {
        for shortcut in SHORTCUTS {
            let needle = format!("KeyBinding::new(\"{}\"", shortcut.keystroke);
            assert!(
                APP_SOURCE.contains(&needle),
                "cheat sheet documents `{}` but app.rs never binds it",
                shortcut.keystroke
            );
        }
    }

    #[test]
    fn every_bound_shortcut_is_documented() {
        // The reverse direction: a binding the sheet does not list is invisible.
        let bound = APP_SOURCE.matches("KeyBinding::new(").count();
        assert_eq!(
            bound,
            SHORTCUTS.len(),
            "app.rs binds {bound} shortcuts but the cheat sheet lists {}",
            SHORTCUTS.len()
        );
    }

    #[test]
    fn keystrokes_are_unique() {
        let mut keys: Vec<&str> = SHORTCUTS.iter().map(|s| s.keystroke).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(before, keys.len(), "two shortcuts claim the same keystroke");
    }

    #[test]
    fn every_group_holds_at_least_one_shortcut() {
        for group in SHORTCUT_GROUPS {
            assert!(
                !shortcuts_in(group).is_empty(),
                "{group:?} would render an empty section"
            );
        }
        let total: usize = SHORTCUT_GROUPS
            .iter()
            .map(|group| shortcuts_in(*group).len())
            .sum();
        assert_eq!(total, SHORTCUTS.len(), "a shortcut belongs to no section");
    }

    #[test]
    fn every_shortcut_has_a_localized_label() {
        for locale in ALL_LOCALES {
            for group in SHORTCUT_GROUPS {
                assert!(!t(locale, group.label_key()).trim().is_empty());
            }
            for shortcut in SHORTCUTS {
                assert!(
                    !t(locale, shortcut.label_key).trim().is_empty(),
                    "{:?} has no {} label",
                    shortcut.keystroke,
                    locale.code()
                );
            }
        }
    }

    #[test]
    fn pretty_keystroke_reads_like_a_keyboard_label() {
        assert_eq!(pretty_keystroke("ctrl-shift-a"), "Ctrl+Shift+A");
        assert_eq!(pretty_keystroke("escape"), "Esc");
        assert_eq!(pretty_keystroke("ctrl-,"), "Ctrl+,");
        assert_eq!(pretty_keystroke("f1"), "F1");
        assert_eq!(pretty_keystroke("ctrl-pageup"), "Ctrl+PgUp");
    }
}
