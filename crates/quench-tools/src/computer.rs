//! Desktop control tools: `screenshot`, `click`, `type_text` and `press_key`.
//!
//! These tools act on the **real** desktop -they capture the visible screen, move the
//! physical mouse pointer and deliver real keystrokes to whatever window has focus. They
//! exist so the agent can inspect and drive a GUI application that has no CLI.
//!
//! Everything is delegated to PowerShell (Windows Forms / `System.Drawing` for capture,
//! `user32!mouse_event` and `user32!keybd_event` through a two-line `Add-Type` block for
//! input) because this crate must stay free of image and platform crates. On any other
//! platform `execute` fails with [`ToolError::Execution`] and never touches a device.
//!
//! Screenshots land in `.quench/screenshots/<unix_ms>-<suffix>.png` and are resolved
//! through [`WorkspaceRoot::resolve_for_write`], so a capture can never be written outside
//! the sandbox. The PNG is never decoded here: the capture script echoes its own pixel size
//! and file length, and the file itself is re-resolved through the sandbox afterwards.
//!
//! Subprocess discipline is copied from `builtin/run_command.rs`: `kill_on_drop(true)`, a
//! UTF-8 PowerShell preamble, polling for exit so a cancellation token stays responsive,
//! whole-process-tree teardown on cancel or timeout, and lossy UTF-8 decoding of output.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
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

/// Maximum nodes one `ui_tree` call reports.
pub const MAX_UI_TREE_NODES: u32 = 400;

/// Maximum depth one `ui_tree` call descends to.
pub const MAX_UI_TREE_DEPTH: u32 = 12;

/// `MOUSEEVENTF_WHEEL` flag for vertical wheel events.
const MOUSEEVENTF_WHEEL: u32 = 0x0800;

/// `MOUSEEVENTF_HWHEEL` flag for horizontal wheel events.
const MOUSEEVENTF_HWHEEL: u32 = 0x0100;

/// Wheel delta Windows reports for one tick.
const MOUSE_WHEEL_DELTA: i64 = 120;

/// Wall clock allowed for one input-synthesis call (click, typing, key chord).
const INPUT_TOOL_TIMEOUT: Duration = Duration::from_secs(10);

/// Poll interval while waiting for a child process (keeps cancellation responsive).
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Maximum bytes of script output kept per stream.
const MAX_SCRIPT_OUTPUT_BYTES: usize = 8 * 1024;

/// Windows virtual-key code of `VK_LWIN`, the left Windows key.
const VK_LWIN: u8 = 0x5B;

/// `KEYEVENTF_KEYUP` flag for `keybd_event`.
const KEYEVENTF_KEYUP: u32 = 0x0002;

/// Prefix every Windows script runs behind so its output is UTF-8 and errors are fatal.
#[cfg(windows)]
const POWERSHELL_PREFIX: &str = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
     $OutputEncoding = [Console]::OutputEncoding; $ErrorActionPreference = 'Stop'; ";

/// Accepted modifier names, in the canonical order used for scripts and labels.
const MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "win"];

/// Named (non-modifier) keys accepted by [`parse_key_chord`] and their virtual-key codes.
const NAMED_KEYS: [(&str, u8); 14] = [
    ("enter", 0x0D),
    ("tab", 0x09),
    ("escape", 0x1B),
    ("space", 0x20),
    ("backspace", 0x08),
    ("delete", 0x2E),
    ("up", 0x26),
    ("down", 0x28),
    ("left", 0x25),
    ("right", 0x27),
    ("home", 0x24),
    ("end", 0x23),
    ("pageup", 0x21),
    ("pagedown", 0x22),
];

