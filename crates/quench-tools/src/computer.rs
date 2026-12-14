//! Desktop control tools: `screenshot`, `click`, `type_text`, `press_key`, `scroll`, `ui_tree`.
//!
//! These tools act on the **real** desktop - they capture the visible screen, move the
//! physical mouse pointer and deliver real keystrokes to whatever window has focus. They
//! exist so the agent can inspect and drive a GUI application that has no CLI.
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
use crate::error::ToolError;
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

/// The `cua-driver` tool and arguments for one validated chord.
///
/// A bare key goes through `press_key`; anything with a modifier needs `hotkey`, which
/// takes the whole list at once so no modifier is left held down.
fn chord_invocation(chord: &KeyChord) -> (&'static str, Value) {
    if chord.modifiers.is_empty() {
        (
            "press_key",
            json!({ "key": chord.driver_key(), "scope": "desktop" }),
        )
    } else {
        let mut keys: Vec<String> = chord.modifiers.clone();
        keys.push(chord.driver_key().to_string());
        ("hotkey", json!({ "keys": keys, "scope": "desktop" }))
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
fn driver_program() -> String {
    std::env::var(CUA_DRIVER_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "cua-driver".to_string())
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

/// The window a keystroke, wheel event or tree read should target: frontmost, on screen,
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
    app.contains("agentcursoroverlay") || app.contains("cua-driver")
}

/// Looks up one window by its native id.
fn find_window(windows: &[DesktopWindow], window_id: u64) -> Option<&DesktopWindow> {
    windows.iter().find(|window| window.window_id == window_id)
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

    let program = driver_program();
    let mut cmd = Command::new(&program);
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

    let stdout_task = tokio::spawn(read_capped(stdout));
    let stderr_task = tokio::spawn(read_capped(stderr));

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
            let stdout_text = join_reader(stdout_task).await;
            let stderr_text = join_reader(stderr_task).await;
            if !status.success() {
                return Err(ToolError::Execution(format!(
                    "`{tool}` failed ({}): {}",
                    render_status(status.code()),
                    driver_error_message(&stdout_text, &stderr_text)
                )));
            }
            let trimmed = stdout_text.trim();
            if trimmed.is_empty() {
                return Err(ToolError::Execution(format!("`{tool}` produced no output")));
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
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Execution(format!(
                "`{tool}` timed out after {}ms and was killed",
                timeout.as_millis()
            )))
        }
        DriverExit::Cancelled => {
            terminate(&mut child, pid).await;
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Cancelled)
        }
        DriverExit::Failed(reason) => {
            terminate(&mut child, pid).await;
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Execution(format!("`{tool}` failed: {reason}")))
        }
    }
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

/// Waits (briefly) for both reader tasks so no pipe is left dangling.
async fn stop_readers(
    stdout: tokio::task::JoinHandle<String>,
    stderr: tokio::task::JoinHandle<String>,
) {
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = stdout.await;
        let _ = stderr.await;
    })
    .await;
}

