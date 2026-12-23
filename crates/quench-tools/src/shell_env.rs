//! Host OS, shell, and developer CLI tool auto-detection plus zero-popup command builders.
//!
//! Probing runs once per process (cached in a [`OnceLock`]) using direct `PATH` resolution and
//! short-timeout version queries with `CREATE_NO_WINDOW` on Windows, so no console window ever
//! flashes and missing tools incur zero process spawns.

use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::process::Command as TokioCommand;

/// Win32 `CREATE_NO_WINDOW` process creation flag — suppresses visible console popups when
/// spawning `powershell.exe`, `pwsh.exe`, `cmd.exe`, `git.exe`, or `taskkill.exe` from a GUI app.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// PowerShell UTF-8 output preamble required on Windows (`AGENTS.md` §5).
#[cfg(windows)]
pub const PS_UTF8_PREFIX: &str = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
     $OutputEncoding = [Console]::OutputEncoding; ";

/// Appended to every Windows PowerShell command so the shell reports the native program's real
/// exit status even when stderr contains progress text (e.g. `cargo test`).
#[cfg(windows)]
pub const PS_EXIT_CODE_EPILOGUE: &str =
    "; if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE } elseif ($?) { exit 0 } else { exit 1 }";

const PROBE_TIMEOUT: Duration = Duration::from_millis(2_000);

static HOST_ENV_CACHE: OnceLock<HostEnvironment> = OnceLock::new();

/// Applies `CREATE_NO_WINDOW` on Windows so a Tokio subprocess never flashes a console window.
pub fn hide_console_window(cmd: &mut TokioCommand) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Applies `CREATE_NO_WINDOW` on Windows so a blocking `std::process::Command` never flashes a
/// console window.
pub fn hide_std_console_window(cmd: &mut StdCommand) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Operating system family detected on the local host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOs {
    /// Microsoft Windows.
    Windows,
    /// Apple macOS.
    MacOs,
    /// Linux.
    Linux,
    /// Other Unix / platform.
    Other,
}

impl HostOs {
    /// Returns the OS compiled into the current binary.
    pub fn current() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            Self::Other
        }
    }

    /// Human-readable OS label.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Other => std::env::consts::OS,
        }
    }
}

/// Supported local shell families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    /// Cross-platform PowerShell 7+ (`pwsh`).
    PowerShellCore,
    /// Windows built-in PowerShell 5.1 (`powershell.exe`).
    WindowsPowerShell,
    /// Windows Command Prompt (`cmd.exe`).
    Cmd,
    /// Git for Windows Bash (`bash.exe`).
    GitBash,
    /// Windows Subsystem for Linux (`wsl.exe`).
    Wsl,
    /// Z shell (`zsh`).
    Zsh,
    /// GNU Bash (`bash`).
    Bash,
    /// Friendly Interactive Shell (`fish`).
    Fish,
    /// POSIX `/bin/sh`.
    Sh,
}

impl ShellKind {
    /// Canonical stable identifier used in `run_command.shell`, terminal tabs, and settings.
    pub fn id(self) -> &'static str {
        match self {
            Self::PowerShellCore => "pwsh",
            Self::WindowsPowerShell => "powershell",
            Self::Cmd => "cmd",
            Self::GitBash => "git-bash",
            Self::Wsl => "wsl",
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Sh => "sh",
        }
    }

    /// Compact UI badge name.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::PowerShellCore => "PowerShell 7",
            Self::WindowsPowerShell => "PowerShell 5.1",
            Self::Cmd => "CMD",
            Self::GitBash => "Git Bash",
            Self::Wsl => "WSL",
            Self::Zsh => "zsh",
            Self::Bash => "bash",
            Self::Fish => "fish",
            Self::Sh => "sh",
        }
    }

    /// Whether this shell is a PowerShell variant.
    pub fn is_powershell(self) -> bool {
        matches!(self, Self::PowerShellCore | Self::WindowsPowerShell)
    }
}