/// Which part of the desktop one capture covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotRegion {
    /// Every monitor, as one virtual screen.
    Full,
    /// A single window, identified by its native handle (`HWND`).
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

    /// Canonical lowercase name, used in messages and metadata.
    const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    /// `(down, up)` `mouse_event` flags for this button.
    const fn flags(self) -> (u32, u32) {
        match self {
            Self::Left => (0x0002, 0x0004),
            Self::Right => (0x0008, 0x0010),
            Self::Middle => (0x0020, 0x0040),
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

    /// The chord as `(modifier virtual-key codes, key virtual-key code)`.
    pub fn virtual_keys(&self) -> Result<(Vec<u8>, u8), ToolError> {
        let mut modifiers = Vec::with_capacity(self.modifiers.len());
        for name in &self.modifiers {
            let code = match name.as_str() {
                "ctrl" => 0x11,
                "shift" => 0x10,
                "alt" => 0x12,
                "win" => VK_LWIN,
                other => {
                    return Err(ToolError::InvalidInput(format!(
                        "unknown modifier `{other}`; accepted modifiers: {}",
                        MODIFIERS.join(", ")
                    )));
                }
            };
            modifiers.push(code);
        }
        let key = virtual_key(&self.key).ok_or_else(|| {
            ToolError::InvalidInput(format!(
                "unknown key `{}`; accepted: {}",
                self.key,
                accepted_keys_message()
            ))
        })?;
        Ok((modifiers, key))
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
        if virtual_key(&token).is_none() {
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

/// Windows virtual-key code for one lowercase key name, or `None` when unsupported.
fn virtual_key(name: &str) -> Option<u8> {
    if let Some((_, code)) = NAMED_KEYS.iter().find(|(known, _)| *known == name) {
        return Some(*code);
    }
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(index) = rest.parse::<u8>() {
            if (1..=24).contains(&index) {
                return Some(0x70 + index - 1);
            }
        }
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_alphabetic() => Some(ch.to_ascii_uppercase() as u8),
        (Some(ch), None) if ch.is_ascii_digit() => Some(ch as u8),
        _ => None,
    }
}

/// Every accepted key and modifier, rendered for an [`ToolError::InvalidInput`] message.
fn accepted_keys_message() -> String {
    let named: Vec<&str> = NAMED_KEYS.iter().map(|(name, _)| *name).collect();
    format!(
        "modifiers {}; keys {}; f1-f24; single letters a-z and digits 0-9",
        MODIFIERS.join(", "),
        named.join(", ")
    )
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

/// Whether this build can reach a desktop at all.
fn ensure_windows(tool: &str) -> Result<(), ToolError> {
    if cfg!(windows) {
        Ok(())
    } else {
        Err(ToolError::Execution(format!(
            "{tool} is only implemented on Windows"
        )))
    }
}

/// Quotes a value as a PowerShell single-quoted literal.
fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Escapes text for `[System.Windows.Forms.SendKeys]::SendWait`.
///
/// `+ ^ % ~ ( ) [ ]` are SendKeys metacharacters, `{`/`}` open and close groups, and
/// newlines/tabs have named forms. Everything else (including non-ASCII text) is sent as a
/// literal character.
fn send_keys_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("{ENTER}");
            }
            '\n' => out.push_str("{ENTER}"),
            '\t' => out.push_str("{TAB}"),
            '+' | '^' | '%' | '~' | '(' | ')' | '[' | ']' => {
                out.push('{');
                out.push(ch);
                out.push('}');
            }
            '{' => out.push_str("{{}"),
            '}' => out.push_str("{}}"),
            other => out.push(other),
        }
    }
    out
}

/// How a script ended, before the child is reaped.
enum ScriptExit {
    /// The child exited with this status.
    Exited(std::process::ExitStatus),
    /// The turn was cancelled through [`ToolContext::cancel`].
    Cancelled,
    /// The wall clock ran out.
    TimedOut,
    /// The child could not be polled.
    Failed(String),
}

/// `Add-Type` interop block exposing `SetCursorPos` and `mouse_event`.
const MOUSE_SIGNATURE: &str = r#"$interop = @'
using System;
using System.Runtime.InteropServices;
public static class QMouse {
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll", SetLastError = true)] public static extern void mouse_event(uint flags, uint dx, uint dy, int data, UIntPtr extra);
}
'@
Add-Type -TypeDefinition $interop
"#;

/// `Add-Type` interop block exposing `keybd_event`.
const KEYBOARD_SIGNATURE: &str = r#"$interop = @'
using System;
using System.Runtime.InteropServices;
public static class QKey {
    [DllImport("user32.dll", SetLastError = true)] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
}
'@
Add-Type -TypeDefinition $interop
"#;

/// `Add-Type` interop block exposing `GetWindowRect`.
const WINDOW_SIGNATURE: &str = r#"$interop = @'
using System;
using System.Runtime.InteropServices;
public static class QWindow {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll", SetLastError = true)] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
}
'@
Add-Type -TypeDefinition $interop
"#;

