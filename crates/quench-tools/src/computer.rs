//! Desktop control tools: `screenshot`, `click`, `type_text`, `press_key`, `scroll`, `ui_tree`.
//!
//! These tools observe the real desktop. Input is limited to an explicit, validated
//! background window; it cannot move the desktop pointer, activate a window, or fall
//! back to the foreground. Use a window screenshot for window-local input coordinates.
//!
//! Every capture and every input event is delegated to the [`cua-driver`] desktop driver
//! (<https://github.com/trycua/cua>), invoked as a short-lived `cua-driver call <tool>`
//! subprocess with its JSON arguments on stdin. The driver owns the platform-specific
//! work - screen capture, pointer synthesis, keyboard synthesis and the accessibility
//! walk - so this crate stays free of image and platform crates and the tools keep working
//! on Windows, macOS and Linux instead of being Windows-only.
//!
//! The executable is `cua-driver` on `PATH`, or whatever `QUENCH_CUA_DRIVER` names. When
//! it cannot be started the tool fails with an actionable [`ToolError::Execution`] that
//! points at the install instructions; it never silently degrades to a stub.
//!
//! Screenshots land in `.quench/screenshots/<unix_ms>-<suffix>.png` and are resolved
//! through [`WorkspaceRoot::resolve_for_write`], so a capture can never be written outside
//! the sandbox. The PNG is never decoded here: the driver reports its own pixel size, and
//! the file itself is re-resolved through the sandbox afterwards.
//!
//! Subprocess discipline is copied from `builtin/run_command.rs`: `kill_on_drop(true)`, a
//! polled exit so a cancellation token stays responsive, whole-process-tree teardown on
//! cancel or timeout, and lossy UTF-8 decoding of output.
//!
//! [`cua-driver`]: https://github.com/trycua/cua

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::builtin::{optional_str, optional_u64, required_str};
use crate::computer_backend::{
    ComputerBackendKind, DesktopBackend, NativeMouseButton, NativeTargetBinding, NativeUiNode,
};
use crate::computer_cua::CuaRustBackend;
use crate::computer_freefall::FreefallBackend;
use crate::error::ToolError;

static ACTIVE_BACKEND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Returns the active built-in pure-Rust desktop-control backend (`Freefall` by default).
pub fn active_computer_backend() -> ComputerBackendKind {
    match ACTIVE_BACKEND.load(std::sync::atomic::Ordering::Relaxed) {
        1 => ComputerBackendKind::Cua,
        _ => ComputerBackendKind::Freefall,
    }
}

/// Switches the active built-in pure-Rust desktop-control backend.
///
/// Both backends operate strictly in background mode and never move the foreground mouse
/// cursor or steal window focus.
pub fn set_computer_backend(kind: ComputerBackendKind) {
    let raw = match kind {
        ComputerBackendKind::Freefall => 0,
        ComputerBackendKind::Cua => 1,
    };
    ACTIVE_BACKEND.store(raw, std::sync::atomic::Ordering::Relaxed);
}

fn builtin_backend(kind: ComputerBackendKind) -> Arc<dyn DesktopBackend> {
    static FREEFALL: std::sync::OnceLock<Arc<FreefallBackend>> = std::sync::OnceLock::new();
    static CUA: std::sync::OnceLock<Arc<CuaRustBackend>> = std::sync::OnceLock::new();
    match kind {
        ComputerBackendKind::Freefall => FREEFALL
            .get_or_init(|| Arc::new(FreefallBackend::new()))
            .clone(),
        ComputerBackendKind::Cua => CUA.get_or_init(|| Arc::new(CuaRustBackend::new())).clone(),
    }
}
use crate::sandbox::WorkspaceRoot;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Name of the `screenshot` tool.
pub const SCREENSHOT_TOOL_NAME: &str = "screenshot";

/// Name of the `click` tool.
pub const CLICK_TOOL_NAME: &str = "click";

/// Name of the `type_text` tool.
pub const TYPE_TEXT_TOOL_NAME: &str = "type_text";

/// Name of the `press_key` tool.
pub const PRESS_KEY_TOOL_NAME: &str = "press_key";

/// Name of the `scroll` tool.
pub const SCROLL_TOOL_NAME: &str = "scroll";

/// Name of the `ui_tree` tool.
pub const UI_TREE_TOOL_NAME: &str = "ui_tree";

/// Name of the `list_windows` tool.
pub const LIST_WINDOWS_TOOL_NAME: &str = "list_windows";

/// Name of the `focus_window` tool.
pub const FOCUS_WINDOW_TOOL_NAME: &str = "focus_window";

/// Safety policy guarding which desktop applications computer-use tools may target,
/// plus DPI calibration helpers for high-DPI displays.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputerUsePolicy {
    /// If non-empty, only windows whose app name or title contains one of these entries
    /// (case-insensitive) may be focused or clicked.
    pub allowed_apps: Vec<String>,
    /// Windows whose app name or title contains any blocked entry are always refused
    /// (for example password managers or banking apps).
    pub blocked_apps: Vec<String>,
    /// Display DPI scale factor (`1.0` = 100%, `1.25` = 125%, `2.0` = 200%).
    pub dpi_scale: f64,
}

impl Default for ComputerUsePolicy {
    fn default() -> Self {
        Self {
            allowed_apps: Vec::new(),
            blocked_apps: vec![
                "1password".to_string(),
                "bitwarden".to_string(),
                "keepass".to_string(),
                "keychain".to_string(),
            ],
            dpi_scale: 1.0,
        }
    }
}

impl ComputerUsePolicy {
    /// Checks whether targeting a window with `(app_name, title)` is permitted.
    pub fn check_target(&self, app_name: &str, title: &str) -> Result<(), ToolError> {
        let hay = format!("{} {}", app_name, title).to_ascii_lowercase();
        for denied in &self.blocked_apps {
            let needle = denied.trim().to_ascii_lowercase();
            if !needle.is_empty() && hay.contains(&needle) {
                return Err(ToolError::InvalidInput(format!(
                    "computer-use policy blocks targeting `{app_name}` (`{title}`)"
                )));
            }
        }
        if !self.allowed_apps.is_empty() {
            let ok = self.allowed_apps.iter().any(|allowed| {
                let needle = allowed.trim().to_ascii_lowercase();
                !needle.is_empty() && hay.contains(&needle)
            });
            if !ok {
                return Err(ToolError::InvalidInput(format!(
                    "computer-use policy only allows {:?}; `{app_name}` is not permitted",
                    self.allowed_apps
                )));
            }
        }
        Ok(())
    }

    /// Converts logical CSS/UI coordinates `(x, y)` to physical screen pixels using `dpi_scale`.
    pub fn logical_to_physical(&self, x: f64, y: f64) -> (i64, i64) {
        let scale = if self.dpi_scale.is_finite() && self.dpi_scale > 0.0 {
            self.dpi_scale
        } else {
            1.0
        };
        ((x * scale).round() as i64, (y * scale).round() as i64)
    }

    /// Converts physical screen pixels `(x, y)` back to logical UI coordinates.
    pub fn physical_to_logical(&self, x: f64, y: f64) -> (f64, f64) {
        let scale = if self.dpi_scale.is_finite() && self.dpi_scale > 0.0 {
            self.dpi_scale
        } else {
            1.0
        };
        (x / scale, y / scale)
    }
}

/// Environment variable that overrides the `cua-driver` executable.
pub const CUA_DRIVER_ENV: &str = "QUENCH_CUA_DRIVER";

/// Maximum number of characters one `type_text` call may synthesise.
pub const MAX_TYPE_TEXT_CHARS: usize = 4000;

/// Workspace-relative directory (forward slashes) that screenshots are saved in.
pub const SCREENSHOT_SUBDIR: &str = ".quench/screenshots";

/// Wall clock allowed for one screen capture, including PNG encoding.
pub const SCREENSHOT_TOOL_TIMEOUT: Duration = Duration::from_secs(20);

/// Maximum number of clicks a single `click` call may synthesise.
pub const MAX_CLICKS: u8 = 3;

/// Maximum wheel ticks one `scroll` call may synthesise.
pub const MAX_SCROLL_TICKS: u8 = 15;

/// Wall clock allowed for one accessibility-tree capture.
const UI_TREE_TIMEOUT: Duration = Duration::from_secs(20);

/// Wall clock allowed for one window enumeration.
const LIST_WINDOWS_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum nodes one `ui_tree` call reports.
pub const MAX_UI_TREE_NODES: u32 = 400;

/// Maximum depth one `ui_tree` call descends to.
pub const MAX_UI_TREE_DEPTH: u32 = 12;

/// Maximum bytes of accessibility-tree text returned to the model.
const MAX_UI_TREE_BYTES: usize = 8 * 1024;

/// Wall clock allowed for one input-synthesis call, including typing a full `type_text`
/// payload one character at a time.
const INPUT_TOOL_TIMEOUT: Duration = Duration::from_secs(30);

/// Poll interval while waiting for a child process (keeps cancellation responsive).
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Maximum bytes of driver output kept per stream.
///
/// Generous on purpose: a `get_window_state` reply embeds the whole markdown tree, so a
/// small cap would truncate the JSON mid-object and turn a good answer into a parse error.
const MAX_DRIVER_OUTPUT_BYTES: usize = 1024 * 1024;

/// Accepted modifier names, in the canonical order used for driver calls and labels.
const MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "win"];

/// Named (non-modifier) keys accepted by [`parse_key_chord`].
const NAMED_KEYS: [&str; 14] = [
    "enter",
    "tab",
    "escape",
    "space",
    "backspace",
    "delete",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];

/// Which part of the desktop one capture covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotRegion {
    /// The whole primary display.
    Full,
    /// A single window, identified by its driver window id (`HWND` on Windows).
    Window(u64),
}

/// The mouse button a [`ClickTool`] call presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickButton {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Wheel button.
    Middle,
}

impl ClickButton {
    /// Parses the model-facing button name.
    fn parse(raw: &str) -> Result<Self, ToolError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "middle" => Ok(Self::Middle),
            other => Err(ToolError::InvalidInput(format!(
                "`button` must be one of left, right, middle, got `{other}`"
            ))),
        }
    }

    /// Canonical lowercase name, used in messages, metadata and driver arguments.
    const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// One validated key chord, for example `ctrl+shift+t`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    /// Modifier names in canonical order: `ctrl`, `shift`, `alt`, `win`.
    pub modifiers: Vec<String>,
    /// The single non-modifier key, lowercase (`t`, `enter`, `f5`, `7`).
    pub key: String,
}

impl KeyChord {
    /// Renders the chord as `ctrl+shift+t`.
    pub fn label(&self) -> String {
        let mut parts = self.modifiers.clone();
        parts.push(self.key.clone());
        parts.join("+")
    }

    /// The single key, renamed to the spelling `cua-driver` accepts.
    pub fn driver_key(&self) -> &str {
        driver_key_name(&self.key)
    }
}

/// Parses a chord such as `["ctrl", "shift", "t"]`.
///
/// Exactly one non-modifier key is required, so `["ctrl"]` alone is rejected: a chord that
/// only holds modifiers would leave a real modifier stuck down on the user's desktop.
pub fn parse_key_chord(keys: &[String]) -> Result<KeyChord, ToolError> {
    if keys.is_empty() {
        return Err(ToolError::InvalidInput(
            "`keys` must not be empty".to_string(),
        ));
    }
    let mut modifiers: Vec<String> = Vec::new();
    let mut key = None;
    for raw in keys {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            return Err(ToolError::InvalidInput(
                "`keys` must not contain an empty entry".to_string(),
            ));
        }
        if MODIFIERS.contains(&token.as_str()) {
            if !modifiers.iter().any(|known| known == &token) {
                modifiers.push(token);
            }
            continue;
        }
        if !is_known_key(&token) {
            return Err(ToolError::InvalidInput(format!(
                "unknown key `{token}`; accepted: {}",
                accepted_keys_message()
            )));
        }
        if key.is_some() {
            return Err(ToolError::InvalidInput(format!(
                "`keys` must name exactly one key plus optional modifiers, got `{}`",
                keys.join("+")
            )));
        }
        key = Some(token);
    }
    let Some(key) = key else {
        return Err(ToolError::InvalidInput(format!(
            "`keys` needs one non-modifier key, e.g. [\"ctrl\", \"t\"]; accepted: {}",
            accepted_keys_message()
        )));
    };
    let ordered = MODIFIERS
        .iter()
        .filter(|modifier| modifiers.iter().any(|known| known == *modifier))
        .map(|modifier| (*modifier).to_string())
        .collect();
    Ok(KeyChord {
        modifiers: ordered,
        key,
    })
}

/// Whether `name` is a key this tool accepts.
fn is_known_key(name: &str) -> bool {
    if NAMED_KEYS.contains(&name) {
        return true;
    }
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(index) = rest.parse::<u8>() {
            return (1..=24).contains(&index);
        }
    }
    let mut chars = name.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if ch.is_ascii_alphanumeric())
}

/// Every accepted key and modifier, rendered for a [`ToolError::InvalidInput`] message.
fn accepted_keys_message() -> String {
    format!(
        "modifiers {}; keys {}; f1-f24; single letters a-z and digits 0-9",
        MODIFIERS.join(", "),
        NAMED_KEYS.join(", ")
    )
}

/// Maps one of our key names onto the vocabulary `cua-driver` uses.
///
/// The driver calls the Enter key `return`; everything else in [`NAMED_KEYS`] plus letters,
/// digits and function keys is already spelled the same way on both sides.
fn driver_key_name(key: &str) -> &str {
    match key {
        "enter" => "return",
        other => other,
    }
}

/// Resolves the PNG path for one capture and makes sure its directory exists.
///
/// The directory and the file are both validated by [`WorkspaceRoot`]: the directory is
/// resolved for write, created, then re-resolved before the file name is appended, so the
/// returned path is always the canonical path the sandbox allowed.
pub fn screenshot_path(
    workspace: &WorkspaceRoot,
    now_ms: u128,
    suffix: &str,
) -> Result<PathBuf, ToolError> {
    let directory = workspace.resolve_for_write(SCREENSHOT_SUBDIR)?;
    std::fs::create_dir_all(&directory).map_err(|error| ToolError::io(&directory, error))?;
    let directory = workspace.resolve_existing(SCREENSHOT_SUBDIR)?;
    let name = format!("{now_ms}-{}.png", sanitize_suffix(suffix));
    workspace.resolve_for_write(directory.join(name))
}

/// Keeps a file-name suffix boring: ASCII alphanumerics, `-` and `_` survive.
fn sanitize_suffix(suffix: &str) -> String {
    let cleaned: String = suffix
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "shot".to_string()
    } else {
        cleaned
    }
}

/// Milliseconds since the Unix epoch, or `0` when the clock predates it.
fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|delta| delta.as_millis())
        .unwrap_or_default()
}

/// The `cua-driver` executable this build talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CuaDriverSource {
    Bundled,
    Configured,
    Path,
    Missing,
}