/// One locally installed shell discovered on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedShell {
    /// Stable identifier (`pwsh`, `powershell`, `cmd`, `git-bash`, `zsh`, `bash`, `fish`, `sh`).
    pub id: String,
    /// Shell family.
    pub kind: ShellKind,
    /// Human-readable name including version when known (e.g. `PowerShell 7.7.1`).
    pub name: String,
    /// Resolved executable path.
    pub program: PathBuf,
    /// Probed version string (e.g. `5.1.19041.5369`, `7.7.1`, `5.9`).
    pub version: Option<String>,
    /// `true` for the default shell used by `run_command` when `shell` is omitted.
    pub is_default_for_tools: bool,
    /// `true` for the recommended default shell when opening a new built-in terminal tab.
    pub is_recommended_interactive: bool,
    /// Whether `&&` / `||` command chaining works natively in this shell.
    pub supports_logical_chaining: bool,
    /// Short syntax note surfaced to the model.
    pub syntax_notes: String,
}

/// One developer CLI tool discovered in `PATH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedTool {
    /// Executable name (e.g. `git`, `cargo`, `node`, `python`, `rg`).
    pub name: String,
    /// First-line version summary when available.
    pub version: Option<String>,
}

/// Probed host operating system, installed shells (with versions), and CLI tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEnvironment {
    /// Host OS family.
    pub os: HostOs,
    /// Human-readable OS + architecture label (e.g. `Windows (x86_64)`).
    pub os_label: String,
    /// CPU architecture (`x86_64`, `aarch64`, etc.).
    pub arch: String,
    /// All detected shells, ordered with the recommended shells first.
    pub shells: Vec<DetectedShell>,
    /// Detected developer CLI tools available in `PATH`.
    pub tools: Vec<DetectedTool>,
}