/// Builds the capture script: it saves the PNG, then echoes `WIDTHxHEIGHT` and the length.
fn screenshot_script(path: &str, region: ScreenshotRegion) -> String {
    let mut script = String::new();
    script.push_str("Add-Type -AssemblyName System.Drawing\n");
    script.push_str("Add-Type -AssemblyName System.Windows.Forms\n");
    match region {
        ScreenshotRegion::Full => {
            script.push_str("$vs = [System.Windows.Forms.SystemInformation]::VirtualScreen\n");
            script.push_str("$x = $vs.X; $y = $vs.Y; $w = $vs.Width; $h = $vs.Height\n");
        }
        ScreenshotRegion::Window(id) => {
            script.push_str(WINDOW_SIGNATURE);
            script.push_str(&format!(
                "$rect = New-Object 'QWindow+RECT'\n\
                 if (-not [QWindow]::GetWindowRect([IntPtr]([int64]{id}), [ref]$rect)) {{ throw 'GetWindowRect failed for window {id}' }}\n\
                 $x = $rect.Left; $y = $rect.Top; $w = $rect.Right - $rect.Left; $h = $rect.Bottom - $rect.Top\n\
                 if ($w -le 0 -or $h -le 0) {{ throw 'window {id} has no visible area' }}\n"
            ));
        }
    }
    script.push_str(&format!("$out = {}\n", ps_literal(path)));
    script.push_str("$bmp = New-Object System.Drawing.Bitmap($w, $h)\n");
    script.push_str("$g = [System.Drawing.Graphics]::FromImage($bmp)\n");
    script.push_str("$size = New-Object System.Drawing.Size($w, $h)\n");
    script.push_str("$g.CopyFromScreen($x, $y, 0, 0, $size)\n");
    script.push_str("$bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)\n");
    script.push_str("$g.Dispose()\n");
    script.push_str("$bmp.Dispose()\n");
    script.push_str("'{0}x{1}' -f $w, $h\n");
    script.push_str("(Get-Item -LiteralPath $out).Length\n");
    script
}

/// Builds the click script: move the pointer to the pixel, then press and release.
fn click_script(x: i32, y: i32, button: ClickButton, clicks: u8) -> String {
    let (down, up) = button.flags();
    let mut script = String::from(MOUSE_SIGNATURE);
    for index in 0..clicks {
        if index > 0 {
            script.push_str("Start-Sleep -Milliseconds 40\n");
        }
        script.push_str(&format!("[QMouse]::SetCursorPos({x}, {y}) | Out-Null\n"));
        script.push_str(&format!(
            "[QMouse]::mouse_event(0x{down:04X}, 0, 0, 0, [UIntPtr]::Zero)\n"
        ));
        script.push_str(&format!(
            "[QMouse]::mouse_event(0x{up:04X}, 0, 0, 0, [UIntPtr]::Zero)\n"
        ));
    }
    script.push_str("'clicked'\n");
    script
}

/// Builds the typing script: one `SendWait` with every metacharacter escaped.
fn type_text_script(text: &str) -> String {
    format!(
        "Add-Type -AssemblyName System.Windows.Forms\n\
         [System.Windows.Forms.SendKeys]::SendWait({})\n\
         'typed'\n",
        ps_literal(&send_keys_escape(text))
    )
}

/// Builds the key-chord script: modifiers down, key down/up, modifiers up in reverse.
fn press_key_script(chord: &KeyChord) -> Result<String, ToolError> {
    let (modifiers, key) = chord.virtual_keys()?;
    let mut script = String::from(KEYBOARD_SIGNATURE);
    for code in &modifiers {
        script.push_str(&format!(
            "[QKey]::keybd_event(0x{code:02X}, 0, 0, [UIntPtr]::Zero)\n"
        ));
        script.push_str("Start-Sleep -Milliseconds 10\n");
    }
    script.push_str(&format!(
        "[QKey]::keybd_event(0x{key:02X}, 0, 0, [UIntPtr]::Zero)\n"
    ));
    script.push_str("Start-Sleep -Milliseconds 20\n");
    script.push_str(&format!(
        "[QKey]::keybd_event(0x{key:02X}, 0, 0x{KEYEVENTF_KEYUP:04X}, [UIntPtr]::Zero)\n"
    ));
    for code in modifiers.iter().rev() {
        script.push_str(&format!(
            "[QKey]::keybd_event(0x{code:02X}, 0, 0x{KEYEVENTF_KEYUP:04X}, [UIntPtr]::Zero)\n"
        ));
    }
    script.push_str("'pressed'\n");
    Ok(script)
}