/// Reads one stream to EOF, keeping at most [`MAX_DRIVER_OUTPUT_BYTES`].
async fn read_capped<R>(mut reader: R) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut collected: Vec<u8> = Vec::new();
    let mut scratch = vec![0u8; 8192];
    loop {
        match reader.read(&mut scratch).await {
            Ok(0) => break,
            Ok(read) => {
                let remaining = MAX_DRIVER_OUTPUT_BYTES.saturating_sub(collected.len());
                collected.extend_from_slice(&scratch[..read.min(remaining)]);
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&collected).into_owned()
}

/// Joins a reader task with a bounded wait, degrading to an empty string.
async fn join_reader(task: tokio::task::JoinHandle<String>) -> String {
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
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
    Ok(text.to_string())
}

/// Reads the required `keys` argument of `press_key`.
fn parse_press_keys(input: &Value) -> Result<KeyChord, ToolError> {
    let raw = input
        .get("keys")
        .ok_or_else(|| ToolError::InvalidInput("missing required `keys`".to_string()))?;
    let entries = raw
        .as_array()
        .ok_or_else(|| ToolError::InvalidInput("`keys` must be an array of strings".to_string()))?;
    let mut keys = Vec::with_capacity(entries.len());
    for entry in entries {
        let key = entry.as_str().ok_or_else(|| {
            ToolError::InvalidInput("`keys` must contain only strings".to_string())
        })?;
        keys.push(key.to_string());
    }
    parse_key_chord(&keys)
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

/// `(direction, ticks, optional pointer position)` parsed from `scroll` input.
type ScrollInput = (ScrollDirection, u8, Option<(i32, i32)>);

/// Parses `scroll` input into its validated parts.
fn parse_scroll(input: &Value) -> Result<ScrollInput, ToolError> {
    let raw_direction = required_str(input, "direction")?;
    let Some(direction) = ScrollDirection::from_id(raw_direction) else {
        return Err(ToolError::InvalidInput(format!(
            "`direction` must be one of up, down, left, right; got `{raw_direction}`"
        )));
    };
    let ticks = match optional_u64(input, "amount")? {
        None => 3u8,
        Some(0) => {
            return Err(ToolError::InvalidInput(
                "`amount` must be at least 1".to_string(),
            ));
        }
        Some(raw) if raw > u64::from(MAX_SCROLL_TICKS) => {
            return Err(ToolError::InvalidInput(format!(
                "`amount` must be at most {MAX_SCROLL_TICKS}, got {raw}"
            )));
        }
        Some(raw) => raw as u8,
    };
    let pointer = match (optional_u64(input, "x")?, optional_u64(input, "y")?) {
        (None, None) => None,
        (Some(x), Some(y)) => Some((coordinate(x, "x")?, coordinate(y, "y")?)),
        _ => {
            return Err(ToolError::InvalidInput(
                "`x` and `y` must be given together".to_string(),
            ));
        }
    };
    Ok((direction, ticks, pointer))
}

/// Narrows a JSON number to a signed screen coordinate.
fn coordinate(value: u64, key: &str) -> Result<i32, ToolError> {
    i32::try_from(value)
        .map_err(|_| ToolError::InvalidInput(format!("`{key}` is outside the screen range")))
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

/// Enumerates the desktop's top-level windows through the driver.
async fn list_windows(ctx: &ToolContext) -> Result<Vec<DesktopWindow>, ToolError> {
    let reply = run_cua("list_windows", &json!({}), ctx, LIST_WINDOWS_TIMEOUT).await?;
    Ok(parse_windows(&reply))
}

/// Types one line of literal text into whatever window has keyboard focus.
async fn type_literal(text: &str, ctx: &ToolContext) -> Result<(), ToolError> {
    run_cua(
        "type_text",
        &json!({ "scope": "desktop", "text": text, "delivery_mode": "foreground" }),
        ctx,
        INPUT_TOOL_TIMEOUT,
    )
    .await?;
    Ok(())
}

/// Presses one bare key (no modifiers) on the real desktop.
async fn press_literal_key(key: &str, ctx: &ToolContext) -> Result<(), ToolError> {
    run_cua(
        "press_key",
        &json!({ "key": key, "scope": "desktop" }),
        ctx,
        INPUT_TOOL_TIMEOUT,
    )
    .await?;
    Ok(())
}

/// `screenshot` - captures the desktop to a PNG inside the workspace.
pub struct ScreenshotTool;

#[async_trait]
impl Tool for ScreenshotTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCREENSHOT_TOOL_NAME.to_string(),
            description: "Capture the real desktop screen (the primary display, or one window \
                          by `window_id`) to a PNG under .quench/screenshots in the workspace \
                          and report its size. Coordinates are screen pixels with the origin \
                          at the top-left. Backed by the cua desktop driver."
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
            ScreenshotRegion::Full => {
                run_cua(
                    "get_desktop_state",
                    &json!({ "screenshot_out_file": out_file }),
                    ctx,
                    SCREENSHOT_TOOL_TIMEOUT,
                )
                .await?
            }
            ScreenshotRegion::Window(id) => {
                let windows = list_windows(ctx).await?;
                let window = find_window(&windows, id).ok_or_else(|| {
                    ToolError::Execution(format!(
                        "no window with id {id}; capture region \"full\" or call `ui_tree` \
                         to discover the current window ids"
                    ))
                })?;
                run_cua(
                    "get_window_state",
                    &json!({
                        "pid": window.pid,
                        "window_id": window.window_id,
                        "include_accessibility_tree": false,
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
            })),
        })
    }
}