fn discover_driver(
    exe: Option<&std::path::Path>,
    configured: Option<&std::ffi::OsStr>,
    paths: Option<&std::ffi::OsStr>,
) -> Option<(CuaDriverSource, std::path::PathBuf)> {
    use std::path::Path;
    fn file(path: &Path) -> bool {
        if !path.is_absolute() {
            return false;
        }
        let Ok(m) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if m.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        m.is_file()
    }
    let name = if cfg!(windows) {
        "cua-driver.exe"
    } else {
        "cua-driver"
    };
    // An explicitly configured but missing/relative driver fails closed; don't silently run an alternative.
    if let Some(value) = configured.filter(|v| !v.is_empty()) {
        let path = Path::new(value);
        return file(path).then(|| (CuaDriverSource::Configured, path.to_owned()));
    }
    if let Some(parent) = exe.and_then(Path::parent) {
        let candidate = parent.join(name);
        if file(&candidate)
            && std::fs::symlink_metadata(&candidate).is_ok_and(|m| !m.is_symlink())
            && candidate
                .canonicalize()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                == parent.canonicalize().ok()
        {
            return Some((CuaDriverSource::Bundled, candidate));
        }
    }
    std::env::split_paths(paths?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| file(p))
        .map(|p| (CuaDriverSource::Path, p))
}
fn installed_driver() -> Option<(CuaDriverSource, std::path::PathBuf)> {
    if !cfg!(any(windows, target_os = "macos", target_os = "linux")) {
        return None;
    }
    discover_driver(
        std::env::current_exe().ok().as_deref(),
        std::env::var_os(CUA_DRIVER_ENV).as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}
/// Passive availability for Settings. Does not launch a subprocess, capture input, or grant access.
///
/// On Windows, both pure-Rust built-in backends (`Freefall` default and `Cua`) are compiled in
/// directly, so desktop control is always `Bundled`.
pub fn cua_driver_source() -> CuaDriverSource {
    if cfg!(windows) {
        return CuaDriverSource::Bundled;
    }
    static SOURCE: std::sync::OnceLock<CuaDriverSource> = std::sync::OnceLock::new();
    *SOURCE
        .get_or_init(|| installed_driver().map_or(CuaDriverSource::Missing, |(source, _)| source))
}
/// Read-only capability discovery. Does not enumerate desktop windows or start the driver.
/// Real screen/input tools remain subject to the separate user opt-in.
pub struct ComputerDriverStatus {
    pub controls_enabled: bool,
}
#[async_trait]
impl Tool for ComputerDriverStatus {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "computer_driver_status".into(),
            description: "Check which built-in background-only desktop-control backend is active (Freefall by default, or Cua) and whether it is enabled before trying desktop automation. Neither backend moves the foreground mouse or steals focus.".into(),
            parameters_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        }
    }
    async fn prepare(&self, _: &Value, _: &ToolContext) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }
    async fn execute(
        &self,
        _: Value,
        _: ToolPreparation,
        _: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let backend = active_computer_backend();
        let source = cua_driver_source();
        let driver = if cfg!(windows) {
            match backend {
                ComputerBackendKind::Freefall => "builtin-freefall",
                ComputerBackendKind::Cua => "builtin-cua",
            }
        } else {
            match source {
                CuaDriverSource::Bundled => "bundled",
                CuaDriverSource::Configured => "configured",
                CuaDriverSource::Path => "installed_on_path",
                CuaDriverSource::Missing => "not_installed",
            }
        };
        let usable = self.controls_enabled && source != CuaDriverSource::Missing;
        let data = json!({
            "driver": driver,
            "backend": backend.as_str(),
            "background_only": true,
            "affects_foreground_mouse": false,
            "controls_enabled": self.controls_enabled,
            "usable": usable,
        });
        Ok(ToolOutput {
            content: data.to_string(),
            is_error: false,
            metadata: Some(data),
        })
    }
}

fn driver_program() -> Result<std::path::PathBuf, ToolError> {
    installed_driver().map(|(_,path)|path).ok_or_else(|| ToolError::Execution(format!("cua-driver not found. Install the desktop driver or set {CUA_DRIVER_ENV} to its absolute executable path.")))
}

/// How a driver call ended, before the child is reaped.
enum DriverExit {
    /// The child exited with this status.
    Exited(std::process::ExitStatus),
    /// The turn was cancelled through [`ToolContext::cancel`].
    Cancelled,
    /// The wall clock ran out.
    TimedOut,
    /// The child could not be polled.
    Failed(String),
}

/// One top-level window as reported by `cua-driver list_windows`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopWindow {
    /// Native window handle (HWND on Windows), the id every other tool expects.
    window_id: u64,
    /// Owning process id.
    pid: u64,
    /// Window title.
    title: String,
    /// Owning application name.
    app_name: String,
    /// Stacking order; higher is closer to the front.
    z_index: Option<i64>,
    /// Window width in screen pixels, as reported by `bounds`.
    width: i64,
    /// Window height in screen pixels, as reported by `bounds`.
    height: i64,
    /// Whether the window is on screen right now.
    is_on_screen: bool,
    /// Whether the window is minimised.
    minimized: bool,
}

/// Parses a `list_windows` reply into the windows this module cares about.
///
/// Newer driver builds answer with `windows` (which carries `app_name` and `z_index`);
/// older ones only have `_legacy_windows`. Both are accepted so a driver upgrade never
/// breaks the tools.
fn parse_windows(value: &Value) -> Vec<DesktopWindow> {
    let entries = value
        .get("windows")
        .and_then(Value::as_array)
        .or_else(|| value.get("_legacy_windows").and_then(Value::as_array));
    let Some(entries) = entries else {
        return Vec::new();
    };
    entries.iter().filter_map(parse_window).collect()
}

