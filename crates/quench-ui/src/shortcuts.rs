//! The single source of truth for Quench's rebindable shortcuts.
//!
//! Every bindable command lives in [`SHORTCUTS`] with a stable command id, a default
//! keystroke, the key-context it applies to and a human-readable label. `app.rs` builds the
//! GPUI keymap from this table, the Settings → Shortcuts tab edits it, and the F1 cheat sheet
//! reads the *effective* keystroke of each entry, so a user override is reflected everywhere
//! without touching the table itself.
//!
//! User overrides are persisted as `AppSettings::keybindings` (command id → keystroke).

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::{Action, Keystroke};

use crate::TextKey;

/// The key-context a binding is gated on, if any.
///
/// Stored as the *source text* GPUI parses rather than a built predicate, so the table stays a
/// plain `const` and `app.rs` owns the `KeyBindingContextPredicate::parse` step.
pub type ShortcutContext = Option<&'static str>;

/// Groups shown in the F1 cheat sheet and in Settings → Shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutGroup {
    /// Commands that act on the running turn.
    Agent,
    /// Commands that move around the app shell.
    Navigation,
    /// Commands that change the current desktop window.
    Window,
}

impl ShortcutGroup {
    /// The localized heading of the group.
    pub fn label_key(self) -> TextKey {
        match self {
            Self::Agent => TextKey::ShortcutsGroupSession,
            Self::Navigation => TextKey::ShortcutsGroupNavigation,
            Self::Window => TextKey::ShortcutsGroupComposer,
        }
    }
}

/// Every group, in display order.
pub const SHORTCUT_GROUPS: [ShortcutGroup; 3] = [
    ShortcutGroup::Navigation,
    ShortcutGroup::Agent,
    ShortcutGroup::Window,
];

/// One rebindable command.
#[derive(Clone, Copy, Debug)]
pub struct Shortcut {
    /// Stable command id; also the key used in `AppSettings::keybindings`.
    pub id: &'static str,
    /// The keystroke bound when the user has not overridden it.
    pub default_keystroke: &'static str,
    /// Localized label of the command.
    pub label_key: TextKey,
    /// Group the command belongs to.
    pub group: ShortcutGroup,
    /// Key-context the binding is gated on (`None` = global).
    pub context: ShortcutContext,
}

/// Every rebindable command.
///
/// The order is the display order inside a group.
pub const SHORTCUTS: [Shortcut; 9] = [
    Shortcut {
        id: "cancel_turn",
        default_keystroke: "escape",
        label_key: TextKey::ShortcutStop,
        group: ShortcutGroup::Agent,
        context: None,
    },
    Shortcut {
        id: "toggle_search",
        default_keystroke: "ctrl-k",
        label_key: TextKey::ShortcutSearch,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "new_chat",
        default_keystroke: "ctrl-n",
        label_key: TextKey::ShortcutNewChat,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "toggle_sidebar",
        default_keystroke: "ctrl-b",
        label_key: TextKey::ShortcutSidebar,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "toggle_drawer",
        default_keystroke: "ctrl-j",
        label_key: TextKey::ShortcutToggleDrawer,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "toggle_settings",
        default_keystroke: "ctrl-,",
        label_key: TextKey::ShortcutSettings,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "toggle_shortcuts",
        default_keystroke: "f1",
        label_key: TextKey::ShortcutShowShortcuts,
        group: ShortcutGroup::Navigation,
        context: None,
    },
    Shortcut {
        id: "attach_image",
        default_keystroke: "ctrl-shift-a",
        label_key: TextKey::ShortcutAttachImage,
        group: ShortcutGroup::Agent,
        context: Some(COMPOSER_CONTEXT),
    },
    Shortcut {
        id: "toggle_fullscreen",
        default_keystroke: if cfg!(target_os = "macos") {
            "ctrl-cmd-f"
        } else {
            "f11"
        },
        label_key: TextKey::ShortcutFullscreen,
        group: ShortcutGroup::Window,
        context: None,
    },
];

/// Key-context the composer's own bindings are scoped to.
pub const COMPOSER_CONTEXT: &str = "QuenchComposer";

/// The shortcuts that belong to `group`, in display order.
pub fn shortcuts_in(group: ShortcutGroup) -> impl Iterator<Item = &'static Shortcut> {
    SHORTCUTS
        .iter()
        .filter(move |shortcut| shortcut.group == group)
}

/// Looks a command up by its stable id.
pub fn shortcut_by_id(id: &str) -> Option<&'static Shortcut> {
    SHORTCUTS.iter().find(|shortcut| shortcut.id == id)
}