impl HostEnvironment {
    /// Returns the process-wide cached host environment, probing on first call.
    pub fn detect() -> &'static Self {
        HOST_ENV_CACHE.get_or_init(Self::probe_fresh)
    }

    /// Runs a fresh synchronous probe of the host OS, installed shells, and common dev tools.
    pub fn probe_fresh() -> Self {
        let os = HostOs::current();
        let arch = std::env::consts::ARCH.to_string();
        let os_label = format!("{} ({arch})", os.display_name());

        let (shells, tools) = std::thread::scope(|scope| {
            let shells_handle = scope.spawn(probe_shells);
            let tools_handle = scope.spawn(probe_tools);
            let shells = shells_handle.join().unwrap_or_default();
            let tools = tools_handle.join().unwrap_or_default();
            (shells, tools)
        });

        Self {
            os,
            os_label,
            arch,
            shells,
            tools,
        }
    }

    /// Returns the default shell used by `run_command`.
    pub fn default_tool_shell(&self) -> Option<&DetectedShell> {
        self.shells
            .iter()
            .find(|s| s.is_default_for_tools)
            .or_else(|| self.shells.first())
    }

    /// Returns the recommended default shell for new built-in interactive terminal tabs.
    pub fn default_interactive_shell(&self) -> Option<&DetectedShell> {
        self.shells
            .iter()
            .find(|s| s.is_recommended_interactive)
            .or_else(|| self.default_tool_shell())
    }

    /// Looks up a detected shell by id or common alias (`pwsh`, `ps7`, `powershell`, `ps5`,
    /// `cmd`, `git-bash`, `bash`, `zsh`, `fish`, `sh`, `wsl`).
    pub fn find_shell(&self, query: &str) -> Option<&DetectedShell> {
        let normalized = query.trim().to_ascii_lowercase();
        if normalized.is_empty() || normalized == "auto" || normalized == "default" {
            return self.default_tool_shell();
        }
        let target_kind = match normalized.as_str() {
            "pwsh" | "pwsh.exe" | "ps7" | "powershell7" | "powershell-core" | "powershell_core" => {
                Some(ShellKind::PowerShellCore)
            }
            "powershell" | "powershell.exe" | "ps5" | "ps5.1" | "windows-powershell"
            | "windows_powershell" => Some(ShellKind::WindowsPowerShell),
            "cmd" | "cmd.exe" => Some(ShellKind::Cmd),
            "git-bash" | "git_bash" | "gitbash" => Some(ShellKind::GitBash),
            "wsl" | "wsl.exe" => Some(ShellKind::Wsl),
            "zsh" => Some(ShellKind::Zsh),
            "bash" => {
                if self.os == HostOs::Windows {
                    Some(ShellKind::GitBash)
                } else {
                    Some(ShellKind::Bash)
                }
            }
            "fish" => Some(ShellKind::Fish),
            "sh" => Some(ShellKind::Sh),
            _ => None,
        };
        if let Some(kind) = target_kind {
            return self.shells.iter().find(|s| s.kind == kind);
        }
        self.shells
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&normalized))
    }

    /// Short one-shot command dialect; no environment values, user paths or scripts.
    pub(crate) fn command_dialect(&self, shell: Option<&DetectedShell>) -> String {
        let (kind, bin) = match shell {
            Some(shell) => (
                shell.kind,
                shell
                    .program
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| {
                        n.len() <= 64
                            && n.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    })
                    .unwrap_or(shell.kind.id()),
            ),
            None if self.os == HostOs::Windows => (ShellKind::WindowsPowerShell, "powershell.exe"),
            None => (ShellKind::Sh, "sh"),
        };
        let note = match kind {
            ShellKind::WindowsPowerShell | ShellKind::PowerShellCore => {
                if shell.is_some_and(|s| s.supports_logical_chaining && s.version.is_some()) {
                    "PowerShell: Get-Location; use $env:NAME, not %NAME% or shell export."
                } else {
                    "PowerShell: Get-Location; use $env:NAME. Do not assume &&/||; use if ($?) for conditional chaining."
                }
            }
            ShellKind::Cmd => {
                "cmd /D /S /C: use cd and %NAME%, not PowerShell cmdlets or $env:NAME."
            }
            ShellKind::Fish => "fish -c: use pwd; set variables with set, not POSIX NAME=value.",
            ShellKind::Wsl => {
                "wsl -- sh -c: use POSIX sh syntax and Linux paths, not PowerShell or Bash-only syntax."
            }
            ShellKind::Sh => "sh -c: use pwd and $NAME; avoid Bash-only [[ ... ]] and arrays.",
            ShellKind::GitBash | ShellKind::Bash => {
                "Bash -c: use pwd and $NAME, not PowerShell cmdlets."
            }
            ShellKind::Zsh => "zsh -c: use pwd and $NAME; do not assume Bash-specific behavior.",
        };
        let resolution = if shell.is_some_and(|s| !s.program.is_absolute() && s.version.is_none()) {
            "; executable name only, availability unconfirmed"
        } else {
            ""
        };
        format!("{bin}{resolution} ({note})")
    }

    pub(crate) fn shell_ids(&self) -> String {
        self.shells
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Describe the same interpreter that run_command selects, independently of any terminal tab.
    pub fn render_system_prompt_block(&self) -> String {
        let mut out = format!("[Host Environment & Shell]\n- OS: {}\n", self.os_label);
        let default = self.default_tool_shell();
        if let Some(shell) = default {
            out.push_str(&format!(
                "- Default `run_command` shell when omitted: {} (id `{}`). {}\n",
                shell.name,
                shell.id,
                self.command_dialect(Some(shell))
            ));
        } else {
            out.push_str(&format!("- No shell was detected; omitting `shell` attempts the platform fallback: {}. Availability is unconfirmed.\n", self.command_dialect(None)));
        }
        for shell in &self.shells {
            if default.is_some_and(|d| d.id == shell.id) {
                continue;
            }
            out.push_str(&format!(
                "- Explicit shell `{}`: {}\n",
                shell.id,
                self.command_dialect(Some(shell))
            ));
        }
        out.push_str("- Write the command in the chosen interpreter's syntax. The interactive terminal tab is separate: selecting a tab does not change this tool's default. Set `shell` explicitly for a different listed interpreter; never infer the shell from OS alone.\n");
        if !self.tools.is_empty() {
            let tool_list: Vec<String> = self
                .tools
                .iter()
                .map(|t| match &t.version {
                    Some(ver) => format!("{} ({ver})", t.name),
                    None => t.name.clone(),
                })
                .collect();
            out.push_str(&format!("- Detected CLI tools: {}\n", tool_list.join(", ")));
        }

        out.push_str(
            "- Commands execute inside Quench's built-in hidden terminal engine (no external \
             console window pops up).",
        );
        out
    }
}