/// `click` - moves the real mouse pointer to a screen pixel and clicks.
pub struct ClickTool;

#[async_trait]
impl Tool for ClickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CLICK_TOOL_NAME.to_string(),
            description: "Move the real mouse pointer to a screen pixel and click. This drives \
                          the actual desktop, so it affects whatever window is under that pixel. \
                          `x`/`y` are screen pixels with the origin at the top-left."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "x": {
                        "type": "integer",
                        "description": "Screen pixel x, origin at the top-left"
                    },
                    "y": {
                        "type": "integer",
                        "description": "Screen pixel y, origin at the top-left"
                    },
                    "button": {
                        "type": "string",
                        "enum": ["left", "right", "middle"],
                        "description": "Mouse button (default left)"
                    },
                    "clicks": {
                        "type": "integer",
                        "description": "Number of clicks, 1-3 (default 1)"
                    }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        required_i32(input, "x")?;
        required_i32(input, "y")?;
        parse_click_button(input)?;
        parse_clicks(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let x = required_i32(&input, "x")?;
        let y = required_i32(&input, "y")?;
        let button = parse_click_button(&input)?;
        let clicks = parse_clicks(&input)?;

        run_cua(
            "click",
            &json!({
                "scope": "desktop",
                "x": x,
                "y": y,
                "button": button.name(),
                "count": clicks,
            }),
            ctx,
            INPUT_TOOL_TIMEOUT,
        )
        .await?;
        tracing::debug!(x, y, button = button.name(), clicks, "click sent");

        Ok(ToolOutput {
            content: format!("clicked {} {clicks}x at ({x}, {y})", button.name()),
            is_error: false,
            metadata: Some(json!({
                "x": x,
                "y": y,
                "button": button.name(),
                "clicks": clicks,
            })),
        })
    }
}

/// `type_text` - types text into the focused window on the real desktop.
pub struct TypeTextTool;

#[async_trait]
impl Tool for TypeTextTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TYPE_TEXT_TOOL_NAME.to_string(),
            description: "Type text into whatever window currently has keyboard focus on the \
                          real desktop (up to 4000 characters, newlines become Enter). This \
                          drives the actual desktop; use `press_key` for shortcuts and special \
                          keys."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "Text to type (1-4000 characters)"
                    }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_type_text(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let text = parse_type_text(&input)?;
        let characters = text.chars().count();

        // The driver inserts text literally, so every line break is an explicit Enter.
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut breaks = 0usize;
        for (index, line) in normalized.split('\n').enumerate() {
            if index > 0 {
                press_literal_key("return", ctx).await?;
                breaks += 1;
            }
            if !line.is_empty() {
                type_literal(line, ctx).await?;
            }
        }
        tracing::debug!(characters, breaks, "text typed");

        Ok(ToolOutput {
            content: format!("typed {characters} characters into the focused window"),
            is_error: false,
            metadata: Some(json!({
                "characters": characters,
                "line_breaks": breaks,
            })),
        })
    }
}

/// `press_key` - presses one key chord on the real desktop.
pub struct PressKeyTool;

#[async_trait]
impl Tool for PressKeyTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PRESS_KEY_TOOL_NAME.to_string(),
            description:
                "Press a key chord on the real desktop, e.g. [\"ctrl\", \"shift\", \"t\"]. \
                          Modifiers: ctrl, shift, alt, win. Keys: enter, tab, escape, space, \
                          backspace, delete, arrows, home, end, pageup, pagedown, f1-f24, single \
                          letters and digits. The chord goes to whatever window has keyboard \
                          focus, which may be this application: a bare escape can cancel the \
                          turn you are in, so prefer clicking the target first."
                    .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "keys": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Chord parts, e.g. [\"ctrl\", \"shift\", \"t\"]"
                    }
                },
                "required": ["keys"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_press_keys(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let chord = parse_press_keys(&input)?;
        let label = chord.label();
        let (tool, args) = chord_invocation(&chord);
        run_cua(tool, &args, ctx, INPUT_TOOL_TIMEOUT).await?;
        tracing::debug!(chord = %label, "key chord sent");

        Ok(ToolOutput {
            content: format!("pressed {label}"),
            is_error: false,
            metadata: Some(json!({
                "keys": chord.modifiers.iter().chain(std::iter::once(&chord.key)).cloned().collect::<Vec<String>>(),
                "chord": label,
            })),
        })
    }
}