/// Which way one `scroll` call turns the wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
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
    /// Stable lowercase identifier used in output and metadata.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    /// Parses a model-supplied direction, rejecting anything else.
    pub fn from_id(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    /// `(mouse_event flag, signed per-tick delta)`.
    const fn tick(self) -> (u32, i64) {
        match self {
            Self::Up => (MOUSEEVENTF_WHEEL, MOUSE_WHEEL_DELTA),
            Self::Down => (MOUSEEVENTF_WHEEL, -MOUSE_WHEEL_DELTA),
            Self::Left => (MOUSEEVENTF_HWHEEL, -MOUSE_WHEEL_DELTA),
            Self::Right => (MOUSEEVENTF_HWHEEL, MOUSE_WHEEL_DELTA),
        }
    }
}

/// Builds the wheel script: optional pointer move, then one event per tick.
fn scroll_script(direction: ScrollDirection, ticks: u8, at: Option<(i32, i32)>) -> String {
    let (flag, delta) = direction.tick();
    let mut script = String::from(MOUSE_SIGNATURE);
    if let Some((x, y)) = at {
        script.push_str(&format!("[QMouse]::SetCursorPos({x}, {y}) | Out-Null\n"));
        script.push_str("Start-Sleep -Milliseconds 30\n");
    }
    for _ in 0..ticks {
        script.push_str(&format!(
            "[QMouse]::mouse_event(0x{flag:04X}, 0, 0, {delta}, [UIntPtr]::Zero)\n"
        ));
        script.push_str("Start-Sleep -Milliseconds 25\n");
    }
    script.push_str("'scrolled'\n");
    script
}

/// `Add-Type` interop block exposing `GetForegroundWindow`.
const FOCUS_SIGNATURE: &str = r#"$interop = @'
using System;
using System.Runtime.InteropServices;
public static class QFocus {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
'@
Add-Type -TypeDefinition $interop
"#;

/// Bounded depth-first UI Automation walk, appended after the budget variables.
const UI_TREE_WALK: &str = r#"$script:count = 0
$script:sb = New-Object System.Text.StringBuilder
function Walk($node, $depth) {
    if ($script:count -ge $maxNodes) { return }
    if ($depth -gt $maxDepth) { return }
    $script:count = $script:count + 1
    $name = ''
    $type = 'Unknown'
    $auto = ''
    $flags = ''
    try { $name = ([string]$node.Current.Name) -replace '\s+', ' ' } catch { }
    try { $type = ([string]$node.Current.ControlType.ProgrammaticName) -replace '^ControlType\.', '' } catch { }
    try { $auto = [string]$node.Current.AutomationId } catch { }
    try { if ($node.Current.IsPassword) { $flags = $flags + ' [password]' } } catch { }
    try { if (-not $node.Current.IsEnabled) { $flags = $flags + ' [disabled]' } } catch { }
    $line = ('  ' * $depth) + $type + ' "' + $name + '"'
    if ($auto) { $line = $line + ' #' + $auto }
    $line = $line + $flags
    [void]$script:sb.AppendLine($line)
    try { $child = $walker.GetFirstChild($node) } catch { $child = $null }
    while ($child -ne $null) {
        Walk $child ($depth + 1)
        if ($script:count -ge $maxNodes) { return }
        try { $next = $walker.GetNextSibling($child) } catch { $next = $null }
        $child = $next
    }
}
"#;

/// Builds the accessibility-tree script for one window (or the foreground one).
fn ui_tree_script(window: Option<u64>, max_nodes: u32, max_depth: u32) -> String {
    let mut script = String::new();
    script.push_str("Add-Type -AssemblyName UIAutomationClient\n");
    script.push_str("Add-Type -AssemblyName UIAutomationTypes\n");
    script.push_str(FOCUS_SIGNATURE);
    match window {
        Some(id) => script.push_str(&format!("$hwnd = [IntPtr]([int64]{id})\n")),
        None => script.push_str("$hwnd = [QFocus]::GetForegroundWindow()\n"),
    }
    script.push_str("if ($hwnd -eq [IntPtr]::Zero) { throw 'no foreground window to describe' }\n");
    script.push_str("$rootEl = [System.Windows.Automation.AutomationElement]::FromHandle($hwnd)\n");
    script.push_str("$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker\n");
    script.push_str(&format!("$maxNodes = {max_nodes}\n"));
    script.push_str(&format!("$maxDepth = {max_depth}\n"));
    script.push_str(UI_TREE_WALK);
    script.push_str("Walk $rootEl 0\n");
    script.push_str("$script:sb.ToString()\n");
    script
}

/// Wraps `script` in the platform shell.
fn build_shell(script: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell.exe");
        cmd.arg("-NoProfile")
            .arg("-NonInteractive")
            .arg("-Command")
            .arg(format!("{POWERSHELL_PREFIX}{script}"));
        cmd
    }
    #[cfg(not(windows))]
    {
        // Unreachable in practice: every caller is gated behind `ensure_windows`, which
        // refuses on other platforms. Kept so the module stays cross-platform compilable.
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    }
}