/// Parses one entry of a `list_windows` reply, rejecting anything without an id or pid.
fn parse_window(entry: &Value) -> Option<DesktopWindow> {
    Some(DesktopWindow {
        window_id: entry.get("window_id").and_then(Value::as_u64)?,
        pid: entry.get("pid").and_then(Value::as_u64)?,
        title: entry
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        app_name: entry
            .get("app_name")
            .or_else(|| entry.get("app"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        z_index: entry.get("z_index").and_then(Value::as_i64),
        width: entry
            .pointer("/bounds/width")
            .and_then(Value::as_i64)
            .or_else(|| entry.get("width").and_then(Value::as_i64))
            .unwrap_or_default(),
        height: entry
            .pointer("/bounds/height")
            .and_then(Value::as_i64)
            .or_else(|| entry.get("height").and_then(Value::as_i64))
            .unwrap_or_default(),
        is_on_screen: entry
            .get("is_on_screen")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        minimized: entry
            .get("minimized")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Smallest window edge, in pixels, that still counts as a real, clickable window.
///
/// Some applications keep one-pixel helper windows alive with a high stacking order: the test
/// machine reports a `1x1` window above every real one, so picking the topmost entry by
/// `z_index` alone lands on a window with no content at all.
const MIN_TARGET_WINDOW_EDGE: i64 = 16;

/// Whether `window` is big enough to hold anything a tool could act on.
fn is_usable_window(window: &DesktopWindow) -> bool {
    window.width >= MIN_TARGET_WINDOW_EDGE && window.height >= MIN_TARGET_WINDOW_EDGE
}

/// The default read-only tree target: frontmost, on screen,
/// large enough to hold content, and not the driver's own overlay.
fn target_window(windows: &[DesktopWindow]) -> Option<&DesktopWindow> {
    windows
        .iter()
        .filter(|window| window.is_on_screen && !window.minimized)
        .filter(|window| is_usable_window(window))
        .filter(|window| !is_driver_overlay(window))
        .max_by_key(|window| window.z_index)
}

/// Whether `window` belongs to the driver itself rather than to the user's desktop.
///
/// The driver draws its own agent-cursor overlay on top of everything, and that overlay
/// would otherwise win every "frontmost window" query.
fn is_driver_overlay(window: &DesktopWindow) -> bool {
    let app = window.app_name.to_ascii_lowercase();
    let title = window.title.to_ascii_lowercase();
    app.contains("agentcursoroverlay")
        || app.contains("cua-driver")
        || title.contains("quench.agentcursoroverlay")
        || title.contains("quench.agenthighlightoverlay")
}

/// Looks up one window by its native id.
fn find_window(windows: &[DesktopWindow], window_id: u64) -> Option<&DesktopWindow> {
    windows.iter().find(|window| window.window_id == window_id)
}

/// Guards against HWND reuse / PID change between `list_windows` and `bind_window`.
fn ensure_bound_pid(
    binding: &NativeTargetBinding,
    expected_pid: u64,
    window_id: u64,
) -> Result<(), ToolError> {
    if u64::from(binding.pid) != expected_pid {
        return Err(ToolError::Execution(format!(
            "window {window_id} changed owning PID (expected {expected_pid}, got {}); refresh list_windows",
            binding.pid
        )));
    }
    Ok(())
}

/// Keeps at most `limit` bytes of `text` without splitting a character.
fn truncate_bytes(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Runs one `cua-driver call <tool>` and returns its parsed JSON reply.
///
/// Arguments travel on stdin so no shell is involved and no quoting rule can mangle them.
async fn run_cua(
    tool: &str,
    args: &Value,
    ctx: &ToolContext,
    timeout: Duration,
) -> Result<Value, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }

    let executable = driver_program()?;
    let program = executable.display();
    let mut cmd = Command::new(&executable);
    cmd.arg("call")
        .arg(tool)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd.spawn().map_err(|error| {
        ToolError::Execution(format!(
            "cannot start `{program}` for `{tool}` ({error}); install the cua desktop driver \
             from https://github.com/trycua/cua, or point {CUA_DRIVER_ENV} at its executable"
        ))
    })?;
    let pid = child.id();
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ToolError::Execution("driver stdin pipe unavailable".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ToolError::Execution("driver stdout pipe unavailable".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ToolError::Execution("driver stderr pipe unavailable".to_string()))?;
    let payload = serde_json::to_vec(args).map_err(|error| {
        ToolError::Execution(format!("cannot encode `{tool}` arguments: {error}"))
    })?;

    let stdout = DriverPipe::start(stdout);
    let stderr = DriverPipe::start(stderr);

    // Feed the arguments and close stdin so the driver sees EOF, then wait for the exit.
    let outcome = tokio::select! {
        _ = ctx.cancel.cancelled() => DriverExit::Cancelled,
        outcome = async {
            let _ = stdin.write_all(&payload).await;
            let _ = stdin.write_all(b"\n").await;
            let _ = stdin.shutdown().await;
            drop(stdin);
            wait_for_exit(&mut child, timeout).await
        } => outcome,
    };

    match outcome {
        DriverExit::Exited(status) => {
            let (stdout_text, stderr_text) = tokio::join!(stdout.finish(), stderr.finish());
            if !status.success() {
                return Err(ToolError::Execution(format!(
                    "`{tool}` failed ({}): {}",
                    render_status(status.code()),
                    driver_error_message(&stdout_text, &stderr_text)
                )));
            }
            let trimmed = stdout_text.trim();
            if trimmed.is_empty() {
                return Err(ToolError::Execution(empty_driver_output(tool)));
            }
            let parsed: Value = serde_json::from_str(trimmed).map_err(|error| {
                ToolError::Execution(format!(
                    "`{tool}` returned malformed JSON ({error}): {}",
                    truncate_bytes(trimmed, 400)
                ))
            })?;
            if parsed.get("effect").and_then(Value::as_str) == Some("refused") {
                return Err(ToolError::Execution(format!(
                    "`{tool}` was refused: {}",
                    driver_error_message(trimmed, &stderr_text)
                )));
            }
            Ok(parsed)
        }
        DriverExit::TimedOut => {
            terminate(&mut child, pid).await;
            stdout.stop();
            stderr.stop();
            Err(ToolError::Execution(format!(
                "`{tool}` timed out after {}ms and was killed",
                timeout.as_millis()
            )))
        }
        DriverExit::Cancelled => {
            terminate(&mut child, pid).await;
            stdout.stop();
            stderr.stop();
            Err(ToolError::Cancelled)
        }
        DriverExit::Failed(reason) => {
            terminate(&mut child, pid).await;
            stdout.stop();
            stderr.stop();
            Err(ToolError::Execution(format!("`{tool}` failed: {reason}")))
        }
    }
}

fn empty_driver_output(tool: &str) -> String {
    format!("`{tool}` produced no output")
}

/// Turns a failed driver call into one actionable line.
///
/// A structured refusal arrives as JSON on stdout; an unknown tool name arrives as plain
/// text on stderr. Both are covered here.
fn driver_error_message(stdout: &str, stderr: &str) -> String {
    let trimmed = stdout.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        let code = value.get("code").and_then(Value::as_str).unwrap_or("error");
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            return format!("{code}: {message}");
        }
        if let Some(hint) = value.get("hint").and_then(Value::as_str) {
            return format!("{code}: {hint}");
        }
        if value.get("code").is_some() {
            return format!("{code}: {trimmed}");
        }
    }
    let stderr_trimmed = stderr.trim();
    if !stderr_trimmed.is_empty() {
        return stderr_trimmed.to_string();
    }
    if trimmed.is_empty() {
        "no output".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Polls `child` until it exits, the deadline passes, or polling fails.
async fn wait_for_exit(child: &mut Child, timeout: Duration) -> DriverExit {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return DriverExit::Exited(status),
            Ok(None) => {}
            Err(error) => return DriverExit::Failed(format!("cannot poll the child: {error}")),
        }
        if started.elapsed() >= timeout {
            return DriverExit::TimedOut;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Kills the whole process tree rooted at `pid` and reaps it.
async fn terminate(child: &mut Child, pid: Option<u32>) {
    #[cfg(windows)]
    {
        if let Some(pid) = pid {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }
    #[cfg(unix)]
    {
        if let Some(pid) = pid {
            // The child was spawned in its own process group, so a negative pid kills the tree.
            unsafe {
                libc::killpg(pid as i32, libc::SIGKILL);
            }
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Keep partial output independently from the pipe task. An exited driver may
/// already have returned complete JSON even when an inherited writer delays
/// EOF; timing out the task must not discard all buffered bytes.
struct DriverPipe {
    collected: Arc<std::sync::Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl DriverPipe {
    fn start(mut reader: impl AsyncReadExt + Unpin + Send + 'static) -> Self {
        let collected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let buffer = Arc::clone(&collected);
        let task = tokio::spawn(async move {
            let mut scratch = [0u8; 8192];
            while let Ok(count) = reader.read(&mut scratch).await {
                if count == 0 {
                    break;
                }
                let mut output = buffer.lock().unwrap_or_else(|error| error.into_inner());
                let remaining = MAX_DRIVER_OUTPUT_BYTES.saturating_sub(output.len());
                output.extend_from_slice(&scratch[..count.min(remaining)]);
            }
        });
        Self { collected, task }
    }

    async fn finish(self) -> String {
        self.finish_with_timeout(Duration::from_secs(2)).await
    }

    async fn finish_with_timeout(mut self, wait: Duration) -> String {
        if tokio::time::timeout(wait, &mut self.task).await.is_err() {
            self.task.abort();
        }
        let output = self
            .collected
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        String::from_utf8_lossy(&output).into_owned()
    }

    fn stop(self) {
        self.task.abort();
    }
}

/// Renders an exit status for a model-facing error message.
fn render_status(code: Option<i32>) -> String {
    code.map_or_else(
        || "terminated by signal".to_string(),
        |code| format!("exit code {code}"),
    )
}

/// Reads a required 32-bit signed integer argument (`x`, `y` screen pixels).
fn required_i32(input: &Value, key: &str) -> Result<i32, ToolError> {
    let value = input
        .get(key)
        .ok_or_else(|| ToolError::InvalidInput(format!("missing required `{key}`")))?;
    let number = value
        .as_i64()
        .ok_or_else(|| ToolError::InvalidInput(format!("`{key}` must be an integer")))?;
    i32::try_from(number).map_err(|_| {
        ToolError::InvalidInput(format!(
            "`{key}` must fit in a 32-bit signed integer, got {number}"
        ))
    })
}

/// Parses the optional `region`/`window_id` pair.
fn parse_region(input: &Value) -> Result<ScreenshotRegion, ToolError> {
    let raw = optional_str(input, "region")?.unwrap_or("full");
    let region = raw.trim().to_ascii_lowercase();
    let window_id = optional_u64(input, "window_id")?;
    match region.as_str() {
        "full" => {
            if window_id.is_some() {
                return Err(ToolError::InvalidInput(
                    "`window_id` only applies when `region` is \"window\"".to_string(),
                ));
            }
            Ok(ScreenshotRegion::Full)
        }
        "window" => {
            let id = window_id.ok_or_else(|| {
                ToolError::InvalidInput(
                    "`window_id` is required when `region` is \"window\"".to_string(),
                )
            })?;
            Ok(ScreenshotRegion::Window(id))
        }
        other => Err(ToolError::InvalidInput(format!(
            "`region` must be \"full\" or \"window\", got `{other}`"
        ))),
    }
}

/// Reads the optional `button` argument.
fn parse_click_button(input: &Value) -> Result<ClickButton, ToolError> {
    ClickButton::parse(optional_str(input, "button")?.unwrap_or("left"))
}

/// Reads the optional `clicks` argument, which must be 1..=[`MAX_CLICKS`].
fn parse_clicks(input: &Value) -> Result<u8, ToolError> {
    let clicks = optional_u64(input, "clicks")?.unwrap_or(1);
    if clicks == 0 || clicks > u64::from(MAX_CLICKS) {
        return Err(ToolError::InvalidInput(format!(
            "`clicks` must be between 1 and {MAX_CLICKS}, got {clicks}"
        )));
    }
    u8::try_from(clicks).map_err(|_| {
        ToolError::InvalidInput(format!(
            "`clicks` must be between 1 and {MAX_CLICKS}, got {clicks}"
        ))
    })
}

/// Reads the required `text` argument of `type_text`.
fn parse_type_text(input: &Value) -> Result<String, ToolError> {
    let text = required_str(input, "text")?;
    if text.trim().is_empty() {
        return Err(ToolError::InvalidInput(
            "`text` must contain at least one non-whitespace character".to_string(),
        ));
    }
    let length = text.chars().count();
    if length > MAX_TYPE_TEXT_CHARS {
        return Err(ToolError::InvalidInput(format!(
            "`text` is {length} characters; the limit is {MAX_TYPE_TEXT_CHARS}"
        )));
    }
    if text.chars().any(char::is_control) {
        return Err(ToolError::InvalidInput(
            "background text must be one printable line; use a separate scoped press_key for separators".into(),
        ));
    }
    Ok(text.to_string())
}

/// Which way one `scroll` call turns the wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollDirection {
    /// Away from the user.
    Up,
    /// Towards the user.
    Down,
    /// Towards the left.
    Left,
    /// Towards the right.
    Right,
}

impl ScrollDirection {
    /// Stable lowercase identifier used in output, metadata and driver arguments.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    /// Parses a model-supplied direction, rejecting anything else.
    fn from_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }
}

/// Scroll direction, count, and granularity routed to an exact window.
fn parse_scroll(input: &Value) -> Result<(ScrollDirection, u8, &'static str), ToolError> {
    let raw_direction = required_str(input, "direction")?;
    let Some(direction) = ScrollDirection::from_id(raw_direction) else {
        return Err(ToolError::InvalidInput(format!(
            "direction must be one of up, down, left, right; got {raw_direction}"
        )));
    };
    let ticks = match optional_u64(input, "amount")? {
        None => 3,
        Some(value) if value > 0 && value <= u64::from(MAX_SCROLL_TICKS) => value as u8,
        _ => {
            return Err(ToolError::InvalidInput(format!(
                "amount must be between 1 and {MAX_SCROLL_TICKS}"
            )));
        }
    };
    if input.get("x").is_some() || input.get("y").is_some() {
        return Err(ToolError::InvalidInput(
            "background scroll does not support pointer coordinates".into(),
        ));
    }
    let by = match optional_str(input, "by")?.unwrap_or("line") {
        "line" => "line",
        "page" => "page",
        _ => {
            return Err(ToolError::InvalidInput(
                "scroll granularity must be line or page".into(),
            ));
        }
    };
    Ok((direction, ticks, by))
}

/// Parses `ui_tree` input into `(window id, node budget, depth budget)`.
fn parse_ui_tree(input: &Value) -> Result<(Option<u64>, u32, u32), ToolError> {
    let window = optional_u64(input, "window")?;
    let nodes = match optional_u64(input, "max_nodes")? {
        None => MAX_UI_TREE_NODES,
        Some(0) => {
            return Err(ToolError::InvalidInput(
                "`max_nodes` must be at least 1".to_string(),
            ));
        }
        Some(raw) if raw > u64::from(MAX_UI_TREE_NODES) => {
            return Err(ToolError::InvalidInput(format!(
                "`max_nodes` must be at most {MAX_UI_TREE_NODES}, got {raw}"
            )));
        }
        Some(raw) => raw as u32,
    };
    let depth = match optional_u64(input, "max_depth")? {
        None => MAX_UI_TREE_DEPTH,
        Some(0) => {
            return Err(ToolError::InvalidInput(
                "`max_depth` must be at least 1".to_string(),
            ));
        }
        Some(raw) if raw > u64::from(MAX_UI_TREE_DEPTH) => {
            return Err(ToolError::InvalidInput(format!(
                "`max_depth` must be at most {MAX_UI_TREE_DEPTH}, got {raw}"
            )));
        }
        Some(raw) => raw as u32,
    };
    Ok((window, nodes, depth))
}

/// Enumerates the desktop's top-level windows using the active built-in pure-Rust backend.
async fn list_windows(ctx: &ToolContext) -> Result<Vec<DesktopWindow>, ToolError> {
    if cfg!(windows) {
        let backend = builtin_backend(active_computer_backend());
        let rows = tokio::task::spawn_blocking(move || backend.list_windows())
            .await
            .map_err(|e| ToolError::Execution(format!("list_windows task failed: {e}")))??;
        let len = rows.len() as i64;
        return Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, w)| DesktopWindow {
                window_id: w.id,
                pid: u64::from(w.pid),
                title: w.title,
                app_name: w.app_name,
                z_index: Some(len - i as i64),
                width: i64::from(w.width),
                height: i64::from(w.height),
                is_on_screen: !w.minimized && w.width > 0 && w.height > 0,
                minimized: w.minimized,
            })
            .collect());
    }
    let args = json!({});
    let first = run_cua("list_windows", &args, ctx, LIST_WINDOWS_TIMEOUT).await;
    let reply = if matches!(&first, Err(ToolError::Execution(message))
        if message == &empty_driver_output("list_windows"))
    {
        pause_for_driver_read_retry(ctx).await?;
        run_cua("list_windows", &args, ctx, LIST_WINDOWS_TIMEOUT).await?
    } else {
        first?
    };
    Ok(parse_windows(&reply))
}

/// Exact window address used for input. Both components must match current inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InputTarget {
    pid: u64,
    window_id: u64,
}

impl InputTarget {
    fn parse(input: &Value) -> Result<Self, ToolError> {
        for field in ["scope", "delivery_mode", "target", "element_token", "title"] {
            if input.get(field).is_some() {
                return Err(ToolError::InvalidInput(format!(
                    "{field} is not accepted; use the exact pid and window_id from list_windows. Desktop and foreground input are unavailable."
                )));
            }
        }
        fn positive(input: &Value, name: &str) -> Result<u64, ToolError> {
            optional_u64(input, name)?
                .filter(|value| *value > 0)
                .ok_or_else(|| ToolError::InvalidInput(format!(
                    "a positive integer {name} from list_windows is required for background window input"
                )))
        }
        Ok(Self {
            pid: positive(input, "pid")?,
            window_id: positive(input, "window_id")?,
        })
    }

    fn resolve(self, windows: &[DesktopWindow]) -> Result<&DesktopWindow, ToolError> {
        let window = find_window(windows, self.window_id)
            .filter(|window| window.pid == self.pid)
            .ok_or_else(|| ToolError::InvalidInput(format!(
                "window {} does not belong to PID {} or is no longer available; refresh list_windows",
                self.window_id, self.pid
            )))?;
        if !window.is_on_screen
            || window.minimized
            || !is_usable_window(window)
            || is_driver_overlay(window)
        {
            return Err(ToolError::InvalidInput(
                "the selected window is not an available background input target; no desktop fallback".into(),
            ));
        }
        if window.app_name.trim().is_empty() {
            return Err(ToolError::InvalidInput(
                "the driver could not verify the selected window's application; background input refused".into(),
            ));
        }
        ComputerUsePolicy::default().check_target(&window.app_name, &window.title)?;
        Ok(window)
    }

    fn driver_args(self, mut payload: Value) -> Value {
        // Action addressing modes are mutually exclusive on the driver:
        // only the modern exact target or a freshly minted exact element token.
        payload["target"] =
            json!({ "kind": "window", "pid": self.pid, "window_id": self.window_id });
        payload["delivery_mode"] = json!("background");
        payload
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ApprovedElement {
    fingerprint: Value,
    token: String,
    session: String,
    revision: Option<u64>,
}

fn element_index(input: &Value) -> Result<Option<u64>, ToolError> {
    let index = optional_u64(input, "element_index")?;
    if index.is_some_and(|value| value > u64::from(MAX_UI_TREE_NODES)) {
        return Err(ToolError::InvalidInput(
            "element_index is outside the bounded accessibility tree".into(),
        ));
    }
    Ok(index)
}

fn bound_element(
    snapshot: &Value,
    index: u64,
    action: &str,
    session: String,
) -> Result<ApprovedElement, ToolError> {
    let snapshot_id = snapshot
        .get("snapshot_id")
        .and_then(Value::as_str)
        .filter(|id| {
            id.len() == 9 && id.starts_with('s') && id[1..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .ok_or_else(|| {
            ToolError::Execution("the driver did not issue a scoped accessibility snapshot".into())
        })?;
    let token = format!("{snapshot_id}:{index}");
    let row = snapshot
        .get("elements")
        .and_then(Value::as_array)
        .and_then(|all| {
            all.iter().find(|row| {
                row.get("element_index").and_then(Value::as_u64) == Some(index)
                    && row.get("element_token").and_then(Value::as_str) == Some(token.as_str())
            })
        })
        .ok_or_else(|| {
            ToolError::InvalidInput(
                "element_index is not present in the exact window's fresh tree; run ui_tree again"
                    .into(),
            )
        })?;
    let password = row.get("is_password").and_then(Value::as_bool);
    let role = row.get("role").and_then(Value::as_str).unwrap_or("");
    if password == Some(true)
        || (action == "set_value"
            && (password != Some(false) || !crate::computer_backend::is_text_control_class(role)))
    {
        return Err(ToolError::InvalidInput(
            "background text entry requires a verified non-password Edit control".into(),
        ));
    }
    if !row
        .get("actions")
        .and_then(Value::as_array)
        .is_some_and(|actions| actions.iter().any(|item| item.as_str() == Some(action)))
    {
        return Err(ToolError::InvalidInput(format!(
            "the exact control does not support background {action}"
        )));
    }
    Ok(ApprovedElement {
        fingerprint: json!({"index":index, "role":role, "label":row["label"],
            "runtime_id":row["runtime_id"], "automation_id":row["automation_id"],
            "parent_index":row["parent_index"], "window_frame":row["screenshot_frame"]}),
        token,
        session,
        revision: snapshot.get("ui_tree_revision").and_then(Value::as_u64),
    })
}

async fn fresh_element(
    target: &DesktopWindow,
    index: u64,
    action: &str,
    ctx: &ToolContext,
) -> Result<ApprovedElement, ToolError> {
    static SESSION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // Both CLI calls talk to the same driver daemon. A fresh private session
    // prevents another observation replacing this token, and the token addresses
    // the very same process/window verified by this exact get_window_state.
    let session = format!(
        "quench-window-{}-{}-{}",
        std::process::id(),
        unix_millis(),
        SESSION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let args = json!({
        "pid":target.pid,"window_id":target.window_id,"session":session,
        "tree_format":"elements","max_elements":MAX_UI_TREE_NODES,"max_depth":MAX_UI_TREE_DEPTH,
        "include_screenshot":false,"timeout_ms":5000,
    });
    let state = read_exact_window_state(target, &args, ctx).await?;
    bound_element(&state, index, action, session)
}

fn element_action(tool: &str) -> Option<&'static str> {
    match tool {
        "click" => Some("invoke"),
        "type_text" => Some("set_value"),
        _ => None,
    }
}

fn scoped_input_schema(properties: Value, additional_required: &[&str]) -> Value {
    let mut properties = properties;
    properties["pid"] = json!({
        "type": "integer", "minimum": 1, "description": "Owning process id from list_windows"
    });
    properties["window_id"] = json!({
        "type": "integer", "minimum": 1, "description": "Exact native window id from list_windows"
    });
    let mut required = vec!["pid", "window_id"];
    required.extend_from_slice(additional_required);
    json!({
        "type": "object", "properties": properties, "required": required, "additionalProperties": false
    })
}

fn validate_point(window: &DesktopWindow, point: Option<(i32, i32)>) -> Result<(), ToolError> {
    if let Some((x, y)) = point {
        if x < 0 || y < 0 || i64::from(x) >= window.width || i64::from(y) >= window.height {
            return Err(ToolError::InvalidInput(format!(
                "window-relative coordinates ({x}, {y}) are outside the {}x{} selected window",
                window.width, window.height
            )));
        }
    }
    Ok(())
}

async fn prepare_background_input(
    input: &Value,
    ctx: &ToolContext,
    action: &str,
    point: Option<(i32, i32)>,
    tool: &str,
) -> Result<ToolPreparation, ToolError> {
    let target = InputTarget::parse(input)?;
    let windows = list_windows(ctx).await?;
    let window = target.resolve(&windows)?;
    validate_point(window, point)?;
    let element = match (element_index(input)?, element_action(tool)) {
        (None, _) => None,
        (Some(index), Some(action)) => {
            Some(fresh_element(window, index, action, ctx).await?.fingerprint)
        }
        (Some(_), None) => {
            return Err(ToolError::InvalidInput(
                "this tool does not support element_index".into(),
            ));
        }
    };
    let name = window.title.replace(['\r', '\n'], " ");
    let control = element
        .as_ref()
        .and_then(|e| e["label"].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            format!(
                " at control '{}'",
                truncate_bytes(&s.replace(['\r', '\n'], " "), 120)
            )
        })
        .unwrap_or_default();
    Ok(ToolPreparation::NeedsExecutionApproval {
        summary: format!(
            "{action}{control} in '{}' ({}, PID {}, window {}) without foreground access",
            truncate_bytes(&name, 180),
            truncate_bytes(&window.app_name, 120),
            target.pid,
            target.window_id
        ),
        detail: json!({
            "arguments": input,
            "verified_window": {"app":window.app_name,"title":window.title, "width":window.width, "height":window.height},
            "verified_element":element
        }),
    })
}

async fn dispatch_background_input(
    input: &Value,
    preparation: ToolPreparation,
    ctx: &ToolContext,
    tool: &str,
    args: Value,
    point: Option<(i32, i32)>,
) -> Result<Value, ToolError> {
    let target = InputTarget::parse(input)?;
    let ToolPreparation::NeedsExecutionApproval { detail, .. } = preparation else {
        return Err(ToolError::InvalidInput(
            "background input must be prepared for approval before execution".into(),
        ));
    };
    if detail.get("arguments") != Some(input) {
        return Err(ToolError::InvalidInput(
            "the input changed after approval".into(),
        ));
    }
    let windows = list_windows(ctx).await?;
    let window = target.resolve(&windows)?;
    if detail
        .pointer("/verified_window/app")
        .and_then(Value::as_str)
        != Some(window.app_name.as_str())
        || detail
            .pointer("/verified_window/title")
            .and_then(Value::as_str)
            != Some(window.title.as_str())
    {
        return Err(ToolError::InvalidInput(
            "the selected window changed after approval; refresh list_windows before retrying"
                .into(),
        ));
    }
    validate_point(window, point)?;
    if tool == "scroll" {
        // Use classic WM_VSCROLL/WM_HSCROLL when the target exposes a standard
        // scrollbar; otherwise post WM_MOUSEWHEEL/WM_MOUSEHWHEEL strictly to the
        // verified background child HWND via the built-in Rust backend (never
        // moving the foreground mouse cursor or stealing focus).
        #[cfg(windows)]
        {
            let (direction, ticks, by) = parse_scroll(input)?;
            if native_window_scroll::verify(target, direction).is_ok() {
                native_window_scroll::post(target, direction, ticks, by, ctx)?;
                return Ok(
                    json!({"effect":"unverifiable","route":"native_window_message","posted":ticks}),
                );
            }
            let backend_kind = active_computer_backend();
            let backend = builtin_backend(backend_kind);
            let binding = backend.bind_window(window.window_id)?;
            ensure_bound_pid(&binding, window.pid, window.window_id)?;
            let step = if by == "page" {
                i32::from(ticks).saturating_mul(3)
            } else {
                i32::from(ticks)
            };
            let (dx, dy) = match direction {
                ScrollDirection::Up => (0, step),
                ScrollDirection::Down => (0, -step),
                ScrollDirection::Left => (-step, 0),
                ScrollDirection::Right => (step, 0),
            };
            let cx = (window.width / 2).max(0) as i32;
            let cy = (window.height / 2).max(0) as i32;
            let uia_outcome = tokio::task::spawn_blocking(move || {
                backend.scroll_with_outcome(&binding, cx, cy, dx, dy)
            })
            .await
            .map_err(|e| ToolError::Execution(format!("background scroll task failed: {e}")))??;
            if let Some(out) = uia_outcome {
                return Ok(json!({
                    "effect": out.detail.unwrap_or_else(|| "scrolled".into()),
                    "route": out.route,
                    "backend": backend_kind.as_str(),
                    "element_role": out.role,
                    "element_label": out.label,
                    "posted": ticks,
                }));
            }
            return Ok(json!({
                "effect": "unverifiable",
                "route": format!("builtin_{}_wheel", backend_kind.as_str()),
                "backend": backend_kind.as_str(),
                "posted": ticks,
            }));
        }
        #[cfg(not(windows))]
        {
            return Err(ToolError::InvalidInput(
                "native background window scrolling is not available on this platform; no fallback"
                    .into(),
            ));
        }
    }
    if point.is_some()
        && (detail
            .pointer("/verified_window/width")
            .and_then(Value::as_i64)
            != Some(window.width)
            || detail
                .pointer("/verified_window/height")
                .and_then(Value::as_i64)
                != Some(window.height))
    {
        return Err(ToolError::InvalidInput(
            "window resized after approval; take a fresh window screenshot before retrying".into(),
        ));
    }
    if cfg!(windows) {
        let backend_kind = active_computer_backend();
        let backend = builtin_backend(backend_kind);
        let binding = backend.bind_window(window.window_id)?;
        ensure_bound_pid(&binding, window.pid, window.window_id)?;
        let elem_center = match (element_index(input)?, element_action(tool)) {
            (None, _) => None,
            (Some(index), Some(action)) => {
                let element = fresh_element(window, index, action, ctx).await?;
                if detail.get("verified_element") != Some(&element.fingerprint) {
                    return Err(ToolError::InvalidInput(
                        "the selected control changed after approval; refresh ui_tree before retrying"
                            .into(),
                    ));
                }
                let node_id = element
                    .token
                    .rsplit(':')
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| ToolError::Execution("invalid built-in element token".into()))?;
                let b_tree = backend.clone();
                let tree = tokio::task::spawn_blocking(move || {
                    b_tree.ui_tree(&binding, MAX_UI_TREE_NODES, MAX_UI_TREE_DEPTH)
                })
                .await
                .map_err(|e| ToolError::Execution(format!("ui_tree task failed: {e}")))??;
                let node = tree
                    .nodes
                    .into_iter()
                    .find(|n| n.id == node_id)
                    .ok_or_else(|| {
                        ToolError::Execution("selected control disappeared before execution".into())
                    })?;
                if node.is_password {
                    return Err(ToolError::InvalidInput(
                        "refusing to interact with a password field in background mode".into(),
                    ));
                }
                Some((node.x + node.width / 2, node.y + node.height / 2))
            }
            (Some(_), None) => {
                return Err(ToolError::InvalidInput(
                    "this tool does not support element_index".into(),
                ));
            }
        };
        let route = format!("builtin_{}_background", backend_kind.as_str());
        match tool {
            "click" => {
                let click = validate_click(input)?;
                let (cx, cy) = elem_center.or(click.point).ok_or_else(|| {
                    ToolError::InvalidInput("click requires x/y or element_index".into())
                })?;
                let button = match click.button {
                    ClickButton::Left => NativeMouseButton::Left,
                    ClickButton::Right => NativeMouseButton::Right,
                    ClickButton::Middle => NativeMouseButton::Middle,
                };
                let count = click.count;
                let b = backend.clone();
                let uia_outcome = tokio::task::spawn_blocking(move || {
                    b.click_with_outcome(&binding, cx, cy, button, count)
                })
                .await
                .map_err(|e| {
                    ToolError::Execution(format!("background click task failed: {e}"))
                })??;
                if let Some(out) = uia_outcome {
                    return Ok(json!({
                        "effect": out.detail.unwrap_or_else(|| "invoked".into()),
                        "route": out.route,
                        "backend": backend_kind.as_str(),
                        "element_role": out.role,
                        "element_label": out.label,
                        "posted": count,
                    }));
                }
                return Ok(json!({
                    "effect": "unverifiable",
                    "route": route,
                    "backend": backend_kind.as_str(),
                    "posted": count,
                }));
            }
            "type_text" => {
                let text = parse_type_text(input)?;
                let b = backend.clone();
                if let Some((cx, cy)) = elem_center {
                    let b_click = b.clone();
                    tokio::task::spawn_blocking(move || {
                        b_click.click_with_outcome(&binding, cx, cy, NativeMouseButton::Left, 1)
                    })
                    .await
                    .map_err(|e| {
                        ToolError::Execution(format!("background element select failed: {e}"))
                    })??;
                }
                let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag_worker = cancel_flag.clone();
                let token = ctx.cancel.clone();
                let watcher = tokio::spawn(async move {
                    token.cancelled().await;
                    flag_worker.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                let (typed, uia_outcome) = tokio::task::spawn_blocking(move || {
                    b.type_text_with_outcome(&binding, &text, &cancel_flag)
                })
                .await
                .map_err(|e| {
                    ToolError::Execution(format!("background type_text task failed: {e}"))
                })??;
                watcher.abort();
                if let Some(out) = uia_outcome {
                    return Ok(json!({
                        "effect": out.detail.unwrap_or_else(|| "set_value".into()),
                        "route": out.route,
                        "backend": backend_kind.as_str(),
                        "element_role": out.role,
                        "element_label": out.label,
                        "posted": typed,
                    }));
                }
                return Ok(json!({
                    "effect": "unverifiable",
                    "route": route,
                    "backend": backend_kind.as_str(),
                    "posted": typed,
                }));
            }
            "press_key" => {
                let chord = validate_background_key(input)?;
                let key = chord.driver_key().to_owned();
                let b = backend.clone();
                tokio::task::spawn_blocking(move || b.press_key(&binding, &key, &[]))
                    .await
                    .map_err(|e| {
                        ToolError::Execution(format!("background press_key task failed: {e}"))
                    })??;
                return Ok(json!({
                    "effect": "unverifiable",
                    "route": route,
                    "backend": backend_kind.as_str(),
                    "posted": 1,
                }));
            }
            other => {
                return Err(ToolError::InvalidInput(format!(
                    "unsupported built-in background action `{other}`"
                )));
            }
        }
    }
    let args = match (element_index(input)?, element_action(tool)) {
        (None, _) => target.driver_args(args),
        (Some(index), Some(action)) => {
            let element = fresh_element(window, index, action, ctx).await?;
            if detail.get("verified_element") != Some(&element.fingerprint) {
                return Err(ToolError::InvalidInput(
                    "the selected control changed after approval; refresh ui_tree before retrying"
                        .into(),
                ));
            }
            // A driver token minted from the exact PID/HWND above is itself the
            // address. Combining it with numeric addressing is ambiguous on the
            // driver and, intentionally, never retried with a weaker scope.
            let mut args = args;
            args["element_token"] = json!(element.token);
            args["delivery_mode"] = json!("background");
            args["session"] = json!(element.session);
            if let Some(revision) = element.revision {
                args["ui_tree_revision"] = json!(revision);
            }
            args
        }
        (Some(_), None) => {
            return Err(ToolError::InvalidInput(
                "this tool does not support element_index".into(),
            ));
        }
    };
    // Never retry input: an unclear result may still mean the action was delivered.
    let result = run_cua(tool, &args, ctx, INPUT_TOOL_TIMEOUT)
        .await
        .map_err(|error| match error {
            ToolError::Execution(message) => ToolError::Execution(format!(
                "background {tool} for window {} (PID {}) failed: {message}. No foreground or desktop fallback was attempted.",
                target.window_id, target.pid
            )),
            other => other,
        })?;
    if let Some(code) = result.get("code").and_then(Value::as_str) {
        return Err(ToolError::Execution(format!(
            "background {tool} refused for the exact window: {code}. No fallback was attempted."
        )));
    }
    if result.get("route").and_then(Value::as_str) == Some("global_input")
        || result.pointer("/delivery/mode").and_then(Value::as_str) == Some("foreground")
    {
        return Err(ToolError::Execution(
            "driver reported an unexpected input route; inspect the exact window and do not retry"
                .into(),
        ));
    }
    Ok(result)
}

struct ClickInput {
    point: Option<(i32, i32)>,
    button: ClickButton,
    count: u8,
}

fn validate_click(input: &Value) -> Result<ClickInput, ToolError> {
    let button = parse_click_button(input)?;
    let count = parse_clicks(input)?;
    let point = if element_index(input)?.is_some() {
        if input.get("x").is_some()
            || input.get("y").is_some()
            || button != ClickButton::Left
            || count != 1
        {
            return Err(ToolError::InvalidInput("an accessibility click is one left activation; omit x, y and non-default button/count".into()));
        }
        None
    } else {
        Some((required_i32(input, "x")?, required_i32(input, "y")?))
    };
    Ok(ClickInput {
        point,
        button,
        count,
    })
}

fn validate_background_key(input: &Value) -> Result<KeyChord, ToolError> {
    let rejected = || {
        ToolError::InvalidInput(format!(
            "background press_key requires exactly one unmodified key, e.g. [\"f8\"]; \
             modifier keys and shortcuts are not supported. Accepted keys: {}; \
             f1-f24; single letters a-z and digits 0-9",
            NAMED_KEYS.join(", ")
        ))
    };
    // Some driver versions synthesize modifier chords through the OS input queue
    // even when addressing a legacy window. Never invoke that route.
    let Some([entry]) = input
        .get("keys")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Err(rejected());
    };
    let Some(raw) = entry.as_str() else {
        return Err(rejected());
    };
    let key = raw.trim().to_ascii_lowercase();
    if !is_known_key(&key) {
        return Err(rejected());
    }
    Ok(KeyChord {
        modifiers: Vec::new(),
        key,
    })
}

/// One bounded retry for the driver's observed transient success-with-empty-output.
/// This read-only path never changes the resolved window on retry.
async fn read_window_tree(
    target: &DesktopWindow,
    nodes: u32,
    depth: u32,
    ctx: &ToolContext,
) -> Result<Value, ToolError> {
    let args = json!({
        "pid": target.pid, "window_id": target.window_id, "tree_format": "markdown",
        "max_elements": nodes, "max_depth": depth, "timeout_ms": 5000, "include_screenshot": false,
    });
    read_exact_window_state(target, &args, ctx).await
}

async fn pause_for_driver_read_retry(ctx: &ToolContext) -> Result<(), ToolError> {
    tokio::select! {
        _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
        _ = tokio::time::sleep(Duration::from_millis(120)) => Ok(()),
    }
}

fn native_tree_to_driver_json(
    target: &DesktopWindow,
    tree: crate::computer_backend::NativeUiTreeResult,
    session: Option<&str>,
) -> Value {
    let snapshot_id = format!("s{:08x}", target.window_id as u32);
    let elements: Vec<Value> = tree
        .nodes
        .iter()
        .map(|node: &NativeUiNode| {
            let mut actions = Vec::new();
            if node.enabled && !node.is_password {
                actions.push("invoke");
                if crate::computer_backend::is_text_control_class(&node.role) {
                    actions.push("set_value");
                }
            }
            let frame = json!({
                "x": node.x,
                "y": node.y,
                "width": node.width,
                "height": node.height,
            });
            json!({
                "element_index": node.id,
                "element_token": format!("{snapshot_id}:{}", node.id),
                "role": node.role,
                "label": if node.is_password { "[password redacted]" } else { node.label.as_str() },
                "enabled": node.enabled,
                "is_password": node.is_password,
                "actions": actions,
                "screenshot_frame": frame,
                "bounds": frame,
            })
        })
        .collect();
    json!({
        "snapshot_id": snapshot_id,
        "tree_markdown": tree.markdown,
        "elements": elements,
        "total_element_count": tree.nodes.len(),
        "elements_complete": true,
        "ui_tree_revision": 1,
        "session": session,
    })
}

async fn read_exact_window_state(
    target: &DesktopWindow,
    args: &Value,
    ctx: &ToolContext,
) -> Result<Value, ToolError> {
    ComputerUsePolicy::default().check_target(&target.app_name, &target.title)?;
    if cfg!(windows) {
        let backend = builtin_backend(active_computer_backend());
        let win_id = target.window_id;
        let expected_pid = target.pid;
        let max_nodes = args
            .get("max_elements")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(MAX_UI_TREE_NODES)) as u32;
        let max_depth = args
            .get("max_depth")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(MAX_UI_TREE_DEPTH)) as u32;
        let target_copy = target.clone();
        let session = args
            .get("session")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let tree = tokio::task::spawn_blocking(move || {
            let binding = backend.bind_window(win_id)?;
            ensure_bound_pid(&binding, expected_pid, win_id)?;
            backend.ui_tree(&binding, max_nodes, max_depth)
        })
        .await
        .map_err(|e| ToolError::Execution(format!("ui_tree task failed: {e}")))??;
        return Ok(native_tree_to_driver_json(
            &target_copy,
            tree,
            session.as_deref(),
        ));
    }
    let first = run_cua("get_window_state", args, ctx, UI_TREE_TIMEOUT).await;
    if !matches!(&first, Err(ToolError::Execution(message)) if message == &empty_driver_output("get_window_state"))
    {
        return first;
    }
    pause_for_driver_read_retry(ctx).await?;
    let windows = list_windows(ctx).await?;
    if !find_window(&windows, target.window_id).is_some_and(|window| {
        window.pid == target.pid
            && window.app_name == target.app_name
            && window.title == target.title
    }) {
        return Err(ToolError::Execution(
            "the selected window changed before the accessibility retry; refresh list_windows"
                .into(),
        ));
    }
    match run_cua("get_window_state", args, ctx, UI_TREE_TIMEOUT).await {
        Err(ToolError::Execution(message)) if message == empty_driver_output("get_window_state") => {
            Err(ToolError::Execution("the accessibility driver produced no output twice for this window; refresh the exact window or use a window screenshot".into()))
        }
        other => other,
    }
}

/// `screenshot` - captures the desktop to a PNG inside the workspace.
pub struct ScreenshotTool;

#[async_trait]
impl Tool for ScreenshotTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCREENSHOT_TOOL_NAME.to_string(),
            description: "Capture one target window by `window_id` (off-screen, background-only; never captures the full desktop on Windows or moves the foreground mouse) to a PNG under .quench/screenshots in the workspace and report its size. Call `list_windows` first to discover `window_id`."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "region": {
                        "type": "string",
                        "enum": ["full", "window"],
                        "description": "`full` for the primary display (default), `window` for a single window"
                    },
                    "window_id": {
                        "type": "integer",
                        "description": "Window id (HWND on Windows) to capture when `region` is `window`"
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_region(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let region = parse_region(&input)?;
        let suffix = match region {
            ScreenshotRegion::Full => "full".to_string(),
            ScreenshotRegion::Window(id) => format!("window-{id}"),
        };
        let path = screenshot_path(&ctx.workspace, unix_millis(), &suffix)?;
        let display_path = ctx.workspace.display_path(&path);
        let out_file = path.to_string_lossy().to_string();

        let reply = match region {
            ScreenshotRegion::Full if cfg!(windows) => {
                return Err(ToolError::InvalidInput(
                    "background-only mode requires an explicit window id (`region`: {\"window\": <id>}); full-desktop capture is disabled to avoid interfering with foreground work. Call `list_windows` first."
                        .into(),
                ));
            }
            ScreenshotRegion::Full => {
                run_cua(
                    "get_desktop_state",
                    &json!({ "screenshot_out_file": out_file }),
                    ctx,
                    SCREENSHOT_TOOL_TIMEOUT,
                )
                .await?
            }
            ScreenshotRegion::Window(id) if cfg!(windows) => {
                let windows = list_windows(ctx).await?;
                let window = find_window(&windows, id).ok_or_else(|| {
                    ToolError::Execution(format!(
                        "no window with id {id}; call `list_windows` to discover the current window ids"
                    ))
                })?;
                ComputerUsePolicy::default().check_target(&window.app_name, &window.title)?;
                let expected_pid = window.pid;
                let backend = builtin_backend(active_computer_backend());
                let capture = tokio::task::spawn_blocking(move || {
                    let binding = backend.bind_window(id)?;
                    ensure_bound_pid(&binding, expected_pid, id)?;
                    backend.capture_window(&binding)
                })
                .await
                .map_err(|e| ToolError::Execution(format!("screenshot task failed: {e}")))??;
                let resolved = ctx.workspace.resolve_for_write(&path)?;
                if let Some(parent) = resolved.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        ToolError::Execution(format!("failed to create screenshot dir: {e}"))
                    })?;
                }
                std::fs::write(&resolved, &capture.png_bytes).map_err(|e| {
                    ToolError::Execution(format!("failed to write screenshot PNG: {e}"))
                })?;
                json!({
                    "screenshot_width": capture.width,
                    "screenshot_height": capture.height,
                })
            }
            ScreenshotRegion::Window(id) => {
                let windows = list_windows(ctx).await?;
                let window = find_window(&windows, id).ok_or_else(|| {
                    ToolError::Execution(format!(
                        "no window with id {id}; capture region \"full\" or call `ui_tree` \
                         to discover the current window ids"
                    ))
                })?;
                ComputerUsePolicy::default().check_target(&window.app_name, &window.title)?;
                run_cua(
                    "get_window_state",
                    &json!({
                        "pid": window.pid,
                        "window_id": window.window_id,
                        "include_accessibility_tree": false,
                        "max_image_dimension": 0,
                        "screenshot_out_file": out_file,
                    }),
                    ctx,
                    SCREENSHOT_TOOL_TIMEOUT,
                )
                .await?
            }
        };

        let width = reply
            .get("screenshot_width")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let height = reply
            .get("screenshot_height")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if width == 0 || height == 0 {
            return Err(ToolError::Execution(format!(
                "cua-driver did not report the captured image size: {}",
                truncate_bytes(reply.to_string().as_str(), 400)
            )));
        }

        // Prove the file landed where the sandbox allowed before reporting it.
        let saved = ctx.workspace.resolve_existing(&path).map_err(|error| {
            ToolError::Execution(format!("cua-driver did not write {display_path}: {error}"))
        })?;
        let bytes = std::fs::metadata(&saved)
            .map(|meta| meta.len())
            .unwrap_or(0);
        tracing::debug!(
            path = %saved.display(),
            width,
            height,
            bytes,
            "screenshot saved"
        );

        Ok(ToolOutput {
            content: format!("saved {display_path} ({width}x{height} px, {bytes} bytes)"),
            is_error: false,
            metadata: Some(json!({
                "screenshot_path": display_path,
                "width": width,
                "height": height,
                "bytes": bytes,
                // Full-display screenshots are intentionally path-only. Only an exact
                // requested window can become an inline observation for the model.
                "model_image_data_url": if matches!(region, ScreenshotRegion::Window(_)) { captured_window_image(&ctx.workspace, &path) } else { None },
            })),
        })
    }
}

/// Bounded PNG bytes for a native tool observation, not arbitrary user-supplied files.
pub const MAX_INLINE_SCREENSHOT_BYTES: usize = 3 * 1024 * 1024;

/// Return a supported inline screenshot payload only when its PNG header and dimensions
/// are plausible. No decoding, resizing, external requests or image loading occurs.
pub fn bounded_png_data_url(bytes: &[u8]) -> Option<String> {
    use base64::Engine as _;
    if !(33..=MAX_INLINE_SCREENSHOT_BYTES).contains(&bytes.len())
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
    {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn captured_window_image(root: &WorkspaceRoot, path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    // Capture filenames are generated by Quench. Refuse reparse points or links
    // along the dedicated output path, even if they would resolve within the workspace.
    let relative = path.strip_prefix(root.root()).ok()?;
    let mut components = relative.components();
    for expected in [".quench", "screenshots"] {
        if components.next()?.as_os_str() != expected {
            return None;
        }
    }
    let basename = components.next()?.as_os_str().to_str()?;
    if components.next().is_some() || !basename.ends_with(".png") || !basename.contains("-window-")
    {
        return None;
    }
    for p in path.ancestors().take_while(|p| *p != root.root()) {
        let meta = std::fs::symlink_metadata(p).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
    }
    if root.resolve_existing(path).ok()?.as_path() != path {
        return None;
    }
    let (file, _directory_pins) = open_captured_png(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_INLINE_SCREENSHOT_BYTES as u64 {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_INLINE_SCREENSHOT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    bounded_png_data_url(&bytes)
}

#[cfg(windows)]
fn open_captured_png(path: &std::path::Path) -> Option<(std::fs::File, Vec<std::fs::File>)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let mut parents: Vec<_> = path.ancestors().skip(1).collect();
    parents.reverse();
    let mut pins = Vec::with_capacity(parents.len());
    for p in parents {
        let directory = std::fs::OpenOptions::new()
            .access_mode(0x80)
            .share_mode(3)
            .custom_flags(0x0220_0000)
            .open(p)
            .ok()?;
        let meta = directory.metadata().ok()?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return None;
        }
        pins.push(directory);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(path)
        .ok()?;
    Some((file, pins))
}
#[cfg(unix)]
fn open_captured_png(path: &std::path::Path) -> Option<(std::fs::File, Vec<std::fs::File>)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;
    if !path.is_absolute() {
        return None;
    }
    let mut dir = std::fs::File::open("/").ok()?;
    let mut components = path.components().peekable();
    if components.next() != Some(Component::RootDir) {
        return None;
    }
    while let Some(Component::Normal(name)) = components.next() {
        let name = std::ffi::CString::new(name.as_bytes()).ok()?;
        let last = components.peek().is_none();
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | if last {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        if last {
            return Some((file, Vec::new()));
        }
        dir = file;
    }
    None
}
#[cfg(not(any(unix, windows)))]
fn open_captured_png(_: &std::path::Path) -> Option<(std::fs::File, Vec<std::fs::File>)> {
    None
}

/// Window-local background click. Never sends desktop coordinates.
pub struct ClickTool;

#[async_trait]
impl Tool for ClickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CLICK_TOOL_NAME.to_string(),
            description: "Activate an element_index from ui_tree, or click a point from the exact window screenshot. Both methods use background-only delivery and require the exact pid and window_id from list_windows.".into(),
            parameters_schema: scoped_input_schema(json!({
                "x":{"type":"integer","minimum":0,"description":"X from the exact window screenshot"},
                "y":{"type":"integer","minimum":0,"description":"Y from the exact window screenshot"},
                "button":{"type":"string","enum":["left","right","middle"]},
                "clicks":{"type":"integer","minimum":1,"maximum":MAX_CLICKS},
                "element_index":{"type":"integer","minimum":0,"description":"One actionable index from the exact window's ui_tree; omit x/y for an accessibility activation"}
            }), &[]),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let click = validate_click(input)?;
        let action = match click.point {
            Some((x, y)) => format!(
                "Click {} ×{} at ({x}, {y})",
                click.button.name(),
                click.count
            ),
            None => "Activate accessibility control".into(),
        };
        prepare_background_input(input, ctx, &action, click.point, "click").await
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let click = validate_click(&input)?;
        let args = match click.point {
            Some((x, y)) => json!({"x":x,"y":y,"button":click.button.name(),"count":click.count}),
            None => json!({}),
        };
        let reply =
            dispatch_background_input(&input, preparation, ctx, "click", args, click.point).await?;
        Ok(background_input_output("Click", &reply, &input))
    }
}

/// Exact-window background text input.
pub struct TypeTextTool;

#[async_trait]
impl Tool for TypeTextTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TYPE_TEXT_TOOL_NAME.to_string(),
            description: "Type one literal line into the selected background window. Use an element_index from ui_tree to type into an exact non-password Edit. Unsupported background actions fail without fallback.".into(),
            parameters_schema: scoped_input_schema(json!({
                "text":{"type":"string","minLength":1,"maxLength":MAX_TYPE_TEXT_CHARS},
                "element_index":{"type":"integer","minimum":0,"description":"Exact window ui_tree index of a verified non-password Edit."}
            }), &["text"]),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let text = parse_type_text(input)?;
        let verb = if element_index(input)?.is_some() {
            "Type into the exact control using"
        } else {
            "Type"
        };
        prepare_background_input(
            input,
            ctx,
            &format!("{verb} {} characters", text.chars().count()),
            None,
            "type_text",
        )
        .await
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let text = parse_type_text(&input)?;
        let reply = dispatch_background_input(
            &input,
            preparation,
            ctx,
            "type_text",
            json!({"text":text,"literal":true}),
            None,
        )
        .await?;
        Ok(background_input_output("Text input", &reply, &input))
    }
}

/// One bare key, dispatched only to an explicit background window.
pub struct PressKeyTool;

#[async_trait]
impl Tool for PressKeyTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PRESS_KEY_TOOL_NAME.to_string(),
            description: "Send a single unmodified key to one exact background window. Modifier chords and desktop shortcuts are not accepted.".into(),
            parameters_schema: scoped_input_schema(json!({
                "keys":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":1,
                  "description":"Array with exactly one non-modifier key, e.g. [\"f8\"]. No modifier keys or shortcuts. Accepted: enter, tab, escape, space, backspace, delete, up, down, left, right, home, end, pageup, pagedown, f1-f24, one ASCII letter or digit."}
            }), &["keys"]),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let chord = validate_background_key(input)?;
        prepare_background_input(
            input,
            ctx,
            &format!("Press {}", chord.label()),
            None,
            "press_key",
        )
        .await
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let chord = validate_background_key(&input)?;
        let reply = dispatch_background_input(
            &input,
            preparation,
            ctx,
            "press_key",
            json!({"key":chord.driver_key()}),
            None,
        )
        .await?;
        Ok(background_input_output("Key press", &reply, &input))
    }
}

