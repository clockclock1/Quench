//! Shared pure-Rust desktop-control backend contract and privacy/safety helpers.
//!
//! Portions of the control-class, password-field, and background-input safety rules
//! are adapted from `walidboulanouar/freefall` (`clients/windows/src/background.rs`
//! and `clients/windows/src/winlist.rs`), MIT License:
//! Copyright (c) Walid Boulanouar and Freefall contributors.
//!
//! Hard invariant enforced by **every** backend implementation (`Freefall` and `Cua`):
//! operations are strictly bound to an explicit validated target window (`hwnd`,
//! `pid`, `start_time`). Neither backend may move the physical mouse cursor, steal
//! foreground focus, activate a window, call `SendInput`, or fall back to global
//! desktop input.

use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};

use crate::error::ToolError;

/// Win32 `ES_PASSWORD` edit-control style bit.
pub const ES_PASSWORD: u32 = 0x0020;

/// Built-in pure-Rust desktop automation backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ComputerBackendKind {
    /// Ported Freefall native Rust background driver (default).
    #[default]
    Freefall,
    /// Built-in pure-Rust refactoring of `cua-driver` (background-only).
    Cua,
}

impl ComputerBackendKind {
    /// Canonical lowercase name used in tool output, settings, and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Freefall => "freefall",
            Self::Cua => "cua",
        }
    }

    /// Parses a backend selector string (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "freefall" => Some(Self::Freefall),
            "cua" | "cua-driver" => Some(Self::Cua),
            _ => None,
        }
    }

    /// Human-readable short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Freefall => "Freefall",
            Self::Cua => "Cua",
        }
    }
}

/// One top-level window discovered by a built-in backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeWindowInfo {
    /// Platform window handle (`HWND` on Windows).
    pub id: u64,
    /// Owning process id.
    pub pid: u32,
    /// Owning process creation timestamp (100ns FILETIME ticks on Windows) to guard
    /// against PID reuse across operations.
    pub start_time: u64,
    /// Executable/application name (e.g. `notepad.exe`).
    pub app_name: String,
    /// Window title.
    pub title: String,
    /// Virtual-screen left edge in pixels.
    pub x: i32,
    /// Virtual-screen top edge in pixels.
    pub y: i32,
    /// Window width in pixels.
    pub width: i32,
    /// Window height in pixels.
    pub height: i32,
    /// Whether the window is currently minimized.
    pub minimized: bool,
    /// Whether this window is currently the OS foreground window (informational only).
    pub foreground: bool,
}

/// Fail-closed target instance binding `(hwnd, pid, start_time)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeTargetBinding {
    /// Validated window handle.
    pub hwnd: u64,
    /// Owning process id at bind time.
    pub pid: u32,
    /// Owning process creation timestamp at bind time.
    pub start_time: u64,
}

/// Encoded PNG capture of a single bound window.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeCaptureResult {
    /// Raw PNG bytes.
    pub png_bytes: Vec<u8>,
    /// Capture width in pixels.
    pub width: u32,
    /// Capture height in pixels.
    pub height: u32,
    /// DPI scale factor reported for the window (`1.0` = 96 DPI).
    pub scale_factor: f64,
}

/// One control node inside a bound window's accessibility/window hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeUiNode {
    /// 1-based element index inside the snapshot.
    pub id: u32,
    /// Normalized role/class name.
    pub role: String,
    /// Visible label (redacted when `is_password` is true).
    pub label: String,
    /// Window-local left edge in pixels.
    pub x: i32,
    /// Window-local top edge in pixels.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Depth inside the tree.
    pub depth: u32,
    /// Whether the control is enabled.
    pub enabled: bool,
    /// Whether the control is a password/secure input field.
    pub is_password: bool,
}

/// Accessibility / control snapshot for a single bound window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeUiTreeResult {
    /// Flat ordered node list.
    pub nodes: Vec<NativeUiNode>,
    /// Compact Markdown tree returned to the model.
    pub markdown: String,
    /// Bounding window width in pixels.
    pub width: i32,
    /// Bounding window height in pixels.
    pub height: i32,
}