/// The keystroke in effect for `shortcut`, honouring a validated user override.
pub fn effective_keystroke(shortcut: &Shortcut, overrides: &BTreeMap<String, String>) -> String {
    overrides
        .get(shortcut.id)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(normalize_keystroke)
        .unwrap_or_else(|| shortcut.default_keystroke.to_string())
}

/// Escape remains an emergency stop even when an additional Stop binding is set.
pub const EMERGENCY_STOP_ID: &str = "cancel_turn";

/// Returns no binding when the user explicitly unbound a non-emergency command.
pub fn configured_keystroke(
    shortcut: &Shortcut,
    overrides: &BTreeMap<String, String>,
    unbound: &BTreeSet<String>,
) -> Option<String> {
    if shortcut.id != EMERGENCY_STOP_ID && unbound.contains(shortcut.id) {
        return None;
    }
    Some(effective_keystroke(shortcut, overrides))
}

/// A rejected rebind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutError {
    /// The pressed key is not usable as a shortcut (a lone modifier, a dead key, …).
    InvalidKey,
    /// An application or platform editing chord must remain available.
    Reserved,
    /// Another command already owns the combination.
    Conflict {
        /// The command that already owns it.
        id: &'static str,
    },
}

#[cfg(test)]
/// Decides whether `overrides` can be extended with `id → keystroke`.
///
/// Returns the normalized keystroke on success so the caller stores exactly what the keymap
/// will parse. An empty value clears the override (restores the default).
pub fn validate_binding(
    id: &str,
    keystroke: &str,
    overrides: &BTreeMap<String, String>,
) -> Result<Option<String>, ShortcutError> {
    validate_binding_with_unbound(id, keystroke, overrides, &BTreeSet::new())
}

pub fn validate_binding_with_unbound(
    id: &str,
    keystroke: &str,
    overrides: &BTreeMap<String, String>,
    unbound: &BTreeSet<String>,
) -> Result<Option<String>, ShortcutError> {
    let normalized = normalize_keystroke(keystroke);
    if normalized.is_empty() {
        return Ok(None);
    }
    if is_reserved(&normalized, id) {
        return Err(ShortcutError::Reserved);
    }
    if !is_bindable(&normalized)
        || (!normalized.contains('-')
            && normalized != "escape"
            && !normalized
                .strip_prefix('f')
                .and_then(|n| n.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n)))
    {
        return Err(ShortcutError::InvalidKey);
    }
    for other in SHORTCUTS.iter().filter(|other| other.id != id) {
        if configured_keystroke(other, overrides, unbound)
            .is_some_and(|existing| keystrokes_collide(&existing, &normalized))
            && contexts_overlap(other, id)
        {
            return Err(ShortcutError::Conflict { id: other.id });
        }
    }
    Ok(Some(normalized))
}

fn is_reserved(binding: &str, id: &str) -> bool {
    if matches!(binding, "escape" | "esc") {
        return id != EMERGENCY_STOP_ID;
    }
    let (primary, key) = if cfg!(target_os = "macos") {
        // Normalization puts the platform modifier last.
        let Some(index) = binding.rfind("cmd-") else {
            return false;
        };
        let mut key = binding[..index].to_owned();
        key.push_str(&binding[index + 4..]);
        (true, key)
    } else {
        (
            binding.starts_with("ctrl-"),
            binding.strip_prefix("ctrl-").unwrap_or(binding).to_owned(),
        )
    };
    primary
        && (matches!(
            key.as_str(),
            "a" | "c" | "v" | "x" | "z" | "shift-z" | "r" | "enter" | "return"
        ) || (cfg!(target_os = "macos") && matches!(key.as_str(), "q" | "h" | "w")))
}

/// Two commands only collide when their key-contexts can be active at the same time.
///
/// A context-free binding fires everywhere, so it always overlaps. Two scoped
/// bindings (`QuenchComposer` and friends) overlap only when they name the same
/// context. Treating a global/composer pair as a conflict is deliberate: while
/// the composer holds focus both bindings are live, so letting the recorder
/// silently shadow one of them would make a shortcut unreachable with no warning.
fn contexts_overlap(a: &Shortcut, id: &str) -> bool {
    match shortcut_by_id(id) {
        Some(b) => a.context == b.context || a.context.is_none() || b.context.is_none(),
        None => true,
    }
}

/// Lower-cases and orders the modifiers so `Ctrl+Shift+A` and `shift-ctrl-a` compare equal.
pub fn normalize_keystroke(keystroke: &str) -> String {
    let mut parts = keystroke
        .split(['-', '+'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "control" => "ctrl".to_string(),
            "esc" => "escape".to_string(),
            part => part.to_string(),
        })
        .collect::<Vec<_>>();
    let (modifiers, keys): (Vec<String>, Vec<String>) = parts
        .drain(..)
        .partition(|part| matches!(part.as_str(), "ctrl" | "control" | "alt" | "shift" | "cmd"));
    let mut ordered = Vec::with_capacity(4);
    for modifier in ["ctrl", "alt", "shift", "cmd"] {
        if modifiers.iter().any(|held| held == modifier) {
            ordered.push(modifier.to_string());
        }
    }
    ordered.extend(keys);
    ordered.join("-")
}