/// `scroll` - turns the wheel on the real desktop so the model can reach off-screen UI.
pub struct ScrollTool;

#[async_trait]
impl Tool for ScrollTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCROLL_TOOL_NAME.to_string(),
            description: "Turn the mouse wheel on the real desktop. Pass `x`/`y` to move the \
                          pointer onto the pane that should scroll first; without them the \
                          frontmost window receives the wheel."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "direction": {
                        "type": "string",
                        "enum": ["up", "down", "left", "right"],
                        "description": "Wheel direction."
                    },
                    "amount": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_SCROLL_TICKS,
                        "description": "Wheel ticks to synthesise; defaults to 3."
                    },
                    "x": { "type": "integer", "description": "Optional pointer X, in screen pixels." },
                    "y": { "type": "integer", "description": "Optional pointer Y, in screen pixels." }
                },
                "required": ["direction"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        parse_scroll(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let (direction, ticks, pointer) = parse_scroll(&input)?;
        // Wheel events are dropped by some surfaces in background mode, so both branches ask
        // for foreground delivery; the driver would otherwise answer `background_unavailable`
        // and the model would have no way to recover.
        let args = match pointer {
            Some((x, y)) => json!({
                "scope": "desktop",
                "x": x,
                "y": y,
                "direction": direction.as_str(),
                "amount": ticks,
                "delivery_mode": "foreground",
            }),
            None => {
                // Without a pointer the driver needs an explicit window; use the frontmost one.
                let windows = list_windows(ctx).await?;
                let window = target_window(&windows).ok_or_else(|| {
                    ToolError::Execution(
                        "no on-screen window to scroll; pass `x`/`y` to target a pane".to_string(),
                    )
                })?;
                json!({
                    "pid": window.pid,
                    "direction": direction.as_str(),
                    "amount": ticks,
                    "delivery_mode": "foreground",
                })
            }
        };
        run_cua("scroll", &args, ctx, INPUT_TOOL_TIMEOUT).await?;
        tracing::debug!(direction = direction.as_str(), ticks, "wheel events sent");

        Ok(ToolOutput {
            content: format!("scrolled {} by {ticks} tick(s)", direction.as_str()),
            is_error: false,
            metadata: Some(json!({
                "direction": direction.as_str(),
                "ticks": ticks,
                "x": pointer.map(|(x, _)| x),
                "y": pointer.map(|(_, y)| y),
            })),
        })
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

        let reply = run_cua(
            "get_window_state",
            &json!({
                "pid": target.pid,
                "window_id": target.window_id,
                "tree_format": "markdown",
                "max_elements": nodes,
                "max_depth": depth,
                "timeout_ms": 5000,
                "include_screenshot": false,
            }),
            ctx,
            UI_TREE_TIMEOUT,
        )
        .await?;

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
            description: "List visible desktop windows (id, app name, title, bounds) so you can \
                          focus or inspect a specific window before clicking."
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
        let reply = run_cua("list_windows", &json!({}), ctx, LIST_WINDOWS_TIMEOUT).await?;
        let windows = parse_windows(&reply);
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
                    "- id={} app=`{}` title=`{}` ({}x{})",
                    w.window_id, w.app_name, w.title, w.width, w.height
                )
            })
            .collect();
        Ok(ToolOutput {
            content: lines.join("\n"),
            is_error: false,
            metadata: Some(json!({ "count": filtered.len() })),
        })
    }
}

/// Brings a desktop window to the foreground after validating against [`ComputerUsePolicy`].
pub struct FocusWindowTool;