/// Parses a dotted numeric version string (e.g. `"5.1.19041.5369"` or `"7.7.1"`) into a
/// comparable `(major, minor, patch, build)` tuple.
pub fn parse_version_tuple(version: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = version
        .trim()
        .split(['.', '-', '+'])
        .filter(|s| !s.is_empty());
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let build = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    Some((major, minor, patch, build))
}

/// Parses the major version number from a PowerShell version string such as `"5.1.19041.5369"` or
/// `"7.7.1"`.
pub fn parse_powershell_major(version: &str) -> Option<u32> {
    parse_version_tuple(version).map(|(major, _, _, _)| major)
}

/// Builds a one-shot [`tokio::process::Command`] for `shell` executing `command` inside `cwd`,
/// always applying `CREATE_NO_WINDOW` on Windows and proper UTF-8 / exit-code handling.
pub fn build_one_shot_command(shell: &DetectedShell, cwd: &Path, command: &str) -> TokioCommand {
    let mut cmd = TokioCommand::new(&shell.program);
    match shell.kind {
        ShellKind::WindowsPowerShell | ShellKind::PowerShellCore => {
            #[cfg(windows)]
            let wrapped = format!("{PS_UTF8_PREFIX}{command}{PS_EXIT_CODE_EPILOGUE}");
            #[cfg(not(windows))]
            let wrapped = command.to_string();
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &wrapped]);
        }
        ShellKind::Cmd => {
            // cmd does not implement C/CRT backslash-quote escaping. /S /C removes
            // exactly the enclosing quote pair; the approved command's interior
            // quotes, spaces and shell operators must be passed through untouched.
            #[cfg(windows)]
            cmd.args(["/D", "/S", "/C"])
                .raw_arg(format!("\"chcp 65001 >nul & {command}\""));
            #[cfg(not(windows))]
            cmd.args(["/D", "/C", &format!("chcp 65001 >nul & {command}")]);
        }
        ShellKind::GitBash | ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish | ShellKind::Sh => {
            cmd.args(["-c", command]);
        }
        ShellKind::Wsl => {
            cmd.args(["--", "sh", "-c", command]);
        }
    }
    cmd.current_dir(cwd);
    hide_console_window(&mut cmd);
    cmd
}

/// Builds a fallback one-shot command when no detected shell matches (preserves `AGENTS.md` §5).
pub fn build_default_one_shot_command(cwd: &Path, command: &str) -> TokioCommand {
    if let Some(shell) = HostEnvironment::detect().default_tool_shell() {
        return build_one_shot_command(shell, cwd, command);
    }
    #[cfg(windows)]
    {
        let mut cmd = TokioCommand::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("{PS_UTF8_PREFIX}{command}{PS_EXIT_CODE_EPILOGUE}"),
        ])
        .current_dir(cwd);
        hide_console_window(&mut cmd);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = TokioCommand::new("sh");
        cmd.args(["-c", command]).current_dir(cwd);
        cmd
    }
}

fn probe_shells() -> Vec<DetectedShell> {
    #[cfg(windows)]
    {
        probe_windows_shells()
    }
    #[cfg(not(windows))]
    {
        probe_unix_shells()
    }
}