/// Direct Win32 standard-scrollbar messages. Do not route stock Windows
/// scrolling through a driver that may pick the foreground/global input lane.
#[cfg(windows)]
mod native_window_scroll {
    use super::{InputTarget, ScrollDirection, ToolContext, ToolError};

    const GA_ROOT: u32 = 2;
    const GWL_STYLE: i32 = -16;
    const WS_HSCROLL: i32 = 0x0010_0000;
    const WS_VSCROLL: i32 = 0x0020_0000;
    const WM_HSCROLL: u32 = 0x0114;
    const WM_VSCROLL: u32 = 0x0115;
    const SB_HORZ: i32 = 0;
    const SB_VERT: i32 = 1;
    const SIF_RANGE: u32 = 1;
    const SIF_PAGE: u32 = 2;
    const HWND_BROADCAST: isize = 0xffff;

    #[repr(C)]
    struct ScrollInfo {
        size: u32,
        mask: u32,
        minimum: i32,
        maximum: i32,
        page: u32,
        position: i32,
        track_position: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsWindowEnabled(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn GetScrollInfo(hwnd: isize, bar: i32, info: *mut ScrollInfo) -> i32;
        fn PostMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    }

    /// A line/page command to the window's standard nonclient scrollbar,
    /// never a wheel event or a message to a child process/desktop queue.
    pub(super) fn message(direction: ScrollDirection, by: &str) -> (u32, usize) {
        let msg = match direction {
            ScrollDirection::Up | ScrollDirection::Down => WM_VSCROLL,
            ScrollDirection::Left | ScrollDirection::Right => WM_HSCROLL,
        };
        let code = match (by, direction) {
            ("page", ScrollDirection::Up | ScrollDirection::Left) => 2, // SB_PAGEUP/LEFT
            ("page", ScrollDirection::Down | ScrollDirection::Right) => 3, // SB_PAGEDOWN/RIGHT
            (_, ScrollDirection::Up | ScrollDirection::Left) => 0,      // SB_LINEUP/LEFT
            (_, ScrollDirection::Down | ScrollDirection::Right) => 1,   // SB_LINEDOWN/RIGHT
        };
        (msg, code)
    }