#[async_trait]
impl Tool for FocusWindowTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: FOCUS_WINDOW_TOOL_NAME.to_string(),
            description: "Bring a specific desktop window to the foreground by window_id or title."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "string", "description": "Window id from `list_windows`." },
                    "title": { "type": "string", "description": "Case-insensitive title substring to focus." }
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
        let wid = optional_str(input, "window_id")?
            .map(str::trim)
            .unwrap_or("");
        let title = optional_str(input, "title")?.map(str::trim).unwrap_or("");
        if wid.is_empty() && title.is_empty() {
            return Err(ToolError::InvalidInput(
                "provide either `window_id` or `title`".to_string(),
            ));
        }
        let policy = ComputerUsePolicy::default();
        if !title.is_empty() {
            policy.check_target("", title)?;
        }
        let label = if !wid.is_empty() { wid } else { title };
        Ok(ToolPreparation::NeedsExecutionApproval {
            summary: format!("Focus desktop window `{label}`"),
            detail: input.clone(),
        })
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let wid = optional_str(&input, "window_id")?
            .map(str::trim)
            .unwrap_or("");
        let title = optional_str(&input, "title")?.map(str::trim).unwrap_or("");
        let target_id = if !wid.is_empty() {
            wid.to_string()
        } else {
            let reply = run_cua("list_windows", &json!({}), ctx, LIST_WINDOWS_TIMEOUT).await?;
            let needle = title.to_ascii_lowercase();
            let windows = parse_windows(&reply);
            let matched = windows
                .into_iter()
                .find(|w| w.title.to_ascii_lowercase().contains(&needle))
                .ok_or_else(|| {
                    ToolError::InvalidInput(format!("no window matching title `{title}`"))
                })?;
            ComputerUsePolicy::default().check_target(&matched.app_name, &matched.title)?;
            matched.window_id.to_string()
        };
        let _ = run_cua(
            "bring_to_front",
            &json!({ "window_id": target_id }),
            ctx,
            INPUT_TOOL_TIMEOUT,
        )
        .await?;
        Ok(ToolOutput {
            content: format!("Focused desktop window `{target_id}`."),
            is_error: false,
            metadata: Some(json!({ "window_id": target_id })),
        })
    }
}