#[cfg(windows)]
fn find_pwsh_windows() -> Option<PathBuf> {
    if let Some(p) = find_in_path("pwsh.exe") {
        return Some(p);
    }
    [
        PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        PathBuf::from(r"C:\Program Files\PowerShell\7-preview\pwsh.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

#[cfg(windows)]
fn probe_windows_shells() -> Vec<DetectedShell> {
    let ps5_path =
        find_in_path("powershell.exe").unwrap_or_else(|| PathBuf::from("powershell.exe"));
    let pwsh_path = find_pwsh_windows();
    let cmd_path = std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_in_path("cmd.exe"))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    let git_bash_path = find_git_bash_windows();
    let wsl_path = find_in_path("wsl.exe");

    let (ps5_ver, pwsh_ver, git_bash_ver) = std::thread::scope(|scope| {
        let ps5_h = scope.spawn(|| {
            probe_version_output(
                &ps5_path,
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$PSVersionTable.PSVersion.ToString()",
                ],
            )
        });
        let pwsh_h = scope.spawn(|| {
            pwsh_path.as_ref().and_then(|p| {
                probe_version_output(
                    p,
                    &[
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "$PSVersionTable.PSVersion.ToString()",
                    ],
                )
            })
        });
        let gb_h = scope.spawn(|| {
            git_bash_path.as_ref().and_then(|p| {
                probe_version_output(p, &["--version"]).map(|line| compact_version(&line))
            })
        });
        (
            ps5_h.join().ok().flatten(),
            pwsh_h.join().ok().flatten(),
            gb_h.join().ok().flatten(),
        )
    });

    let pwsh_ver = pwsh_ver.filter(|v| !v.is_empty());
    let ps5_ver = ps5_ver.filter(|v| !v.is_empty());
    let pwsh_tuple = pwsh_ver
        .as_deref()
        .and_then(parse_version_tuple)
        .unwrap_or((7, 0, 0, 0));
    let ps5_tuple = ps5_ver
        .as_deref()
        .and_then(parse_version_tuple)
        .unwrap_or((5, 1, 0, 0));
    // Prefer whichever installed PowerShell has the highest version as the default for BOTH
    // model `run_command` execution and the built-in interactive terminal.
    let pwsh_is_newest = pwsh_path.is_some() && pwsh_tuple >= ps5_tuple;
    let mut shells = Vec::new();

    if let Some(pwsh) = pwsh_path {
        let name = match &pwsh_ver {
            Some(v) => format!("PowerShell {v} (pwsh)"),
            None => "PowerShell (pwsh; version unconfirmed)".to_string(),
        };
        let supports_chain = pwsh_ver
            .as_deref()
            .and_then(parse_version_tuple)
            .is_some_and(|v| v.0 >= 7);
        shells.push(DetectedShell {
            id: ShellKind::PowerShellCore.id().to_string(),
            kind: ShellKind::PowerShellCore,
            name,
            program: pwsh,
            version: pwsh_ver,
            is_default_for_tools: pwsh_is_newest,
            is_recommended_interactive: pwsh_is_newest,
            supports_logical_chaining: supports_chain,
            syntax_notes: if supports_chain {
                "PowerShell 7+; supports && and ||. Use $env:NAME for environment variables."
            } else {
                "PowerShell; do not assume &&/|| support. Use $env:NAME and if ($?) for conditional chaining."
            }.to_string(),
        });
    }

    {
        let major = ps5_tuple.0;
        let name = match &ps5_ver {
            Some(v) => format!("Windows PowerShell {v}"),
            None => "Windows PowerShell (version unconfirmed)".to_string(),
        };
        let supports_chain = major >= 7;
        let syntax_notes = if supports_chain {
            "PowerShell 7+ supports `&&`/`||` chaining; prefer PowerShell cmdlets over POSIX flags."
                .to_string()
        } else {
            format!(
                "{name} (NOT PowerShell 7+/pwsh and NOT bash): NEVER use `&&` or `||` command \
                 chaining (use `;` and check `$LASTEXITCODE` or `$?`); do NOT assume POSIX flags \
                 (`head -n`, `tail -n`, `rm -rf`, `grep`, `cat <<EOF`); note `curl` aliases \
                 `Invoke-WebRequest` (use `curl.exe` if needed)."
            )
        };
        shells.push(DetectedShell {
            id: ShellKind::WindowsPowerShell.id().to_string(),
            kind: ShellKind::WindowsPowerShell,
            name,
            program: ps5_path,
            version: ps5_ver,
            is_default_for_tools: !pwsh_is_newest,
            is_recommended_interactive: !pwsh_is_newest,
            supports_logical_chaining: supports_chain,
            syntax_notes,
        });
    }

    shells.push(DetectedShell {
        id: ShellKind::Cmd.id().to_string(),
        kind: ShellKind::Cmd,
        name: "Command Prompt (cmd.exe)".to_string(),
        program: cmd_path,
        version: None,
        is_default_for_tools: false,
        is_recommended_interactive: false,
        supports_logical_chaining: true,
        syntax_notes:
            "Windows cmd.exe: supports `&&`/`||`, uses `%VAR%` env syntax, `dir`, `copy`, `del`."
                .to_string(),
    });

    if let Some(gb) = git_bash_path {
        let name = match &git_bash_ver {
            Some(v) => format!("Git Bash ({v})"),
            None => "Git Bash".to_string(),
        };
        shells.push(DetectedShell {
            id: ShellKind::GitBash.id().to_string(),
            kind: ShellKind::GitBash,
            name,
            program: gb,
            version: git_bash_ver,
            is_default_for_tools: false,
            is_recommended_interactive: false,
            supports_logical_chaining: true,
            syntax_notes:
                "Git for Windows Bash: supports POSIX syntax, `&&`/`||`, `grep`, `sed`, `awk`."
                    .to_string(),
        });
    }

    if let Some(wsl) = wsl_path {
        shells.push(DetectedShell {
            id: ShellKind::Wsl.id().to_string(),
            kind: ShellKind::Wsl,
            name: "WSL (wsl.exe)".to_string(),
            program: wsl,
            version: None,
            is_default_for_tools: false,
            is_recommended_interactive: false,
            supports_logical_chaining: true,
            syntax_notes: "Linux shell inside Windows Subsystem for Linux.".to_string(),
        });
    }

    shells
}

#[cfg(not(windows))]
fn probe_unix_shells() -> Vec<DetectedShell> {
    let user_shell = std::env::var("SHELL").ok().map(PathBuf::from);
    let preferred_name = user_shell
        .as_ref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let candidates: &[(ShellKind, &str, &[&str], &str)] = &[
        (
            ShellKind::Zsh,
            "zsh",
            &["--version"],
            "Zsh POSIX-compatible shell; supports `&&`/`||` chaining and standard Unix utilities.",
        ),
        (
            ShellKind::Bash,
            "bash",
            &["--version"],
            "GNU Bash; supports `&&`/`||` chaining, arrays, and standard Unix utilities.",
        ),
        (
            ShellKind::Fish,
            "fish",
            &["--version"],
            "Fish shell: uses `set` for variables and `and`/`or` or `&&`/`||`.",
        ),
        (
            ShellKind::PowerShellCore,
            "pwsh",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$PSVersionTable.PSVersion.ToString()",
            ],
            "PowerShell 7+ (`pwsh`) supports `&&`/`||` chaining and PowerShell cmdlets.",
        ),
        (
            ShellKind::Sh,
            "sh",
            &[],
            "POSIX `/bin/sh`: use portable POSIX syntax, `&&`/`||`, avoid bash-only extensions.",
        ),
    ];

    let mut shells = Vec::new();
    for &(kind, bin, ver_args, notes) in candidates {
        let path = if kind == ShellKind::Sh && Path::new("/bin/sh").is_file() {
            Some(PathBuf::from("/bin/sh"))
        } else {
            find_in_path(bin)
        };
        let Some(program) = path else {
            continue;
        };
        let version = if ver_args.is_empty() {
            None
        } else {
            probe_version_output(&program, ver_args).map(|line| compact_version(&line))
        };
        let name = match &version {
            Some(v) => format!("{} {v}", kind.short_label()),
            None => kind.short_label().to_string(),
        };
        shells.push(DetectedShell {
            id: kind.id().to_string(),
            kind,
            name,
            program,
            version,
            is_default_for_tools: kind == ShellKind::Sh,
            is_recommended_interactive: preferred_name == bin,
            supports_logical_chaining: true,
            syntax_notes: notes.to_string(),
        });
    }

    if !shells.iter().any(|s| s.is_recommended_interactive)
        && let Some(first) = shells.first_mut()
    {
        first.is_recommended_interactive = true;
    }
    if !shells.iter().any(|s| s.is_default_for_tools)
        && let Some(first) = shells.first_mut()
    {
        first.is_default_for_tools = true;
    }
    shells
}