/// Mouse button for background window-message clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMouseButton {
    /// Left / primary mouse button.
    Left,
    /// Right / secondary mouse button.
    Right,
    /// Middle / wheel mouse button.
    Middle,
}

/// Unified trait implemented by both built-in pure-Rust backends (`Freefall` and `Cua`).
pub trait DesktopBackend: Send + Sync {
    /// Backend identifier.
    fn kind(&self) -> ComputerBackendKind;

    /// Lists eligible visible top-level windows without activating any window.
    fn list_windows(&self) -> Result<Vec<NativeWindowInfo>, ToolError>;

    /// Resolves and locks a target window to its `(hwnd, pid, start_time)` tuple.
    fn bind_window(&self, window_id: u64) -> Result<NativeTargetBinding, ToolError>;

    /// Captures only the bound window off-screen (never falls back to full desktop).
    fn capture_window(
        &self,
        binding: &NativeTargetBinding,
    ) -> Result<NativeCaptureResult, ToolError>;

    /// Walks the bound window's descendant controls with password redaction.
    fn ui_tree(
        &self,
        binding: &NativeTargetBinding,
        max_nodes: u32,
        max_depth: u32,
    ) -> Result<NativeUiTreeResult, ToolError>;

    /// Sends background click messages to the child window at window-local `(x, y)`.
    fn click(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<(), ToolError>;

    /// Types UTF-8 text into the bound window's target control via background messages.
    /// Refuses password fields and aborts promptly when `cancel` becomes `true`.
    fn type_text(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<usize, ToolError>;

    /// Posts a non-modifier key press directly to the bound window's target control.
    /// Refuses modifier chords (`ctrl`, `alt`, `shift`, `win`) in background mode.
    fn press_key(
        &self,
        binding: &NativeTargetBinding,
        key: &str,
        modifiers: &[String],
    ) -> Result<(), ToolError>;

    /// Posts vertical/horizontal wheel messages to the child window at window-local `(x, y)`.
    fn scroll(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<(), ToolError>;

    /// Like [`Self::click`], returning structured UIA semantic outcome metadata when handled
    /// directly via Windows UI Automation.
    fn click_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        self.click(binding, x, y, button, clicks).map(|()| None)
    }

    /// Like [`Self::type_text`], returning structured UIA semantic outcome metadata when
    /// text was written directly via `ValuePattern::SetValue`.
    fn type_text_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<(usize, Option<crate::computer_uia::UiaActionOutcome>), ToolError> {
        self.type_text(binding, text, cancel)
            .map(|count| (count, None))
    }

    /// Like [`Self::scroll`], returning structured UIA semantic outcome metadata when handled
    /// directly via `ScrollPattern::Scroll`.
    fn scroll_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        self.scroll(binding, x, y, dx_ticks, dy_ticks)
            .map(|()| None)
    }
}

/// Returns `true` when `class_name` identifies a Win32/WinForms/VCL/RichEdit text control
/// whose `ES_PASSWORD` style bit must be respected (adapted from Freefall `winlist.rs`).
pub fn is_text_control_class(class_name: &str) -> bool {
    let lower = class_name.to_ascii_lowercase();
    lower == "edit"
        || lower == "document"
        || lower == "combobox"
        || lower == "tedit"
        || lower == "trichedit"
        || lower.starts_with("richedit")
        || lower.contains(".edit.")
        || lower.starts_with("windowsforms10.edit")
        || lower.contains("passwordbox")
}

/// Returns `true` when `name` is a modifier key that cannot safely be synthesized via
/// background `PostMessageW` without altering global keyboard state.
pub fn is_modifier_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "cmd"
            | "win"
            | "rightcmd"
            | "rightwin"
            | "shift"
            | "rightshift"
            | "control"
            | "ctrl"
            | "rightcontrol"
            | "rightctrl"
            | "option"
            | "alt"
            | "rightoption"
            | "rightalt"
            | "fn"
    )
}