/// Every desktop-control tool, in a stable order.
pub fn computer_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ScreenshotTool),
        Arc::new(ClickTool),
        Arc::new(TypeTextTool),
        Arc::new(PressKeyTool),
        Arc::new(ScrollTool),
        Arc::new(UiTreeTool),
        Arc::new(ListWindowsTool),
        Arc::new(FocusWindowTool),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn empty_text_is_rejected() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        for text in ["", "   ", "\n\t"] {
            let error = TypeTextTool
                .prepare(&json!({ "text": text }), &ctx)
                .await
                .expect_err("empty text must be rejected");
            assert!(
                matches!(error, ToolError::InvalidInput(_)),
                "unexpected error: {error}"
            );
        }
        assert!(matches!(
            TypeTextTool.prepare(&json!({ "text": "hi" }), &ctx).await,
            Ok(ToolPreparation::Ready)
        ));
    }

    #[tokio::test]
    async fn over_long_text_is_rejected() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        let exact = "a".repeat(MAX_TYPE_TEXT_CHARS);
        assert!(
            matches!(
                TypeTextTool.prepare(&json!({ "text": exact }), &ctx).await,
                Ok(ToolPreparation::Ready)
            ),
            "the limit itself must be accepted"
        );
        let too_long = "a".repeat(MAX_TYPE_TEXT_CHARS + 1);
        let error = TypeTextTool
            .prepare(&json!({ "text": too_long }), &ctx)
            .await
            .expect_err("over-long text must be rejected");
        assert!(
            format!("{error}").contains(&MAX_TYPE_TEXT_CHARS.to_string()),
            "the limit must be named: {error}"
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

    #[test]
    fn a_chord_becomes_a_press_or_a_hotkey() {
        let bare = parse_key_chord(&keys(&["ENTER"])).expect("chord");
        let (tool, args) = chord_invocation(&bare);
        assert_eq!(tool, "press_key");
        assert_eq!(args["key"], "return");
        assert_eq!(args["scope"], "desktop");
        assert!(
            args.get("keys").is_none(),
            "a bare key must not be sent as a hotkey"
        );

        let combo = parse_key_chord(&keys(&["shift", "ctrl", "t"])).expect("chord");
        let (tool, args) = chord_invocation(&combo);
        assert_eq!(tool, "hotkey");
        assert_eq!(args["keys"], json!(["ctrl", "shift", "t"]));
        assert_eq!(args["scope"], "desktop");
    }

    #[tokio::test]
    async fn too_many_clicks_are_rejected() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        for clicks in [0, 4, 250] {
            let error = ClickTool
                .prepare(&json!({ "x": 1, "y": 2, "clicks": clicks }), &ctx)
                .await
                .expect_err("out-of-range clicks must be rejected");
            assert!(
                format!("{error}").contains("between 1 and 3"),
                "unexpected error: {error}"
            );
        }
        assert!(matches!(
            ClickTool
                .prepare(&json!({ "x": 1, "y": 2, "clicks": 3 }), &ctx)
                .await,
            Ok(ToolPreparation::Ready)
        ));
    }

    #[tokio::test]
    async fn an_unknown_mouse_button_is_rejected() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        let error = ClickTool
            .prepare(&json!({ "x": 1, "y": 2, "button": "thumb" }), &ctx)
            .await
            .expect_err("unknown button must be rejected");
        assert!(
            format!("{error}").contains("left, right, middle"),
            "unexpected error: {error}"
        );
        assert!(matches!(
            ClickTool
                .prepare(
                    &json!({ "x": 5, "y": 6, "button": "middle", "clicks": 2 }),
                    &ctx
                )
                .await,
            Ok(ToolPreparation::Ready)
        ));
    }

    #[tokio::test]
    async fn a_click_requires_both_coordinates() {
        let (_dir, root) = workspace();
        let ctx = context(&root);
        assert!(ClickTool.prepare(&json!({ "x": 1 }), &ctx).await.is_err());
        assert!(
            ClickTool
                .prepare(&json!({ "x": 1, "y": 2.5 }), &ctx)
                .await
                .is_err()
        );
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

    /// End-to-end smoke test against the real `cua-driver`.
    ///
    /// Ignored by default because it moves the real pointer and types into whatever window
    /// has focus. Run it explicitly with
    /// `cargo test -p quench-tools --lib live_desktop -- --ignored --nocapture`
    /// while a desktop session is available.
    #[tokio::test]
    #[ignore = "drives the real desktop; run explicitly with --ignored"]
    async fn live_desktop_round_trip() {
        let (dir, root) = workspace();
        let ctx = context(&root);

        let screenshot = ScreenshotTool
            .execute(json!({ "region": "full" }), ToolPreparation::Ready, &ctx)
            .await
            .expect("desktop capture");
        let meta = screenshot.metadata.expect("metadata");
        let width = meta["width"].as_u64().expect("width");
        let height = meta["height"].as_u64().expect("height");
        assert!(width > 0 && height > 0, "capture must report its size");
        assert!(meta["bytes"].as_u64().expect("bytes") > 1024);
        let saved = dir.path().join(".quench/screenshots");
        assert!(
            std::fs::read_dir(&saved).expect("screenshots dir").count() >= 1,
            "the PNG must exist on disk"
        );

        // A real window tree, addressed through the frontmost window.
        let tree = UiTreeTool
            .execute(json!({}), ToolPreparation::Ready, &ctx)
            .await
            .expect("accessibility tree");
        assert!(!tree.content.trim().is_empty());

        // Real input synthesis: a no-op chord and a wheel tick are enough to prove the path.
        PressKeyTool
            .execute(json!({ "keys": ["escape"] }), ToolPreparation::Ready, &ctx)
            .await
            .expect("escape key");
        ScrollTool
            .execute(
                json!({ "direction": "down", "amount": 1, "x": 10, "y": 10 }),
                ToolPreparation::Ready,
                &ctx,
            )
            .await
            .expect("wheel tick");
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
                FOCUS_WINDOW_TOOL_NAME.to_string(),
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
            (ScrollDirection::Down, 3, None)
        );
        assert_eq!(
            parse_scroll(&json!({ "direction": "right", "amount": 5, "x": 7, "y": 9 }))
                .expect("explicit"),
            (ScrollDirection::Right, 5, Some((7, 9)))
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
        assert!(policy.check_target("1Password", "Vault").is_err());
        assert!(policy.check_target("Code", "Quench - VS Code").is_ok());
        assert_eq!(policy.logical_to_physical(100.0, 200.0), (150, 300));
        assert_eq!(policy.physical_to_logical(150.0, 300.0), (100.0, 200.0));
    }
}