/// Runs one script, honouring cancellation and a wall-clock deadline.
async fn run_script(
    script: &str,
    ctx: &ToolContext,
    timeout: Duration,
    tool: &str,
) -> Result<String, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }

    let mut cmd = build_shell(script);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|error| ToolError::Execution(format!("failed to start `{tool}`: {error}")))?;
    let pid = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ToolError::Execution("child stdout pipe unavailable".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ToolError::Execution("child stderr pipe unavailable".to_string()))?;
    let stdout_task = tokio::spawn(read_capped(stdout));
    let stderr_task = tokio::spawn(read_capped(stderr));

    let outcome = tokio::select! {
        _ = ctx.cancel.cancelled() => ScriptExit::Cancelled,
        outcome = wait_for_exit(&mut child, timeout) => outcome,
    };

    match outcome {
        ScriptExit::Exited(status) => {
            let stdout_text = join_reader(stdout_task).await;
            let stderr_text = join_reader(stderr_task).await;
            if !status.success() {
                return Err(ToolError::Execution(format!(
                    "`{tool}` failed ({}): {}",
                    render_status(status.code()),
                    stderr_text.trim()
                )));
            }
            Ok(stdout_text)
        }
        ScriptExit::TimedOut => {
            terminate(&mut child, pid).await;
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Execution(format!(
                "`{tool}` timed out after {}ms and was killed",
                timeout.as_millis()
            )))
        }
        ScriptExit::Cancelled => {
            terminate(&mut child, pid).await;
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Cancelled)
        }
        ScriptExit::Failed(reason) => {
            terminate(&mut child, pid).await;
            stop_readers(stdout_task, stderr_task).await;
            Err(ToolError::Execution(format!("`{tool}` failed: {reason}")))
        }
    }
}