fn probe_tools() -> Vec<DetectedTool> {
    let specs: &[(&str, &[&str])] = &[
        ("git", &["--version"]),
        ("rg", &["--version"]),
        ("cargo", &["--version"]),
        ("rustc", &["--version"]),
        ("node", &["--version"]),
        ("npm", &["--version"]),
        ("python", &["--version"]),
        ("python3", &["--version"]),
        ("uv", &["--version"]),
        ("go", &["version"]),
        ("docker", &["--version"]),
        ("gh", &["--version"]),
        ("cmake", &["--version"]),
    ];

    let found: Vec<(&str, PathBuf, &[&str])> = specs
        .iter()
        .filter_map(|&(name, args)| {
            let path = find_in_path(name)?;
            Some((name, path, args))
        })
        .collect();

    std::thread::scope(|scope| {
        let handles: Vec<_> = found
            .into_iter()
            .map(|(name, path, args)| {
                scope.spawn(move || {
                    let version =
                        probe_version_output(&path, args).map(|line| compact_version(&line));
                    DetectedTool {
                        name: name.to_string(),
                        version,
                    }
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    })
}

fn probe_version_output(program: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = StdCommand::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_std_console_window(&mut cmd);

    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first_line = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(first_line.to_string())
}

fn compact_version(raw: &str) -> String {
    let trimmed = raw.trim();
    // Extract a clean version token when present:
    // - "git version 2.45.2.windows.1" -> "2.45.2.windows.1"
    // - "GNU bash, version 5.2.26(1)-release" -> "5.2.26"
    // - "go version go1.26.0 windows/amd64" -> "1.26.0"
    for token in trimmed.split_whitespace() {
        let mut clean = token
            .trim_start_matches("go")
            .trim_start_matches('v')
            .trim_end_matches(',');
        if let Some((before_paren, _)) = clean.split_once('(') {
            clean = before_paren;
        }
        if clean.chars().next().is_some_and(|c| c.is_ascii_digit())
            && clean.contains('.')
            && clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return clean.chars().take(24).collect();
        }
    }
    trimmed.chars().take(36).collect()
}

/// Resolves an executable in `PATH` without spawning `where` or `which`.
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let has_ext = Path::new(name).extension().is_some();
    #[cfg(windows)]
    let exts: Vec<String> = if has_ext {
        vec![String::new()]
    } else {
        vec![".exe".into(), ".cmd".into(), ".bat".into(), String::new()]
    };
    #[cfg(not(windows))]
    let exts: Vec<String> = {
        let _ = has_ext;
        vec![String::new()]
    };

    for dir in std::env::split_paths(&path_var) {
        for ext in &exts {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn find_git_bash_windows() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
    ];
    if let Some(git) = find_in_path("git.exe")
        && let Some(parent) = git.parent().and_then(Path::parent)
    {
        candidates.insert(0, parent.join("bin").join("bash.exe"));
        candidates.insert(1, parent.join("usr").join("bin").join("bash.exe"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_powershell_major_extracts_version() {
        assert_eq!(parse_powershell_major("5.1.19041.5369"), Some(5));
        assert_eq!(parse_powershell_major("7.7.1"), Some(7));
        assert_eq!(parse_powershell_major("invalid"), None);
        assert!(
            parse_version_tuple("7.7.1").unwrap() > parse_version_tuple("5.1.19041.5369").unwrap()
        );
    }

    #[test]
    fn compact_version_extracts_clean_semver() {
        assert_eq!(
            compact_version("git version 2.45.2.windows.1"),
            "2.45.2.windows.1"
        );
        assert_eq!(compact_version("v22.14.0"), "22.14.0");
        assert_eq!(compact_version("rustc 1.86.0 (abc 2025-04-01)"), "1.86.0");
        assert_eq!(
            compact_version("GNU bash, version 5.2.26(1)-release"),
            "5.2.26"
        );
        assert_eq!(
            compact_version("go version go1.26.0 windows/amd64"),
            "1.26.0"
        );
    }

    #[test]
    fn host_environment_detects_os_shells_and_renders_prompt_block() {
        let env = HostEnvironment::detect();
        assert_eq!(env.os, HostOs::current());
        assert!(
            !env.shells.is_empty(),
            "at least one local shell must be detected"
        );
        let default_shell = env.default_tool_shell().expect("default tool shell");
        #[cfg(windows)]
        {
            if env.find_shell("pwsh").is_some() {
                assert_eq!(
                    default_shell.kind,
                    ShellKind::PowerShellCore,
                    "when PowerShell 7+ (`pwsh`) is installed, it must be the default tool shell"
                );
            } else {
                assert_eq!(default_shell.kind, ShellKind::WindowsPowerShell);
            }
            assert!(
                default_shell.version.is_some(),
                "default PowerShell version must be probed"
            );
            assert!(env.find_shell("cmd").is_some());
        }
        let block = env.render_system_prompt_block();
        assert!(block.contains("[Host Environment & Shell]"));
        assert!(block.contains(&default_shell.name));
    }

    #[test]
    fn find_shell_handles_aliases() {
        let env = HostEnvironment {
            os: HostOs::Windows,
            os_label: "Windows (x86_64)".into(),
            arch: "x86_64".into(),
            shells: vec![
                DetectedShell {
                    id: "pwsh".into(),
                    kind: ShellKind::PowerShellCore,
                    name: "PowerShell 7.7.1 (pwsh)".into(),
                    program: PathBuf::from("pwsh.exe"),
                    version: Some("7.7.1".into()),
                    is_default_for_tools: false,
                    is_recommended_interactive: true,
                    supports_logical_chaining: true,
                    syntax_notes: "pwsh 7".into(),
                },
                DetectedShell {
                    id: "powershell".into(),
                    kind: ShellKind::WindowsPowerShell,
                    name: "Windows PowerShell 5.1.19041.5369".into(),
                    program: PathBuf::from("powershell.exe"),
                    version: Some("5.1.19041.5369".into()),
                    is_default_for_tools: true,
                    is_recommended_interactive: false,
                    supports_logical_chaining: false,
                    syntax_notes: "ps 5.1".into(),
                },
                DetectedShell {
                    id: "cmd".into(),
                    kind: ShellKind::Cmd,
                    name: "Command Prompt (cmd.exe)".into(),
                    program: PathBuf::from("cmd.exe"),
                    version: None,
                    is_default_for_tools: false,
                    is_recommended_interactive: false,
                    supports_logical_chaining: true,
                    syntax_notes: "cmd".into(),
                },
            ],
            tools: Vec::new(),
        };
        assert_eq!(
            env.find_shell("ps7").map(|s| s.kind),
            Some(ShellKind::PowerShellCore)
        );
        assert_eq!(
            env.find_shell("ps5.1").map(|s| s.kind),
            Some(ShellKind::WindowsPowerShell)
        );
        assert_eq!(
            env.find_shell("cmd.exe").map(|s| s.kind),
            Some(ShellKind::Cmd)
        );
        assert_eq!(
            env.find_shell("auto").map(|s| s.kind),
            Some(ShellKind::WindowsPowerShell)
        );
    }
}