/// True when `keystroke` names a real key rather than a bare modifier.
fn is_bindable(keystroke: &str) -> bool {
    !keystroke
        .split('-')
        .next_back()
        .is_some_and(|key| matches!(key, "ctrl" | "control" | "alt" | "shift" | "cmd" | ""))
}

fn keystrokes_collide(a: &str, b: &str) -> bool {
    normalize_keystroke(a) == normalize_keystroke(b)
}

/// Turns a captured keystroke into the `ctrl-alt-shift-key` form the keymap parses.
///
/// Returns `None` for presses that cannot be a shortcut (a lone modifier, an empty key).
pub fn keystroke_to_binding(keystroke: &Keystroke) -> Option<String> {
    let key = keystroke.key.trim();
    if key.is_empty() || matches!(key, "control" | "alt" | "shift" | "platform" | "function") {
        return None;
    }
    let mut parts = Vec::with_capacity(4);
    if keystroke.modifiers.control {
        parts.push("ctrl".to_string());
    }
    if keystroke.modifiers.alt {
        parts.push("alt".to_string());
    }
    if keystroke.modifiers.shift {
        parts.push("shift".to_string());
    }
    if keystroke.modifiers.platform {
        parts.push("cmd".to_string());
    }
    parts.push(key.to_ascii_lowercase());
    Some(parts.join("-"))
}

/// Renders a keystroke the way a keyboard label reads (`Ctrl+Shift+A`, `F1`, `Esc`).
pub fn pretty_keystroke(keystroke: &str) -> String {
    keystroke
        .split(['-', '+'])
        .filter(|part| !part.is_empty())
        .map(pretty_key)
        .collect::<Vec<_>>()
        .join("+")
}