/// Polls `child` until it exits, the deadline passes, or polling fails.
async fn wait_for_exit(child: &mut Child, timeout: Duration) -> ScriptExit {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return ScriptExit::Exited(status),
            Ok(None) => {}
            Err(error) => return ScriptExit::Failed(format!("cannot poll the child: {error}")),
        }
        if started.elapsed() >= timeout {
            return ScriptExit::TimedOut;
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

/// Reads one stream to EOF, keeping at most [`MAX_SCRIPT_OUTPUT_BYTES`].
async fn read_capped<R>(mut reader: R) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut collected: Vec<u8> = Vec::new();
    let mut scratch = vec![0u8; 4096];
    loop {
        match reader.read(&mut scratch).await {
            Ok(0) => break,
            Ok(read) => {
                let remaining = MAX_SCRIPT_OUTPUT_BYTES.saturating_sub(collected.len());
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

/// Reads the `WIDTHxHEIGHT` line and the file length echoed by the capture script.
fn parse_capture_report(stdout: &str) -> Option<(u32, u32, u64)> {
    let mut dimensions = None;
    let mut bytes = None;
    for line in stdout.lines() {
        let line = line.trim();
        if let Some((width, height)) = line.split_once('x') {
            if let (Ok(width), Ok(height)) = (width.parse::<u32>(), height.parse::<u32>()) {
                dimensions = Some((width, height));
            }
            continue;
        }
        if let Ok(length) = line.parse::<u64>() {
            bytes = Some(length);
        }
    }
    match (dimensions, bytes) {
        (Some((width, height)), Some(bytes)) if width > 0 && height > 0 && bytes > 0 => {
            Some((width, height, bytes))
        }
        _ => None,
    }
}

/// `screenshot` -captures the desktop to a PNG inside the workspace.
pub struct ScreenshotTool;

#[async_trait]
impl Tool for ScreenshotTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCREENSHOT_TOOL_NAME.to_string(),
            description: "Capture the real desktop screen (every monitor, or one window by \
                          `window_id`) to a PNG under .quench/screenshots in the workspace and \
                          report its size. Coordinates are screen pixels with the origin at the \
                          top-left. Windows only."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "region": {
                        "type": "string",
                        "enum": ["full", "window"],
                        "description": "`full` for every monitor (default), `window` for a single window"
                    },
                    "window_id": {
                        "type": "integer",
                        "description": "Native window handle (HWND) to capture when `region` is `window`"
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
        ensure_windows(SCREENSHOT_TOOL_NAME)?;
        let region = parse_region(&input)?;
        let suffix = match region {
            ScreenshotRegion::Full => "full".to_string(),
            ScreenshotRegion::Window(id) => format!("window-{id}"),
        };
        let path = screenshot_path(&ctx.workspace, unix_millis(), &suffix)?;
        let display_path = ctx.workspace.display_path(&path);

        let script = screenshot_script(&path.to_string_lossy(), region);
        let stdout =
            run_script(&script, ctx, SCREENSHOT_TOOL_TIMEOUT, SCREENSHOT_TOOL_NAME).await?;
        let (width, height, bytes) = parse_capture_report(&stdout).ok_or_else(|| {
            ToolError::Execution(format!(
                "screenshot produced no image report: {}",
                stdout.trim()
            ))
        })?;
        // Prove the file landed where the sandbox allowed before reporting it.
        let saved = ctx.workspace.resolve_existing(&path)?;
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

/// `click` -moves the real mouse pointer to a screen pixel and clicks.
pub struct ClickTool;

#[async_trait]
impl Tool for ClickTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CLICK_TOOL_NAME.to_string(),
            description: "Move the real mouse pointer to a screen pixel and click. This drives \
                          the actual desktop, so it affects whatever window is under that pixel. \
                          `x`/`y` are screen pixels with the origin at the top-left. Windows only."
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
        ensure_windows(CLICK_TOOL_NAME)?;
        let x = required_i32(&input, "x")?;
        let y = required_i32(&input, "y")?;
        let button = parse_click_button(&input)?;
        let clicks = parse_clicks(&input)?;

        let script = click_script(x, y, button, clicks);
        let stdout = run_script(&script, ctx, INPUT_TOOL_TIMEOUT, CLICK_TOOL_NAME).await?;
        if !stdout.contains("clicked") {
            return Err(ToolError::Execution(format!(
                "`click` produced no confirmation: {}",
                stdout.trim()
            )));
        }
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

/// `type_text` -types text into the focused window on the real desktop.
pub struct TypeTextTool;

#[async_trait]
impl Tool for TypeTextTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TYPE_TEXT_TOOL_NAME.to_string(),
            description: "Type text into whatever window currently has keyboard focus on the \
                          real desktop (up to 4000 characters, newlines become Enter). This \
                          drives the actual desktop; use `press_key` for shortcuts and special \
                          keys. Windows only."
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
        ensure_windows(TYPE_TEXT_TOOL_NAME)?;
        let text = parse_type_text(&input)?;
        let characters = text.chars().count();

        let script = type_text_script(&text);
        let stdout = run_script(&script, ctx, INPUT_TOOL_TIMEOUT, TYPE_TEXT_TOOL_NAME).await?;
        if !stdout.contains("typed") {
            return Err(ToolError::Execution(format!(
                "`type_text` produced no confirmation: {}",
                stdout.trim()
            )));
        }
        tracing::debug!(characters, "text typed");

        Ok(ToolOutput {
            content: format!("typed {characters} characters into the focused window"),
            is_error: false,
            metadata: Some(json!({ "characters": characters })),
        })
    }
}

/// `press_key` -presses one key chord on the real desktop.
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
                          letters and digits. Windows only."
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
        ensure_windows(PRESS_KEY_TOOL_NAME)?;
        let chord = parse_press_keys(&input)?;
        let label = chord.label();

        let script = press_key_script(&chord)?;
        let stdout = run_script(&script, ctx, INPUT_TOOL_TIMEOUT, PRESS_KEY_TOOL_NAME).await?;
        if !stdout.contains("pressed") {
            return Err(ToolError::Execution(format!(
                "`press_key` produced no confirmation: {}",
                stdout.trim()
            )));
        }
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

/// Parses `ui_tree` input into `(window handle, node budget, depth budget)`.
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

/// `scroll` -turns the wheel on the real desktop so the model can reach off-screen UI.
pub struct ScrollTool;

#[async_trait]
impl Tool for ScrollTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SCROLL_TOOL_NAME.to_string(),
            description:
                "Turn the mouse wheel on the real desktop. Pass `x`/`y` to move the pointer \
                          onto the pane that should scroll first. Windows only."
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
        ensure_windows(SCROLL_TOOL_NAME)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        ensure_windows(SCROLL_TOOL_NAME)?;
        let (direction, ticks, pointer) = parse_scroll(&input)?;
        let script = scroll_script(direction, ticks, pointer);
        let stdout = run_script(&script, ctx, INPUT_TOOL_TIMEOUT, SCROLL_TOOL_NAME).await?;
        if !stdout.contains("scrolled") {
            return Err(ToolError::Execution(format!(
                "`scroll` produced no confirmation: {}",
                stdout.trim()
            )));
        }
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
            description: "Describe the windows accessibility tree (UI Automation control view) as \
                          indented `ControlType \"Name\" #AutomationId` lines. Defaults to the \
                          foreground window; pass `window` (HWND) for a specific one. Use it \
                          before `click` when pixel targets are ambiguous. Output is capped at \
                          8 KiB. Windows only."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "window": {
                        "type": "integer",
                        "description": "Optional HWND; defaults to the foreground window."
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
        ensure_windows(UI_TREE_TOOL_NAME)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        ensure_windows(UI_TREE_TOOL_NAME)?;
        let (window, nodes, depth) = parse_ui_tree(&input)?;
        let script = ui_tree_script(window, nodes, depth);
        let stdout = run_script(&script, ctx, UI_TREE_TIMEOUT, UI_TREE_TOOL_NAME).await?;
        let tree = stdout.trim_end();
        if tree.trim().is_empty() {
            return Err(ToolError::Execution(
                "`ui_tree` returned no accessibility nodes; the window may be \
                 unelevated-invisible or use a custom-drawn surface"
                    .to_string(),
            ));
        }
        let reported = tree.lines().count();
        Ok(ToolOutput {
            content: tree.to_string(),
            is_error: false,
            metadata: Some(json!({
                "window": window,
                "lines": reported,
                "max_nodes": nodes,
                "max_depth": depth,
            })),
        })
    }
}

/// Every desktop-control tool, in a stable order: screenshot, click, type, press.
pub fn computer_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ScreenshotTool),
        Arc::new(ClickTool),
        Arc::new(TypeTextTool),
        Arc::new(PressKeyTool),
        Arc::new(ScrollTool),
        Arc::new(UiTreeTool),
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
        let (modifiers, key) = chord.virtual_keys().expect("codes");
        assert_eq!(modifiers, vec![0x11, 0x10]);
        assert_eq!(key, 0x54);

        let function = parse_key_chord(&keys(&["f24"])).expect("f24");
        assert_eq!(function.virtual_keys().expect("codes").1, 0x87);
        let digit = parse_key_chord(&keys(&["7"])).expect("digit");
        assert_eq!(digit.virtual_keys().expect("codes").1, 0x37);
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
    fn send_keys_metacharacters_are_escaped() {
        assert_eq!(send_keys_escape("a+b"), "a{+}b");
        assert_eq!(send_keys_escape("{x}"), "{{}x{}}");
        assert_eq!(send_keys_escape("a\r\nb\nc"), "a{ENTER}b{ENTER}c");
        assert_eq!(send_keys_escape("\t"), "{TAB}");
        assert_eq!(send_keys_escape("plain text"), "plain text");
    }

    #[test]
    fn the_capture_script_saves_png_and_reports_its_size() {
        let script = screenshot_script(
            "C:/ws/.quench/screenshots/1-full.png",
            ScreenshotRegion::Full,
        );
        assert!(script.contains("Add-Type -AssemblyName System.Drawing"));
        assert!(script.contains("CopyFromScreen"));
        assert!(script.contains("[System.Drawing.Imaging.ImageFormat]::Png"));
        assert!(script.contains("$out = 'C:/ws/.quench/screenshots/1-full.png'"));
        assert!(script.contains("(Get-Item -LiteralPath $out).Length"));
    }

    #[test]
    fn a_click_script_moves_the_pointer_to_the_pixel() {
        let script = click_script(-12, 34, ClickButton::Right, 2);
        assert!(script.contains("[QMouse]::SetCursorPos(-12, 34)"));
        assert!(script.contains("0x0008"));
        assert!(script.contains("0x0010"));
        assert_eq!(
            script.matches("[QMouse]::SetCursorPos(").count(),
            2,
            "one pointer move per click"
        );
    }

    #[test]
    fn a_key_chord_script_presses_and_releases_every_key() {
        let chord = parse_key_chord(&keys(&["ctrl", "t"])).expect("chord");
        let script = press_key_script(&chord).expect("script");
        assert!(script.contains("keybd_event(0x11, 0, 0, [UIntPtr]::Zero)"));
        assert!(script.contains("keybd_event(0x54, 0, 0, [UIntPtr]::Zero)"));
        assert!(script.contains("keybd_event(0x54, 0, 0x0002, [UIntPtr]::Zero)"));
        assert!(script.contains("keybd_event(0x11, 0, 0x0002, [UIntPtr]::Zero)"));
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
            ]
        );
        for tool in &tools {
            assert!(
                !tool.spec().description.is_empty(),
                "{} needs a description",
                tool.spec().name
            );
        }
    }

    #[test]
    fn a_capture_report_parses_only_complete_lines() {
        assert_eq!(
            parse_capture_report("1920x1080\n4096\n"),
            Some((1920, 1080, 4096))
        );
        assert_eq!(parse_capture_report(""), None);
        assert_eq!(parse_capture_report("1920x1080\n"), None);
    }

    #[test]
    fn scroll_directions_map_to_signed_wheel_deltas() {
        assert_eq!(ScrollDirection::Up.tick(), (MOUSEEVENTF_WHEEL, 120));
        assert_eq!(ScrollDirection::Down.tick(), (MOUSEEVENTF_WHEEL, -120));
        assert_eq!(ScrollDirection::Left.tick(), (MOUSEEVENTF_HWHEEL, -120));
        assert_eq!(ScrollDirection::Right.tick(), (MOUSEEVENTF_HWHEEL, 120));
        assert_eq!(
            ScrollDirection::from_id(" DoWn "),
            Some(ScrollDirection::Down)
        );
        assert_eq!(ScrollDirection::from_id("sideways"), None);
    }

    #[test]
    fn scroll_input_is_validated_before_any_script_runs() {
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
    fn a_scroll_script_moves_the_pointer_then_turns_the_wheel() {
        let script = scroll_script(ScrollDirection::Down, 2, Some((40, 50)));
        assert!(script.contains("[QMouse]::SetCursorPos(40, 50)"));
        assert_eq!(script.matches("mouse_event(0x0800").count(), 2);
        assert_eq!(script.matches(", -120,").count(), 2);
        assert!(script.trim_end().ends_with("'scrolled'"));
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
    fn a_ui_tree_script_uses_the_requested_window_and_budgets() {
        let script = ui_tree_script(Some(4321), 20, 4);
        assert!(script.contains("$hwnd = [IntPtr]([int64]4321)"));
        assert!(script.contains("$maxNodes = 20"));
        assert!(script.contains("$maxDepth = 4"));
        assert!(script.contains("TreeWalker]::ControlViewWalker"));
        assert!(script.contains("Walk $rootEl 0"));
        let foreground = ui_tree_script(None, MAX_UI_TREE_NODES, MAX_UI_TREE_DEPTH);
        assert!(foreground.contains("[QFocus]::GetForegroundWindow()"));
    }
}