    fn owned_root(target: InputTarget) -> Result<isize, ToolError> {
        let pid = u32::try_from(target.pid)
            .ok()
            .filter(|pid| *pid != 0)
            .ok_or_else(|| ToolError::InvalidInput("invalid Windows scroll PID".into()))?;
        let hwnd = isize::try_from(target.window_id)
            .ok()
            .filter(|hwnd| *hwnd > 0 && *hwnd != HWND_BROADCAST)
            .ok_or_else(|| {
                ToolError::InvalidInput(
                    "invalid Windows scroll HWND; broadcast and desktop handles are not permitted"
                        .into(),
                )
            })?;
        let mut owner = 0u32;
        // SAFETY: owner is writable u32 storage. These Win32 queries accept a
        // numeric handle and fail if it is invalid; they do not send input.
        let valid = unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner) != 0
                && owner == pid
                && GetAncestor(hwnd, GA_ROOT) == hwnd
                && IsWindowVisible(hwnd) != 0
                && IsWindowEnabled(hwnd) != 0
                && IsIconic(hwnd) == 0
        };
        if !valid {
            return Err(ToolError::InvalidInput(
                "Windows could not verify a visible, enabled top-level window with the exact PID/HWND; no scroll was sent".into(),
            ));
        }
        Ok(hwnd)
    }

    pub(super) fn verify(target: InputTarget, direction: ScrollDirection) -> Result<(), ToolError> {
        let hwnd = owned_root(target)?;
        let (style, bar) = match direction {
            ScrollDirection::Up | ScrollDirection::Down => (WS_VSCROLL, SB_VERT),
            ScrollDirection::Left | ScrollDirection::Right => (WS_HSCROLL, SB_HORZ),
        };
        let mut info = ScrollInfo {
            size: std::mem::size_of::<ScrollInfo>() as u32,
            mask: SIF_RANGE | SIF_PAGE,
            minimum: 0,
            maximum: 0,
            page: 0,
            position: 0,
            track_position: 0,
        };
        // SAFETY: the C-layout data is initialized with the expected size;
        // the scrollbar type belongs to this validated HWND, not a child.
        let supported = unsafe {
            GetWindowLongW(hwnd, GWL_STYLE) & style != 0 && GetScrollInfo(hwnd, bar, &mut info) != 0
        };
        if !supported
            || i64::from(info.maximum) - i64::from(info.minimum) < i64::from(info.page.max(1))
        {
            return Err(ToolError::InvalidInput(
                "the exact Windows window has no scrollable standard scrollbar on this axis; nested or custom scrolling is not sent through a desktop fallback".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn post(
        target: InputTarget,
        direction: ScrollDirection,
        ticks: u8,
        by: &str,
        ctx: &ToolContext,
    ) -> Result<(), ToolError> {
        let (msg, code) = message(direction, by);
        verify(target, direction)?;
        for posted in 0..ticks {
            if ctx.cancel.is_cancelled() {
                if posted == 0 {
                    return Err(ToolError::Cancelled);
                }
                return Err(ToolError::Execution(format!(
                    "scroll cancelled after queuing {posted} of {ticks} messages; effect not verified, no retry"
                )));
            }
            // Revalidate immediately before every post. Never post to NULL,
            // HWND_BROADCAST, a child HWND, or a different process.
            let hwnd = match owned_root(target) {
                Ok(hwnd) => hwnd,
                Err(error) if posted == 0 => return Err(error),
                Err(_) => {
                    return Err(ToolError::Execution(format!(
                        "scroll target changed after queuing {posted} of {ticks} messages; effect not verified, no retry"
                    )));
                }
            };
            // SAFETY: isolated HWND was verified above; this is a standard
            // nonclient scroll message with a documented integer code and
            // null scroll-control parameter, never a pointer or system input.
            if unsafe { PostMessageW(hwnd, msg, code, 0) } == 0 {
                return Err(ToolError::Execution(format!(
                    "Windows refused to queue this scroll after {posted} of {ticks} messages: {}; no fallback",
                    std::io::Error::last_os_error()
                )));
            }
        }
        Ok(())
    }
}

/// Background scroll targeted to an explicit window's supported scroll container.
pub struct ScrollTool;

#[async_trait]
impl Tool for ScrollTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCROLL_TOOL_NAME.to_string(),
            description: "Scroll an exact Windows window in background (uses standard scrollbar messages when available, otherwise posts WM_MOUSEWHEEL/WM_MOUSEHWHEEL to the verified child window at center). Never moves the foreground mouse or steals focus.".into(),
            parameters_schema: scoped_input_schema(json!({
                "direction":{"type":"string","enum":["up","down","left","right"]},
                "amount":{"type":"integer","minimum":1,"maximum":MAX_SCROLL_TICKS},
                "by":{"type":"string","enum":["line","page"]}
            }), &["direction"]),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        #[cfg(windows)]
        {
            let (direction, ticks, by) = parse_scroll(input)?;
            prepare_background_input(
                input,
                ctx,
                &format!("Scroll {} {ticks} {by}(s)", direction.as_str()),
                None,
                "scroll",
            )
            .await
        }
        #[cfg(not(windows))]
        {
            let _ = (input, ctx);
            Err(ToolError::InvalidInput(
                "native background window scrolling is not available on this platform; no fallback"
                    .into(),
            ))
        }
    }

    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (direction, ticks, by) = parse_scroll(&input)?;
        let reply = dispatch_background_input(
            &input,
            preparation,
            ctx,
            "scroll",
            json!({"direction":direction.as_str(),"amount":ticks,"by":by}),
            None,
        )
        .await?;
        Ok(background_input_output("Scroll", &reply, &input))
    }
}