/// Maps a canonical Quench key name (`enter`, `tab`, `f5`, `a`, `7`, ...) to its Win32
/// virtual-key code (`VK_*`).
pub fn virtual_key_for_name(name: &str) -> Option<u16> {
    let lower = name.trim().to_ascii_lowercase();
    let vk = match lower.as_str() {
        "backspace" | "bs" => 0x08,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "escape" | "esc" => 0x1B,
        "space" => 0x20,
        "pageup" | "pgup" | "page_up" => 0x21,
        "pagedown" | "pgdn" | "page_down" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "delete" | "del" => 0x2E,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        other if other.len() == 1 => {
            let b = other.as_bytes()[0];
            if b.is_ascii_lowercase() {
                u16::from(b.to_ascii_uppercase())
            } else if b.is_ascii_digit() {
                u16::from(b)
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(vk)
}

/// Formats `nodes` into compact, bounded Markdown while redacting password control text.
pub fn format_ui_tree_markdown(nodes: &[NativeUiNode], max_bytes: usize) -> String {
    let mut out = String::new();
    for node in nodes {
        let indent = "  ".repeat((node.depth as usize).min(12));
        let label = if node.is_password {
            "[password redacted]".to_owned()
        } else {
            let clean = node.label.replace(['\r', '\n'], " ");
            let trimmed = clean.trim();
            if trimmed.len() > 80 {
                let mut end = 80;
                while !trimmed.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}...", &trimmed[..end])
            } else {
                trimmed.to_owned()
            }
        };
        let state = if node.enabled { "" } else { " [disabled]" };
        let line = if label.is_empty() {
            format!(
                "{indent}- [#{}] {} ({}, {}, {}x{}){state}\n",
                node.id, node.role, node.x, node.y, node.width, node.height
            )
        } else {
            format!(
                "{indent}- [#{}] {} {:?} ({}, {}, {}x{}){state}\n",
                node.id, node.role, label, node.x, node.y, node.width, node.height
            )
        };
        if out.len() + line.len() > max_bytes {
            out.push_str("... [truncated]\n");
            break;
        }
        out.push_str(&line);
    }
    if out.is_empty() {
        "(no visible child controls)\n".to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_backend_is_freefall_and_round_trips_serde() {
        assert_eq!(
            ComputerBackendKind::default(),
            ComputerBackendKind::Freefall
        );
        assert_eq!(
            serde_json::to_string(&ComputerBackendKind::Freefall).unwrap(),
            "\"freefall\""
        );
        assert_eq!(
            serde_json::to_string(&ComputerBackendKind::Cua).unwrap(),
            "\"cua\""
        );
        assert_eq!(
            ComputerBackendKind::parse("cua-driver"),
            Some(ComputerBackendKind::Cua)
        );
        assert_eq!(
            ComputerBackendKind::parse("FREEFALL"),
            Some(ComputerBackendKind::Freefall)
        );
        assert_eq!(ComputerBackendKind::parse("unknown"), None);
    }

    #[test]
    fn detects_text_controls_and_modifiers() {
        assert!(is_text_control_class("Edit"));
        assert!(is_text_control_class("Document"));
        assert!(is_text_control_class("ComboBox"));
        assert!(is_text_control_class("RichEdit50W"));
        assert!(is_text_control_class("WindowsForms10.EDIT.app.0.141b42a"));
        assert!(is_text_control_class("TEdit"));
        assert!(!is_text_control_class("Button"));
        assert!(is_modifier_name("ctrl"));
        assert!(is_modifier_name("Alt"));
        assert!(is_modifier_name("win"));
        assert!(!is_modifier_name("enter"));
    }

    #[test]
    fn maps_virtual_keys_and_redacts_password_nodes() {
        assert_eq!(virtual_key_for_name("enter"), Some(0x0D));
        assert_eq!(virtual_key_for_name("f5"), Some(0x74));
        assert_eq!(virtual_key_for_name("a"), Some(0x41));
        assert_eq!(virtual_key_for_name("7"), Some(0x37));
        assert_eq!(virtual_key_for_name("ctrl"), None);

        let md = format_ui_tree_markdown(
            &[NativeUiNode {
                id: 1,
                role: "Edit".into(),
                label: "super-secret-password".into(),
                x: 10,
                y: 20,
                width: 100,
                height: 24,
                depth: 0,
                enabled: true,
                is_password: true,
            }],
            4096,
        );
        assert!(md.contains("[password redacted]"));
        assert!(!md.contains("super-secret-password"));
    }
}