fn pretty_key(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "alt" | "option" => "Alt".to_string(),
        "shift" => "Shift".to_string(),
        "cmd" | "super" => "Cmd".to_string(),
        "escape" | "esc" => "Esc".to_string(),
        "return" | "enter" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" => "Del".to_string(),
        "up" => "↑".to_string(),
        "down" => "↓".to_string(),
        "left" => "←".to_string(),
        "right" => "→".to_string(),
        "pageup" => "PgUp".to_string(),
        "pagedown" => "PgDn".to_string(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

/// The per-command action a shortcut dispatches.
///
/// Kept here so the table stays the only place that knows which GPUI action belongs to which
/// command id; `app.rs` and the settings recorder both go through [`shortcut_action`].
pub fn shortcut_action(id: &str) -> Option<Box<dyn Action>> {
    use crate::app::ShortcutCommand;
    ShortcutCommand::action_for(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_overrides() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn every_shortcut_has_a_unique_command_id() {
        let mut seen = std::collections::BTreeSet::new();
        for shortcut in SHORTCUTS.iter() {
            assert!(
                seen.insert(shortcut.id),
                "duplicate command id {}",
                shortcut.id
            );
        }
    }

    #[test]
    fn every_shortcut_is_routed_to_an_action() {
        for shortcut in SHORTCUTS.iter() {
            // A command with no action would be a dead row in Settings and in the cheat sheet.
            let action = crate::app::ShortcutCommand::action_for(shortcut.id);
            assert!(action.is_some(), "{} has no action", shortcut.id);
        }
    }

    #[test]
    fn default_keystrokes_are_unique_and_bindable() {
        let mut seen = BTreeMap::new();
        for shortcut in SHORTCUTS.iter() {
            let normalized = normalize_keystroke(shortcut.default_keystroke);
            assert!(
                is_bindable(&normalized),
                "{} has an unusable default",
                shortcut.id
            );
            if let Some(other) = seen.insert(normalized.clone(), shortcut.id) {
                assert!(
                    shortcut.context.is_some() || shortcut_by_id(other).unwrap().context.is_some(),
                    "{other} and {} share {normalized} without distinct contexts",
                    shortcut.id
                );
            }
        }
    }

    #[test]
    fn every_group_holds_at_least_one_shortcut() {
        for group in SHORTCUT_GROUPS {
            assert!(shortcuts_in(group).next().is_some(), "{group:?} is empty");
        }
    }

    #[test]
    fn an_override_wins_over_the_default() {
        let mut overrides = no_overrides();
        overrides.insert("toggle_search".to_string(), "ctrl-shift-f".to_string());
        let shortcut = shortcut_by_id("toggle_search").unwrap();
        assert_eq!(effective_keystroke(shortcut, &overrides), "ctrl-shift-f");
    }

    #[test]
    fn an_empty_override_falls_back_to_the_default() {
        let mut overrides = no_overrides();
        overrides.insert("toggle_search".to_string(), "   ".to_string());
        let shortcut = shortcut_by_id("toggle_search").unwrap();
        assert_eq!(
            effective_keystroke(shortcut, &overrides),
            shortcut.default_keystroke
        );
    }

    #[test]
    fn a_lone_modifier_is_rejected() {
        assert_eq!(
            validate_binding("toggle_search", "ctrl", &no_overrides()),
            Err(ShortcutError::InvalidKey)
        );
        assert_eq!(
            validate_binding("toggle_search", "", &no_overrides()),
            Ok(None),
            "an empty keystroke clears the override"
        );
    }

    #[test]
    fn a_combination_owned_by_another_command_conflicts() {
        assert_eq!(
            validate_binding("toggle_search", "ctrl-n", &no_overrides()),
            Err(ShortcutError::Conflict { id: "new_chat" })
        );
        // A global command and a composer-scoped one would both fire inside the composer, so
        // that is a conflict too — the recorder must not silently shadow the scoped binding.
        assert_eq!(
            validate_binding("toggle_search", "ctrl-shift-a", &no_overrides()),
            Err(ShortcutError::Conflict { id: "attach_image" })
        );
    }

    #[test]
    fn a_earlier_override_is_taken_into_account() {
        let mut overrides = no_overrides();
        overrides.insert("new_chat".to_string(), "ctrl-shift-n".to_string());
        // The default of `new_chat` is free again…
        assert_eq!(
            validate_binding("toggle_search", "ctrl-n", &overrides),
            Ok(Some("ctrl-n".to_string()))
        );
        // …and the new one is now taken.
        assert_eq!(
            validate_binding("toggle_search", "ctrl-shift-n", &overrides),
            Err(ShortcutError::Conflict { id: "new_chat" })
        );
    }

    #[test]
    fn keystrokes_are_normalized_before_comparison() {
        assert_eq!(normalize_keystroke("Shift+Ctrl+K"), "ctrl-shift-k");
        assert_eq!(normalize_keystroke("ctrl-k"), "ctrl-k");
        assert_eq!(
            normalize_keystroke("Ctrl-Alt-Sequence"),
            "ctrl-alt-sequence"
        );
    }

    #[test]
    fn unbound_is_not_a_default_and_releases_its_chord() {
        let mut overrides = no_overrides();
        overrides.insert("new_chat".into(), "ctrl-shift-n".into());
        let unbound = BTreeSet::from(["new_chat".into(), EMERGENCY_STOP_ID.into()]);
        let new_chat = shortcut_by_id("new_chat").unwrap();
        assert_eq!(configured_keystroke(new_chat, &overrides, &unbound), None);
        assert_eq!(
            configured_keystroke(new_chat, &overrides, &BTreeSet::new()).as_deref(),
            Some("ctrl-shift-n")
        );
        assert_eq!(
            validate_binding_with_unbound("toggle_search", "ctrl-shift-n", &overrides, &unbound),
            Ok(Some("ctrl-shift-n".to_string()))
        );
        assert_eq!(
            configured_keystroke(
                shortcut_by_id(EMERGENCY_STOP_ID).unwrap(),
                &overrides,
                &unbound
            )
            .as_deref(),
            Some("escape")
        );
    }

    #[test]
    fn reserved_editing_and_emergency_chords_are_not_assignable() {
        let primary = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        for key in ["c", "v", "z", "shift-z", "enter"] {
            assert_eq!(
                validate_binding("new_chat", &format!("{primary}-{key}"), &no_overrides()),
                Err(ShortcutError::Reserved)
            );
        }
        assert_eq!(
            validate_binding("new_chat", "esc", &no_overrides()),
            Err(ShortcutError::Reserved)
        );
        assert_eq!(
            validate_binding("new_chat", "m", &no_overrides()),
            Err(ShortcutError::InvalidKey)
        );
        assert_eq!(
            validate_binding(EMERGENCY_STOP_ID, "escape", &no_overrides()),
            Ok(Some("escape".into()))
        );
    }

    #[test]
    fn pretty_keystroke_reads_like_a_keyboard_label() {
        assert_eq!(pretty_keystroke("ctrl-shift-a"), "Ctrl+Shift+A");
        assert_eq!(pretty_keystroke("f1"), "F1");
        assert_eq!(pretty_keystroke("escape"), "Esc");
        assert_eq!(pretty_keystroke("ctrl-,"), "Ctrl+,");
        assert_eq!(pretty_keystroke("alt-down"), "Alt+↓");
    }
}