fn background_input_output(action: &str, reply: &Value, input: &Value) -> ToolOutput {
    // Input can have side effects even when a platform cannot verify the result.
    // Do not misreport a transport acknowledgement as a confirmed UI mutation.
    let effect = reply
        .get("effect")
        .and_then(Value::as_str)
        .unwrap_or("unverifiable");
    let result = match effect {
        "confirmed" => "confirmed by the driver",
        "partial" => "partly delivered; inspect the exact window before any retry",
        "suspected_noop" => {
            "sent, but the driver suspects it had no effect; inspect the exact window"
        }
        _ => "sent in background; effect not verified, inspect the exact window",
    };
    ToolOutput {
        content: format!("{action} for window {}: {result}.", input["window_id"]),
        is_error: false,
        metadata: Some(
            json!({"pid":input["pid"],"window_id":input["window_id"],"effect":effect,"route":reply["route"],"posted":reply["posted"]}),
        ),
    }
}

/// `ui_tree` -dumps a bounded accessibility tree so the model can address controls by name.
pub struct UiTreeTool;

#[async_trait]
impl Tool for UiTreeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: UI_TREE_TOOL_NAME.to_string(),
            description: "Describe a window's accessibility tree as an indented markdown \
                          outline (`- Window \"Title\"`, then `- [N] Role \"Name\" [id=… \
                          actions=[…]]`). Defaults to the frontmost window; pass `window` \
                          (window id) for a specific one. Use it before `click` when pixel \
                          targets are ambiguous. Output is capped at 8 KiB."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "window": {
                        "type": "integer",
                        "description": "Optional window id (HWND on Windows); defaults to the frontmost window."
                    },
                    "max_nodes": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_UI_TREE_NODES,
                        "description": "Node budget; defaults to the maximum."
                    },
                    "max_depth": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_UI_TREE_DEPTH,
                        "description": "Depth budget; defaults to the maximum."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_ui_tree(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (window, nodes, depth) = parse_ui_tree(&input)?;
        let windows = list_windows(ctx).await?;
        let target = match window {
            Some(id) => find_window(&windows, id).cloned().ok_or_else(|| {
                ToolError::Execution(format!(
                    "no window with id {id}; capture a screenshot to discover the current \
                     window ids"
                ))
            })?,
            None => target_window(&windows).cloned().ok_or_else(|| {
                ToolError::Execution("no on-screen window to describe".to_string())
            })?,
        };
        ComputerUsePolicy::default().check_target(&target.app_name, &target.title)?;

        let reply = read_window_tree(&target, nodes, depth, ctx).await?;
        let tree = reply
            .get("tree_markdown")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim_end()
            .to_string();
        if tree.trim().is_empty() {
            return Err(ToolError::Execution(
                "`ui_tree` returned no accessibility nodes; the window may be unelevated-invisible \
                 or use a custom-drawn surface"
                    .to_string(),
            ));
        }
        let reported = tree.lines().count();
        let clipped = truncate_bytes(&tree, MAX_UI_TREE_BYTES);
        let truncated = clipped.len() != tree.len();
        let content = if truncated {
            format!("{clipped}\n… truncated at {MAX_UI_TREE_BYTES} bytes")
        } else {
            clipped
        };

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "window": target.window_id,
                "pid": target.pid,
                "title": target.title,
                "app_name": target.app_name,
                "lines": reported,
                "max_nodes": nodes,
                "max_depth": depth,
                "elements": reply.get("total_element_count").cloned().unwrap_or(Value::Null),
                "complete": reply.get("elements_complete").cloned().unwrap_or(Value::Null),
                "truncated": truncated,
            })),
        })
    }
}

/// Enumerates visible top-level desktop windows with their ids, titles, apps, and bounds.
pub struct ListWindowsTool;

#[async_trait]
impl Tool for ListWindowsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: LIST_WINDOWS_TOOL_NAME.to_string(),
            description:
                "List visible desktop windows (window_id, pid, app name, title, bounds) so you can \
                          capture or select the exact window before background input."
                    .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "app_filter": {
                        "type": "string",
                        "description": "Optional case-insensitive substring filter on app name or title."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let filter = optional_str(&input, "app_filter")?
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let windows = list_windows(ctx).await?;
        let filtered: Vec<&DesktopWindow> = windows
            .iter()
            .filter(|w| match &filter {
                None => true,
                Some(f) => {
                    w.app_name.to_ascii_lowercase().contains(f)
                        || w.title.to_ascii_lowercase().contains(f)
                }
            })
            .collect();
        if filtered.is_empty() {
            return Ok(ToolOutput {
                content: "No matching desktop windows found.".to_string(),
                is_error: false,
                metadata: Some(json!({ "windows": [] })),
            });
        }
        let lines: Vec<String> = filtered
            .iter()
            .map(|w| {
                format!(
                    "- window_id={} pid={} app=`{}` title=`{}` ({}x{})",
                    w.window_id, w.pid, w.app_name, w.title, w.width, w.height
                )
            })
            .collect();
        Ok(ToolOutput {
            content: lines.join("\n"),
            is_error: false,
            metadata: Some(
                json!({ "count": filtered.len(), "windows": filtered.iter().map(|w| json!({"window_id":w.window_id,"pid":w.pid,"width":w.width,"height":w.height})).collect::<Vec<_>>() }),
            ),
        })
    }
}

/// Legacy public type, not registered: activating another application would
/// violate the computer-use no-foreground contract.
pub struct FocusWindowTool;

#[async_trait]
impl Tool for FocusWindowTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: FOCUS_WINDOW_TOOL_NAME.into(),
            description: "Unavailable: Quench computer-use does not activate foreground windows."
                .into(),
            parameters_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        }
    }
    async fn prepare(
        &self,
        _input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        Err(ToolError::InvalidInput(
            "foreground window activation is unavailable; use the exact background window".into(),
        ))
    }
    async fn execute(
        &self,
        _input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::InvalidInput(
            "foreground window activation is unavailable; use the exact background window".into(),
        ))
    }
}

/// Every desktop-control tool, in a stable order (uses the active built-in backend:
/// `Freefall` by default, or built-in pure-Rust `Cua`).
pub fn computer_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ScreenshotTool),
        Arc::new(ClickTool),
        Arc::new(TypeTextTool),
        Arc::new(PressKeyTool),
        Arc::new(ScrollTool),
        Arc::new(UiTreeTool),
        Arc::new(ListWindowsTool),
    ]
}

/// Sets the active built-in backend and returns the desktop-control tool set.
pub fn computer_tools_for_backend(backend: ComputerBackendKind) -> Vec<Arc<dyn Tool>> {
    set_computer_backend(backend);
    computer_tools()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_window_image_accepts_only_generated_png_and_refuses_other_paths() {
        use base64::Engine as _;
        let png=base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aV2sAAAAASUVORK5CYII=").unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(workspace.path()).unwrap();
        let file = screenshot_path(&root, 1, "window-12").unwrap();
        std::fs::write(&file, &png).unwrap();
        assert!(captured_window_image(&root, &file).is_some());
        let unrelated = root.root().join("other.png");
        std::fs::write(&unrelated, &png).unwrap();
        assert!(captured_window_image(&root, &unrelated).is_none());
        let full = screenshot_path(&root, 1, "full").unwrap();
        std::fs::write(&full, &png).unwrap();
        assert!(captured_window_image(&root, &full).is_none());
        std::fs::write(&file, b"not png").unwrap();
        assert!(captured_window_image(&root, &file).is_none());
        assert!(bounded_png_data_url(&vec![0; MAX_INLINE_SCREENSHOT_BYTES + 1]).is_none());
    }

    #[test]
    fn driver_discovery_prioritizes_install_and_never_executes_or_uses_relative_paths() {
        use std::path::Path;
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("install");
        let bin = dir.path().join("bin");
        std::fs::create_dir(&install).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let name = if cfg!(windows) {
            "cua-driver.exe"
        } else {
            "cua-driver"
        };
        let fake = |p: &Path| {
            std::fs::write(p, b"inert fixture, not an executable").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        let exe = install.join("quench");
        let on_path = bin.join(name);
        let bundled = install.join(name);
        let paths = std::env::join_paths([Path::new("relative"), bin.as_path()]).unwrap();
        assert_eq!(discover_driver(Some(&exe), None, Some(&paths)), None);
        fake(&on_path);
        assert_eq!(
            discover_driver(Some(&exe), None, Some(&paths)),
            Some((CuaDriverSource::Path, on_path.clone()))
        );
        fake(&bundled);
        assert_eq!(
            discover_driver(Some(&exe), None, Some(&paths)),
            Some((CuaDriverSource::Bundled, bundled))
        );
        assert_eq!(
            discover_driver(Some(&exe), Some(on_path.as_os_str()), Some(&paths)),
            Some((CuaDriverSource::Configured, on_path))
        );
        for invalid in [Path::new(name).to_owned(), bin.join("missing")] {
            assert_eq!(
                discover_driver(Some(&exe), Some(invalid.as_os_str()), Some(&paths)),
                None
            );
        }
    }

    fn workspace() -> (tempfile::TempDir, WorkspaceRoot) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = WorkspaceRoot::new(dir.path()).expect("workspace root");
        (dir, root)
    }

    fn context(root: &WorkspaceRoot) -> ToolContext {
        ToolContext {
            call_id: "call-1".to_string(),
            workspace: root.clone(),
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        }
    }

    fn keys(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    #[test]
    fn background_requests_bind_exact_window_and_block_legacy_routes() {
        let target = InputTarget::parse(&json!({"pid":25,"window_id":123})).unwrap();
        for input in [
            json!({"x":1,"y":2}),
            json!({"pid":25}),
            json!({"pid":0,"window_id":123}),
            json!({"pid":25,"window_id":123,"scope":"desktop"}),
            json!({"pid":25,"window_id":123,"delivery_mode":"foreground"}),
            json!({"pid":25,"window_id":123,"target":{"kind":"desktop"}}),
            json!({"pid":25,"window_id":123,"element_token":"s00000001:0"}),
        ] {
            assert!(InputTarget::parse(&input).is_err(), "{input}");
        }
        let args = target.driver_args(json!({"x": 2, "y": 3}));
        assert!(args.get("pid").is_none());
        assert!(args.get("window_id").is_none());
        assert_eq!(
            args["target"],
            json!({"kind":"window","pid":25,"window_id":123})
        );
        assert!(args.get("scope").is_none());
        assert_eq!(args["delivery_mode"], "background");
        for unsafe_chord in [
            json!({"keys":["ctrl","t"]}),
            json!({"keys":["alt","tab"]}),
            json!({"keys":["win","x"]}),
        ] {
            assert!(validate_background_key(&unsafe_chord).is_err());
        }
        assert_eq!(
            validate_background_key(&json!({"keys":["f8"]}))
                .unwrap()
                .driver_key(),
            "f8"
        );
    }

    #[test]
    fn background_key_errors_list_only_the_unmodified_key_contract() {
        let spec = PressKeyTool.spec();
        let keys = &spec.parameters_schema["properties"]["keys"];
        assert_eq!(keys["minItems"], 1);
        assert_eq!(keys["maxItems"], 1);
        assert!(
            keys["description"]
                .as_str()
                .unwrap()
                .contains("No modifier keys or shortcuts")
        );
        for input in [
            json!({}),
            json!({"keys":"f8"}),
            json!({"keys":[]}),
            json!({"keys":["ctrl+f8"]}),
            json!({"keys":["ctrl","f8"]}),
            json!({"keys":["ctrl"]}),
            json!({"keys":["a","b"]}),
            json!({"keys":[8]}),
            json!({"keys":["f25"]}),
        ] {
            let error = validate_background_key(&input).unwrap_err().to_string();
            assert!(
                error.contains("requires exactly one unmodified key"),
                "{error}"
            );
            assert!(
                error.contains("modifier keys and shortcuts are not supported"),
                "{error}"
            );
            assert!(error.contains("f1-f24"), "{error}");
            assert!(!error.contains("modifiers ctrl"), "{error}");
        }
        for (key, driver_key) in [("f8", "f8"), (" Enter ", "return"), ("a", "a")] {
            let chord = validate_background_key(&json!({"keys":[key]})).unwrap();
            assert!(chord.modifiers.is_empty());
            assert_eq!(chord.driver_key(), driver_key);
        }
    }

    #[test]
    fn window_owner_bounds_and_policy_are_checked() {
        let target = InputTarget {
            pid: 19,
            window_id: 41,
        };
        let mut state = json!({"pid": 19, "window_id":41, "app_name":"Quench QA", "title":"Synthetic",
            "bounds":{"width":440,"height":220}});
        let window = parse_window(&state).unwrap();
        assert!(target.resolve(std::slice::from_ref(&window)).is_ok());
        assert!(validate_point(&window, Some((439, 219))).is_ok());
        assert!(validate_point(&window, Some((-1, 40))).is_err());
        assert!(validate_point(&window, Some((440, 40))).is_err());
        assert!(validate_point(&window, Some((40, 220))).is_err());
        for (field, value) in [
            ("pid", json!(42)),
            ("app_name", json!("Bitwarden")),
            ("minimized", json!(true)),
        ] {
            let previous = state[field].clone();
            state[field] = value;
            assert!(target.resolve(&[parse_window(&state).unwrap()]).is_err());
            state[field] = previous;
        }
    }

    #[test]
    fn control_token_must_belong_to_fresh_snapshot_and_never_type_into_passwords() {
        let clean = json!({
            "snapshot_id":"s12345678","ui_tree_revision":7,
            "elements":[{"element_index":1,"element_token":"s12345678:1",
                "label":"QA serial number","role":"Edit","actions":["set_value"],"is_password":false}]
        });
        let current = bound_element(&clean, 1, "set_value", "test".into()).unwrap();
        assert_eq!(current.token, "s12345678:1");
        assert_eq!(current.revision, Some(7));
        assert!(bound_element(&clean, 7, "set_value", "test".into()).is_err());

        // Built-in pure-Rust Freefall/Cua snapshot must round-trip cleanly through `bound_element`.
        let win = DesktopWindow {
            window_id: 0x0004_1234,
            pid: 4242,
            title: "Demo".into(),
            app_name: "demo.exe".into(),
            z_index: Some(1),
            width: 800,
            height: 600,
            is_on_screen: true,
            minimized: false,
        };
        let tree = crate::computer_backend::NativeUiTreeResult {
            width: 800,
            height: 600,
            markdown: String::new(),
            nodes: vec![
                NativeUiNode {
                    id: 1,
                    role: "Button".into(),
                    label: "Send".into(),
                    x: 10,
                    y: 20,
                    width: 80,
                    height: 30,
                    depth: 1,
                    enabled: true,
                    is_password: false,
                },
                NativeUiNode {
                    id: 2,
                    role: "RichEdit50W".into(),
                    label: "Message".into(),
                    x: 10,
                    y: 60,
                    width: 200,
                    height: 40,
                    depth: 1,
                    enabled: true,
                    is_password: false,
                },
                NativeUiNode {
                    id: 3,
                    role: "Edit".into(),
                    label: "secret".into(),
                    x: 10,
                    y: 110,
                    width: 200,
                    height: 30,
                    depth: 1,
                    enabled: true,
                    is_password: true,
                },
            ],
        };
        let native_json = native_tree_to_driver_json(&win, tree, Some("sess-1"));
        let btn = bound_element(&native_json, 1, "invoke", "sess-1".into()).unwrap();
        assert_eq!(btn.token, "s00041234:1");
        let rich = bound_element(&native_json, 2, "set_value", "sess-1".into()).unwrap();
        assert_eq!(rich.token, "s00041234:2");
        assert!(bound_element(&native_json, 3, "set_value", "sess-1".into()).is_err());
        assert!(bound_element(&native_json, 3, "invoke", "sess-1".into()).is_err());
        assert!(bound_element(&clean, 1, "invoke", "test".into()).is_err());
        for (property, value) in [
            ("element_token", json!("s87654321:1")),
            ("role", json!("Password")),
            ("is_password", json!(true)),
            ("is_password", Value::Null),
        ] {
            let mut altered = clean.clone();
            altered["elements"][0][property] = value;
            assert!(bound_element(&altered, 1, "set_value", "test".into()).is_err());
        }
    }

    #[tokio::test]
    async fn unscoped_input_is_rejected_before_the_driver_starts() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        let cases: [(&dyn Tool, Value); 4] = [
            (&ClickTool, json!({"x":1,"y":2})),
            (&TypeTextTool, json!({"text":"no"})),
            (&PressKeyTool, json!({"keys":["escape"]})),
            (&ScrollTool, json!({"direction":"down"})),
        ];
        for (tool, args) in cases {
            assert!(matches!(
                tool.prepare(&args, &ctx).await,
                Err(ToolError::InvalidInput(_))
            ));
            assert!(matches!(
                tool.execute(args, ToolPreparation::Ready, &ctx).await,
                Err(ToolError::InvalidInput(_))
            ));
        }
    }

    #[test]
    fn input_payload_is_validated_independently_of_the_driver() {
        for text in ["", "   ", "hi\nthere", "hi\tthere", "\0"] {
            assert!(parse_type_text(&json!({"text":text})).is_err());
        }
        assert_eq!(
            parse_type_text(&json!({"text":"bonjour 你好"})).unwrap(),
            "bonjour 你好"
        );
        assert!(parse_type_text(&json!({"text":"a".repeat(MAX_TYPE_TEXT_CHARS)})).is_ok());
        assert!(parse_type_text(&json!({"text":"a".repeat(MAX_TYPE_TEXT_CHARS+1)})).is_err());

        for count in [0, 4, 250] {
            assert!(validate_click(&json!({"x":1,"y":2,"clicks":count})).is_err());
        }
        for bad in [
            json!({"x":1}),
            json!({"x":1,"y":2.5}),
            json!({"x":1,"y":2,"button":"thumb"}),
        ] {
            assert!(validate_click(&bad).is_err());
        }
        let valid = validate_click(&json!({"x":1,"y":2,"clicks":3})).unwrap();
        assert_eq!(
            (valid.point, valid.button, valid.count),
            (Some((1, 2)), ClickButton::Left, 3)
        );
        assert!(validate_click(&json!({"element_index":0,"x":1,"y":2})).is_err());
        assert!(validate_click(&json!({"element_index":0,"clicks":2})).is_err());
        assert!(
            validate_click(&json!({"element_index":0}))
                .unwrap()
                .point
                .is_none()
        );
    }

    #[test]
    fn an_unknown_key_is_rejected_with_the_accepted_set() {
        let error = parse_key_chord(&keys(&["ctrl", "hyper"])).expect_err("unknown key");
        let rendered = format!("{error}");
        for expected in ["ctrl, shift, alt, win", "enter", "pageup", "f1-f24"] {
            assert!(
                rendered.contains(expected),
                "message must list `{expected}`: {rendered}"
            );
        }
        assert!(rendered.contains("hyper"));
    }

    #[test]
    fn an_unknown_modifier_is_rejected() {
        let error = parse_key_chord(&keys(&["meta", "t"])).expect_err("unknown modifier");
        assert!(matches!(error, ToolError::InvalidInput(_)));
        assert!(format!("{error}").contains("meta"));
    }

    #[test]
    fn a_chord_needs_one_key_that_is_not_a_modifier() {
        let error = parse_key_chord(&keys(&["ctrl"])).expect_err("modifier-only chord");
        assert!(
            format!("{error}").contains("non-modifier key"),
            "unexpected error: {error}"
        );
        assert!(parse_key_chord(&[]).is_err());
        assert!(
            parse_key_chord(&keys(&["ctrl", "t", "x"])).is_err(),
            "two non-modifier keys must be rejected"
        );
    }

    #[test]
    fn a_chord_parses_into_canonical_order() {
        let chord = parse_key_chord(&keys(&["shift", "CTRL", "t"])).expect("chord");
        assert_eq!(
            chord.modifiers,
            vec!["ctrl".to_string(), "shift".to_string()]
        );
        assert_eq!(chord.key, "t");
        assert_eq!(chord.label(), "ctrl+shift+t");
        assert_eq!(chord.driver_key(), "t");

        let function = parse_key_chord(&keys(&["f24"])).expect("f24");
        assert_eq!(function.driver_key(), "f24");
        let digit = parse_key_chord(&keys(&["7"])).expect("digit");
        assert_eq!(digit.driver_key(), "7");
    }

    #[tokio::test]
    async fn a_window_capture_needs_a_window_id() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        assert!(
            ScreenshotTool
                .prepare(&json!({ "region": "window" }), &ctx)
                .await
                .is_err()
        );
        assert!(
            ScreenshotTool
                .prepare(&json!({ "region": "monitor" }), &ctx)
                .await
                .is_err()
        );
        assert!(
            ScreenshotTool
                .prepare(&json!({ "region": "full", "window_id": 7 }), &ctx)
                .await
                .is_err()
        );
        assert!(matches!(
            ScreenshotTool
                .prepare(&json!({ "region": "window", "window_id": 7 }), &ctx)
                .await,
            Ok(ToolPreparation::Ready)
        ));
    }

    #[test]
    fn a_screenshot_path_lives_under_the_screenshots_directory() {
        let (_dir, root) = workspace();
        let path = screenshot_path(&root, 1_700_000_000_123, "full").expect("screenshot path");
        let display = root.display_path(&path);
        assert!(
            display.starts_with(".quench/screenshots/"),
            "unexpected location: {display}"
        );
        assert!(display.ends_with(".png"), "must be a PNG: {display}");
        assert!(
            display.contains("1700000000123-full"),
            "timestamp and suffix must be in the name: {display}"
        );
        assert!(path.is_absolute(), "the sandbox returns absolute paths");

        let other = screenshot_path(&root, 1_700_000_000_123, "window-7").expect("screenshot path");
        assert_ne!(
            root.display_path(&path),
            root.display_path(&other),
            "distinct suffixes must never collide"
        );
    }

    #[test]
    fn windows_are_parsed_with_their_stacking_order() {
        let windows = parse_windows(&json!({
            "windows": [
                { "window_id": 10, "pid": 100, "title": "A", "app_name": "Alpha", "z_index": 3, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 }, "is_on_screen": true, "minimized": false },
                { "window_id": 11, "pid": 101, "title": "B", "app_name": "Beta", "z_index": 9, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 }, "is_on_screen": true, "minimized": false },
                { "window_id": 12, "pid": 102, "title": "C", "app_name": "Gamma", "z_index": 7, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 }, "is_on_screen": false, "minimized": false },
                { "window_id": 13, "pid": 103, "title": "D", "app_name": "Delta", "z_index": 8, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 }, "is_on_screen": true, "minimized": true },
            ]
        }));
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[1].title, "B");
        let foreground = target_window(&windows).expect("a target window");
        assert_eq!(
            foreground.window_id, 11,
            "off-screen and minimised windows must never win"
        );
        assert_eq!(find_window(&windows, 10).expect("window 10").pid, 100);
        assert!(find_window(&windows, 99).is_none());
    }

    #[test]
    fn the_foreground_window_skips_the_driver_overlay() {
        let windows = parse_windows(&json!({
            "windows": [
                { "window_id": 20, "pid": 200, "title": "cursor", "app_name": "Cua.AgentCursorOverlay.default", "z_index": 99, "bounds": { "x": 0, "y": 0, "width": 1920, "height": 1080 }, "is_on_screen": true, "minimized": false },
                { "window_id": 21, "pid": 201, "title": "Editor", "app_name": "Notepad", "z_index": 2, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 }, "is_on_screen": true, "minimized": false },
            ]
        }));
        assert_eq!(
            target_window(&windows).expect("target").window_id,
            21,
            "the driver's own overlay must never be the target"
        );
    }

    #[test]
    fn a_degenerate_topmost_window_is_never_the_target() {
        // The real desktop reports a 1x1 helper window above every usable one.
        let windows = parse_windows(&json!({
            "windows": [
                { "window_id": 30, "pid": 300, "title": "WeMail", "app_name": "WeMail.exe", "z_index": 25, "bounds": { "x": 0, "y": 0, "width": 1, "height": 1 }, "is_on_screen": true, "minimized": false },
                { "window_id": 31, "pid": 301, "title": "chrome", "app_name": "chrome.exe", "z_index": 24, "bounds": { "x": 0, "y": 0, "width": 1920, "height": 1040 }, "is_on_screen": true, "minimized": false },
            ]
        }));
        assert_eq!(
            target_window(&windows).expect("target").window_id,
            31,
            "a 1x1 window has no content to act on and must be skipped"
        );
        assert!(
            !is_usable_window(find_window(&windows, 30).expect("window 30")),
            "a 1x1 window is not usable"
        );
    }

    #[test]
    fn a_desktop_without_usable_windows_has_no_target() {
        let windows = parse_windows(&json!({
            "windows": [
                { "window_id": 40, "pid": 400, "title": "tiny", "app_name": "Tiny", "z_index": 1, "bounds": { "x": 0, "y": 0, "width": 4, "height": 4 }, "is_on_screen": true, "minimized": false },
            ]
        }));
        assert!(target_window(&windows).is_none());
        assert!(target_window(&[]).is_none());
    }

    #[test]
    fn legacy_window_lists_still_parse() {
        let windows = parse_windows(&json!({
            "_legacy_windows": [
                { "window_id": 5, "pid": 50, "title": "Old", "x": 0, "y": 0, "width": 10, "height": 10, "is_on_screen": true, "minimized": false }
            ]
        }));
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].title, "Old");
        assert_eq!(windows[0].app_name, "");
        assert_eq!(windows[0].z_index, None);
        assert_eq!(parse_windows(&json!({})).len(), 0);
    }

    #[test]
    fn a_truncated_tree_never_splits_a_character() {
        let text = "中".repeat(10);
        assert_eq!(truncate_bytes(&text, 7), "中中…");
        assert_eq!(truncate_bytes("short", 99), "short");
        assert_eq!(truncate_bytes("exact", 5), "exact");
    }

    #[tokio::test]
    async fn driver_reply_survives_when_an_inherited_pipe_delays_eof() {
        let (mut writer, reader) = tokio::io::duplex(128);
        let pipe = DriverPipe::start(reader);
        let expected = br#"{"tree_markdown":"fixture"}"#;
        writer.write_all(expected).await.unwrap();
        // Writer stays alive to model a driver child with an inherited descriptor.
        let received = pipe.finish_with_timeout(Duration::from_millis(30)).await;
        assert_eq!(received.as_bytes(), expected);
        drop(writer);
    }

    #[test]
    fn driver_failures_render_their_code_and_message() {
        assert_eq!(
            driver_error_message(
                r#"{"code":"window_target_not_found","message":"window 7 is gone"}"#,
                ""
            ),
            "window_target_not_found: window 7 is gone"
        );
        assert_eq!(
            driver_error_message("", "Unknown tool: no_such_tool"),
            "Unknown tool: no_such_tool"
        );
        assert_eq!(driver_error_message("plain text", ""), "plain text");
        assert_eq!(driver_error_message("", ""), "no output");
    }

    /// Run only with a dedicated synthetic fixture. Requires its exact desktop
    /// PID/HWND/title plus observed button/Edit indices discovered below. No
    /// desktop-wide, foreground, keyboard shortcut, or arbitrary-app action is sent.
    #[tokio::test]
    #[ignore = "requires an explicitly configured isolated WinForms fixture and cua-driver"]
    async fn live_exact_window_round_trip() {
        let env_number = |name: &str| {
            std::env::var(name)
                .unwrap_or_else(|_| panic!("missing {name}"))
                .parse::<u64>()
                .unwrap()
        };
        let pid = env_number("QUENCH_TEST_FIXTURE_PID");
        let window_id = env_number("QUENCH_TEST_FIXTURE_WINDOW_ID");
        let (_dir, root) = workspace();
        let ctx = context(&root);
        let windows = list_windows(&ctx).await.expect("window enumeration");
        let target = InputTarget { pid, window_id }
            .resolve(&windows)
            .expect("exact fixture address");
        assert_eq!(
            target.title, "Quench CUA Agent QA (Synthetic)",
            "refusing input into a non-QA window"
        );
        let screenshot = ScreenshotTool
            .execute(
                json!({"region":"window","window_id":window_id}),
                ToolPreparation::Ready,
                &ctx,
            )
            .await
            .expect("exact fixture screenshot");
        assert!(screenshot.metadata.unwrap()["bytes"].as_u64().unwrap() > 1024);
        let tree = UiTreeTool
            .execute(json!({"window":window_id}), ToolPreparation::Ready, &ctx)
            .await
            .expect("exact fixture tree");
        let find = |title: &str| {
            let row = tree
                .content
                .lines()
                .find(|line| line.contains(title))
                .expect("fixture control");
            row.trim_start()
                .strip_prefix("- [")
                .unwrap()
                .split(']')
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        let edit = find("QA serial number");
        let button = find("Record synthetic serial");
        let type_args =
            json!({"pid":pid,"window_id":window_id,"element_index":edit,"text":"QCH-ISOLATED-371"});
        let approval = TypeTextTool
            .prepare(&type_args, &ctx)
            .await
            .expect("typed approval request");
        let typed = TypeTextTool
            .execute(type_args, approval, &ctx)
            .await
            .expect("scoped typing");
        assert!(!typed.is_error);
        let click = json!({"pid":pid,"window_id":window_id,"element_index":button});
        let approval = ClickTool
            .prepare(&click, &ctx)
            .await
            .expect("click approval request");
        let clicked = ClickTool
            .execute(click, approval, &ctx)
            .await
            .expect("scoped button invocation");
        assert!(!clicked.is_error);
        let updated = UiTreeTool
            .execute(json!({"window":window_id}), ToolPreparation::Ready, &ctx)
            .await
            .expect("fixture postcondition tree");
        assert!(updated.content.contains("Recorded (synthetic)"));
    }

    #[test]
    fn the_computer_tools_are_exported_in_a_stable_order() {
        let tools = computer_tools();
        let names: Vec<String> = tools.iter().map(|tool| tool.spec().name).collect();
        assert_eq!(
            names,
            vec![
                SCREENSHOT_TOOL_NAME.to_string(),
                CLICK_TOOL_NAME.to_string(),
                TYPE_TEXT_TOOL_NAME.to_string(),
                PRESS_KEY_TOOL_NAME.to_string(),
                SCROLL_TOOL_NAME.to_string(),
                UI_TREE_TOOL_NAME.to_string(),
                LIST_WINDOWS_TOOL_NAME.to_string(),
            ]
        );
        for tool in &tools {
            assert!(
                !tool.spec().description.is_empty(),
                "{} needs a description",
                tool.spec().name
            );
            assert!(
                !tool.spec().description.contains("Windows only"),
                "{} must advertise cross-platform support",
                tool.spec().name
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_scrolling_is_standard_window_message_only() {
        use ScrollDirection::{Down, Left, Right, Up};
        assert_eq!(native_window_scroll::message(Down, "page"), (0x0115, 3));
        assert_eq!(native_window_scroll::message(Up, "line"), (0x0115, 0));
        assert_eq!(native_window_scroll::message(Left, "page"), (0x0114, 2));
        assert_eq!(native_window_scroll::message(Right, "line"), (0x0114, 1));
        for special in [0, 0xffff, u64::MAX] {
            assert!(
                native_window_scroll::verify(
                    InputTarget {
                        pid: 1,
                        window_id: special
                    },
                    Down
                )
                .is_err()
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires exact isolated Windows scroll fixture; no arbitrary window accepted"]
    async fn live_native_window_scroll() {
        let number = |name: &str| std::env::var(name).unwrap().parse::<u64>().unwrap();
        let pid = number("QUENCH_TEST_SCROLL_PID");
        let window_id = number("QUENCH_TEST_SCROLL_HWND");
        let (_dir, root) = workspace();
        let ctx = context(&root);
        let windows = list_windows(&ctx).await.unwrap();
        let window = InputTarget { pid, window_id }.resolve(&windows).unwrap();
        assert_eq!(
            window.title, "Quench native-scroll QA (Synthetic)",
            "refusing to scroll any non-fixture window"
        );
        let wrong = json!({"pid":pid+1,"window_id":window_id,"direction":"down"});
        assert!(ScrollTool.prepare(&wrong, &ctx).await.is_err());
        let input =
            json!({"pid":pid,"window_id":window_id,"direction":"down","amount":3,"by":"page"});
        let prepared = ScrollTool
            .prepare(&input, &ctx)
            .await
            .expect("exact native scroll approval");
        let outcome = ScrollTool
            .execute(input, prepared, &ctx)
            .await
            .expect("exact native scroll dispatch");
        let meta = outcome.metadata.unwrap();
        assert_eq!(meta["route"], "native_window_message");
        assert_eq!(meta["effect"], "unverifiable");
        assert_eq!(meta["posted"], 3);
    }

    #[test]
    fn scroll_directions_round_trip() {
        assert_eq!(ScrollDirection::Up.as_str(), "up");
        assert_eq!(ScrollDirection::Down.as_str(), "down");
        assert_eq!(ScrollDirection::Left.as_str(), "left");
        assert_eq!(ScrollDirection::Right.as_str(), "right");
        assert_eq!(
            ScrollDirection::from_id(" DoWn "),
            Some(ScrollDirection::Down)
        );
        assert_eq!(ScrollDirection::from_id("sideways"), None);
    }

    #[test]
    fn scroll_input_is_validated_before_the_driver_runs() {
        assert!(matches!(
            parse_scroll(&json!({ "direction": "sideways" })),
            Err(ToolError::InvalidInput(_))
        ));
        assert!(matches!(
            parse_scroll(&json!({ "direction": "up", "amount": 0 })),
            Err(ToolError::InvalidInput(_))
        ));
        assert!(matches!(
            parse_scroll(&json!({ "direction": "up", "amount": MAX_SCROLL_TICKS as u64 + 1 })),
            Err(ToolError::InvalidInput(_))
        ));
        assert!(matches!(
            parse_scroll(&json!({ "direction": "up", "x": 10 })),
            Err(ToolError::InvalidInput(_))
        ));
        assert_eq!(
            parse_scroll(&json!({ "direction": "down" })).expect("defaults"),
            (ScrollDirection::Down, 3, "line")
        );
        assert_eq!(
            parse_scroll(&json!({ "direction": "right", "amount": 5, "by": "page" }))
                .expect("explicit"),
            (ScrollDirection::Right, 5, "page")
        );
    }

    #[test]
    fn ui_tree_input_is_bounded_to_the_declared_limits() {
        assert!(matches!(
            parse_ui_tree(&json!({ "max_nodes": 0 })),
            Err(ToolError::InvalidInput(_))
        ));
        assert!(matches!(
            parse_ui_tree(&json!({ "max_depth": MAX_UI_TREE_DEPTH as u64 + 1 })),
            Err(ToolError::InvalidInput(_))
        ));
        assert_eq!(
            parse_ui_tree(&json!({})).expect("defaults"),
            (None, MAX_UI_TREE_NODES, MAX_UI_TREE_DEPTH)
        );
        assert_eq!(
            parse_ui_tree(&json!({ "window": 4321, "max_nodes": 20, "max_depth": 4 }))
                .expect("explicit"),
            (Some(4321), 20, 4)
        );
    }

    #[test]
    fn computer_use_policy_blocks_password_managers_and_scales_dpi() {
        let policy = ComputerUsePolicy {
            dpi_scale: 1.5,
            ..ComputerUsePolicy::default()
        };
        for (app, title) in [
            ("1Password", "Vault"),
            ("Bitwarden", "Login"),
            ("KeePassXC", "Passwords"),
            ("chrome.exe", "Keychain Export"),
        ] {
            assert!(
                policy.check_target(app, title).is_err(),
                "expected policy to block ({app}, {title})"
            );
        }
        assert!(policy.check_target("Code", "Quench - VS Code").is_ok());
        assert_eq!(policy.logical_to_physical(100.0, 200.0), (150, 300));
        assert_eq!(policy.physical_to_logical(150.0, 300.0), (100.0, 200.0));
    }

    #[test]
    fn ensure_bound_pid_rejects_pid_reuse() {
        let binding = NativeTargetBinding {
            hwnd: 42,
            pid: 200,
            start_time: 1234,
        };
        assert!(ensure_bound_pid(&binding, 200, 42).is_ok());
        assert!(matches!(
            ensure_bound_pid(&binding, 100, 42),
            Err(ToolError::Execution(msg)) if msg.contains("expected 100, got 200")
        ));
    }

    #[test]
    fn skips_quench_virtual_cursor_overlay() {
        for title in [
            crate::computer_cursor::CURSOR_OVERLAY_TITLE,
            crate::computer_cursor::HIGHLIGHT_OVERLAY_TITLE,
        ] {
            let overlay = DesktopWindow {
                window_id: 99,
                pid: 55,
                title: title.into(),
                app_name: "quench-ui.exe".into(),
                z_index: Some(999),
                width: 96,
                height: 96,
                is_on_screen: true,
                minimized: false,
            };
            assert!(is_driver_overlay(&overlay), "must skip {title}");
        }
    }
}
