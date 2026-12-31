//! Quench terminal shell: full-screen interactive TUI (default on TTY), `--print` one-shot mode,
//! and plain ANSI streaming REPL fallback.

mod manage;
mod render;
mod tui;

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tokio::sync::mpsc;

use quench_core::{
    AgentConfig, AgentEvent, AgentMode, AgentRuntime, AgentState, ApprovalDecision, ENV_API_BASE,
    ENV_API_KEY, ENV_MODEL, FileSessionStore, FileSettingsStore, PermissionMode, ProviderProfile,
    SessionId, SessionStore, SettingsStore, UserCommand,
};
use quench_tools::{OutputStream, WorkspaceRoot};

use crate::render::{BOLD, DIM, RED, RESET, YELLOW};

const HELP: &str = "\
Quench — interactive coding agent TUI & terminal shell

USAGE:
    quench [OPTIONS]
    quench -p <PROMPT> [OPTIONS]
    quench --guide | skills roots | skills list | update [check|download|apply]
    quench prefs keys | prefs get KEY | prefs propose KEY VALUE | prefs models | prefs show

OPTIONS:
    -w, --workspace <DIR>       Workspace root every tool call is sandboxed to (default: cwd)
    -m, --model <MODEL>         Override model name for this run
    -p, --print <PROMPT>        Run one non-interactive turn, print answer, and exit
    -c, --continue              Resume the latest saved session in this workspace
    -r, --resume <SESSION_ID>   Resume a saved session by id
        --mode <MODE>           agent | plan | goal (default from settings)
        --permission <POLICY>   ask | accept-edits | auto (default from settings)
        --max-steps <N>         Tool-loop budget per turn
        --repl, --no-tui        Use the plain ANSI streaming REPL instead of full-screen TUI
    -h, --help                  Print this help
    -V, --version               Print the version

CONFIGURATION:
    Automatically reuses Quench desktop multi-provider settings when available.
    Environment variables override saved values when set:
        QUENCH_API_BASE         OpenAI-compatible base URL
        QUENCH_API_KEY          API key
        QUENCH_MODEL            Model name
        RUST_LOG                Log filter (default: warn)

TUI SHORTCUTS:
    /  commands · @  files · Enter send · Alt+Enter newline · Shift+Tab permission
    Ctrl+O tool output · Ctrl+T thinking · Ctrl+G checklist/agents · Ctrl+C cancel/exit
";

#[derive(Debug, Default)]
struct Args {
    workspace: Option<PathBuf>,
    model: Option<String>,
    print_prompt: Option<String>,
    continue_latest: bool,
    resume: Option<String>,
    mode: Option<AgentMode>,
    permission: Option<PermissionMode>,
    max_steps: Option<usize>,
    no_tui: bool,
    help: bool,
    version: bool,
}

fn parse_mode(value: &str) -> Result<AgentMode> {
    match value.to_ascii_lowercase().as_str() {
        "agent" => Ok(AgentMode::Agent),
        "plan" => Ok(AgentMode::Plan),
        "goal" => Ok(AgentMode::Goal),
        other => Err(anyhow!(
            "unknown `--mode` value `{other}`; expected agent, plan, or goal"
        )),
    }
}

fn parse_permission(value: &str) -> Result<PermissionMode> {
    match value.to_ascii_lowercase().as_str() {
        "ask" => Ok(PermissionMode::Ask),
        "accept-edits" | "edits" => Ok(PermissionMode::AcceptEdits),
        "auto" => Ok(PermissionMode::Auto),
        other => Err(anyhow!(
            "unknown `--permission` value `{other}`; expected ask, accept-edits, or auto"
        )),
    }
}

fn parse_args(argv: impl Iterator<Item = String>) -> Result<Args> {
    let mut args = Args::default();
    let mut argv = argv.peekable();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "-c" | "--continue" => args.continue_latest = true,
            "--no-tui" | "--repl" => args.no_tui = true,
            "-w" | "--workspace" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a directory"))?;
                args.workspace = Some(PathBuf::from(value));
            }
            "-m" | "--model" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a model name"))?;
                args.model = Some(value);
            }
            "-p" | "--print" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a prompt"))?;
                args.print_prompt = Some(value);
            }
            "-r" | "--resume" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a session id"))?;
                args.resume = Some(value);
            }
            "--mode" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects agent|plan|goal"))?;
                args.mode = Some(parse_mode(&value)?);
            }
            "--permission" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects ask|accept-edits|auto"))?;
                args.permission = Some(parse_permission(&value)?);
            }
            "--max-steps" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a positive integer"))?;
                let steps = value
                    .parse::<usize>()
                    .with_context(|| format!("`--max-steps` expects a number, got `{value}`"))?;
                args.max_steps = Some(steps.max(1));
            }
            other if other.starts_with("--workspace=") => {
                args.workspace = Some(PathBuf::from(&other["--workspace=".len()..]));
            }
            other if other.starts_with("--model=") => {
                args.model = Some(other["--model=".len()..].to_string());
            }
            other if other.starts_with("--print=") => {
                args.print_prompt = Some(other["--print=".len()..].to_string());
            }
            other if other.starts_with("--resume=") => {
                args.resume = Some(other["--resume=".len()..].to_string());
            }
            other if other.starts_with("--mode=") => {
                args.mode = Some(parse_mode(&other["--mode=".len()..])?);
            }
            other if other.starts_with("--permission=") => {
                args.permission = Some(parse_permission(&other["--permission=".len()..])?);
            }
            other if other.starts_with("--max-steps=") => {
                let value = &other["--max-steps=".len()..];
                let steps = value
                    .parse::<usize>()
                    .with_context(|| format!("`--max-steps` expects a number, got `{value}`"))?;
                args.max_steps = Some(steps.max(1));
            }
            other => return Err(anyhow!("unknown argument `{other}`; try `--help`")),
        }
    }
    Ok(args)
}

fn build_config(
    workspace: &std::path::Path,
    args: &Args,
    warn_on_web_policy: bool,
) -> (AgentConfig, Vec<ProviderProfile>, Option<String>) {
    let mut profiles = Vec::new();
    let mut language = None;
    let mut config = AgentConfig::from_env_in(workspace);

    if let Ok(store) = FileSettingsStore::default_location() {
        if let Ok(Some(saved)) = store.load_settings() {
            profiles = saved.profiles.clone();
            language = saved.language.clone();
            let mut from_saved = saved.to_agent_config(workspace);
            let (default_mode, default_perm) = saved.new_desktop_session_modes();
            from_saved = from_saved
                .with_agent_mode(default_mode)
                .with_permission_mode(default_perm);
            // Environment variables always override saved desktop values when explicitly set.
            if std::env::var_os(ENV_API_BASE).is_some() {
                from_saved = from_saved.with_api_base(config.api_base.clone());
            }
            if std::env::var_os(ENV_API_KEY).is_some() {
                from_saved = from_saved.with_api_key(config.api_key.clone());
            }
            if std::env::var_os(ENV_MODEL).is_some() {
                from_saved = from_saved.with_model(config.model.clone());
                let win = from_saved.effective_context_window_tokens();
                from_saved.context_window_tokens = win;
                let mut acp = quench_core::acp::AcpConfig::default_for_window(win as usize);
                acp.enabled = saved.is_acp_enabled();
                acp.ccr.enabled = saved.acp_ccr_enabled;
                from_saved = from_saved.with_acp(acp);
            }
            config = from_saved;
        } else if store.apply_cli_web_preferences(&mut config).is_err() {
            for name in ["web_search", "web_fetch"] {
                config
                    .tool_permissions
                    .insert(name.into(), quench_core::ToolPermission::Deny);
            }
            if warn_on_web_policy {
                eprintln!(
                    "Warning: could not read saved web permissions; web tools are disabled for this session."
                );
            }
        }
    }

    if let Some(model) = &args.model {
        config = config.with_model(model.clone());
        let win = config.effective_context_window_tokens();
        config.context_window_tokens = win;
        let prev_enabled = config.acp.enabled;
        let prev_ccr = config.acp.ccr.enabled;
        let mut acp = quench_core::acp::AcpConfig::default_for_window(win as usize);
        acp.enabled = prev_enabled;
        acp.ccr.enabled = prev_ccr;
        config = config.with_acp(acp);
    }
    if let Some(mode) = args.mode {
        config = config.with_agent_mode(mode);
    }
    if let Some(permission) = args.permission {
        config = config.with_permission_mode(permission);
    }
    if let Some(steps) = args.max_steps {
        config = config.with_max_steps(steps);
    }
    (config, profiles, language)
}

async fn run_print_mode(config: AgentConfig, prompt: String) -> Result<()> {
    let (command_tx, mut events, runtime_task) = AgentRuntime::spawn(config)?;
    command_tx
        .send(UserCommand::SendMessage {
            content: prompt,
            images: Vec::new(),
        })
        .context("failed to submit prompt")?;

    let mut had_error = false;
    while let Some(event) = events.recv().await {
        match event {
            AgentEvent::TextDelta { delta, .. } => {
                print!("{delta}");
                flush_stdout();
            }
            AgentEvent::ApprovalPending { request } => {
                let _ = command_tx.send(UserCommand::RespondApproval {
                    call_id: request.call_id,
                    decision: ApprovalDecision::Reject {
                        reason: Some(
                            "non-interactive --print mode cannot prompt for approval; re-run with --permission auto or accept-edits"
                                .to_string(),
                        ),
                    },
                });
            }
            AgentEvent::Error { message, .. } => {
                eprintln!("error: {message}");
                had_error = true;
            }
            AgentEvent::TurnCompleted { .. } | AgentEvent::TurnCancelled { .. } => {
                println!();
                break;
            }
            AgentEvent::StateChanged {
                state: AgentState::Idle,
            } => break,
            _ => {}
        }
    }
    let _ = command_tx.send(UserCommand::Shutdown);
    let _ = tokio::time::timeout(Duration::from_secs(3), runtime_task).await;
    if had_error {
        anyhow::bail!("turn finished with error");
    }
    Ok(())
}

/// Thread-safe append-only file writer used by `tracing` in full-screen TUI mode
/// so log lines never write to `stderr` and corrupt the alternate screen buffer.
#[derive(Clone)]
struct SharedLogFile(Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for SharedLogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut file = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut file = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        file.flush()
    }
}

fn open_tui_log_file() -> Option<SharedLogFile> {
    let dir = quench_core::paths::data_root().ok()?.join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("quench-tui.log"))
        .ok()?;
    Some(SharedLogFile(Arc::new(std::sync::Mutex::new(file))))
}

fn init_tracing(use_tui: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    if use_tui {
        // In full-screen TUI mode, stdout and stderr share the console screen buffer.
        // Never write logs to stderr, or any WARN/ERROR will scroll and garble the frame.
        if let Some(log_file) = open_tui_log_file() {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_ansi(false)
                .with_writer(move || log_file.clone())
                .try_init();
        } else {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_target(false)
                .with_ansi(false)
                .with_writer(std::io::sink)
                .try_init();
        }
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_target(false)
            .with_writer(std::io::stderr)
            .try_init();
    }
}

fn flush_stdout() {
    let _ = std::io::stdout().flush();
}

fn print_prompt() {
    print!("{}", render::prompt());
    flush_stdout();
}

/// Interprets a line typed at the approval prompt.
fn parse_decision(line: &str) -> ApprovalDecision {
    let trimmed = line.trim();
    if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
        return ApprovalDecision::Approve;
    }
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("n") || trimmed.eq_ignore_ascii_case("no")
    {
        return ApprovalDecision::Reject { reason: None };
    }
    ApprovalDecision::Reject {
        reason: Some(trimmed.to_string()),
    }
}

/// What the REPL expects the next stdin line to mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idle,
    Busy,
    Approving,
}

#[tokio::main]
async fn main() -> Result<()> {
    let argv = std::env::args().skip(1).collect::<Vec<_>>();
    if manage::run(&argv)? {
        return Ok(());
    }
    let args = parse_args(argv.into_iter())?;
    if args.help {
        print!("{HELP}");
        return Ok(());
    }
    if args.version {
        println!("quench {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let use_tui = args.print_prompt.is_none() && !args.no_tui && is_tty;
    init_tracing(use_tui);
    let mut relaunch_session_id = None;
    let workspace = match &args.workspace {
        Some(path) => path.clone(),
        None => {
            let cwd = std::env::current_dir().context("cannot read the current directory")?;
            if use_tui
                && args.resume.is_none()
                && !args.continue_latest
                && let Some(relaunch) = tui::consume_relaunch_context(&cwd)
            {
                let _ = std::env::set_current_dir(&relaunch.workspace);
                relaunch_session_id = relaunch
                    .session_id
                    .as_deref()
                    .and_then(|id| SessionId::new(id).ok());
                relaunch.workspace
            } else {
                cwd
            }
        }
    };
    let workspace_root = WorkspaceRoot::new(&workspace).with_context(|| {
        format!(
            "`{}` cannot be used as a workspace root",
            workspace.display()
        )
    })?;

    let (config, profiles, language) = build_config(workspace_root.root(), &args, !use_tui);

    if let Some(prompt) = args.print_prompt {
        return run_print_mode(config, prompt).await;
    }

    if use_tui {
        let resume_session_id = match args.resume.as_deref() {
            Some(id) => Some(SessionId::new(id).context("invalid `--resume` session id")?),
            None => relaunch_session_id,
        };
        let session_store = FileSessionStore::default_location()
            .ok()
            .map(|s| Arc::new(s) as Arc<dyn SessionStore>);
        return tui::run(tui::TuiLaunchOptions {
            workspace: workspace_root.root().to_path_buf(),
            config,
            profiles,
            language,
            session_store,
            resume_session_id,
            continue_latest: args.continue_latest,
            explicit_mode: args.mode.is_some(),
            explicit_permission: args.permission.is_some(),
            explicit_model: args.model.is_some() || std::env::var_os(ENV_MODEL).is_some(),
        })
        .await;
    }

    let steps_label = match config.effective_step_limit() {
        Some(limit) => limit.to_string(),
        None => "unlimited".to_string(),
    };
    println!(
        "{BOLD}Quench{RESET} {} {DIM}workspace{RESET} {} {DIM}model{RESET} {} {DIM}steps{RESET} {}",
        env!("CARGO_PKG_VERSION"),
        workspace_root.root().display(),
        config.model,
        steps_label,
    );
    println!(
        "{DIM}api base{RESET} {} {DIM}(env: {ENV_API_BASE}, {ENV_API_KEY}, {ENV_MODEL}){RESET}",
        config.api_base
    );
    if config.api_key.trim().is_empty() {
        eprintln!(
            "{YELLOW}warning{RESET}: {ENV_API_KEY} is not set; the first request will fail with a configuration error."
        );
    }

    let (command_tx, mut events, runtime_task) = AgentRuntime::spawn(config.clone())?;

    // Ctrl+C cancels the running turn instead of killing the process.
    let signal_commands = command_tx.clone();
    tokio::spawn(async move {
        loop {
            if tokio::signal::ctrl_c().await.is_err() {
                break;
            }
            if signal_commands
                .send(UserCommand::CancelCurrentTurn)
                .is_err()
            {
                break;
            }
        }
    });

    // Read stdin on a detached OS thread so `/quit` or `/exit` never stalls
    // runtime teardown when the parent keeps the stdin pipe open.
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    let _ = std::thread::Builder::new()
        .name("quench-repl-stdin".to_string())
        .spawn(move || {
            use std::io::BufRead as _;
            let stdin = std::io::stdin();
            let mut reader = std::io::BufReader::new(stdin.lock());
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                        if line_tx.send(trimmed).is_err() {
                            break;
                        }
                    }
                }
            }
        });

    let mut mode = Mode::Idle;
    let mut pending_approval: Option<String> = None;
    print_prompt();

    loop {
        tokio::select! {
            biased;
            event = events.recv() => {
                let Some(event) = event else { break };
                match event {
                    AgentEvent::TextDelta { delta, .. } => {
                        print!("{delta}");
                        flush_stdout();
                    }
                    AgentEvent::ReasoningDelta { .. } => {}
                    AgentEvent::ToolCallRequested { tool_name, arguments, .. } => {
                        println!("\n{DIM}tool{RESET} {BOLD}{tool_name}{RESET} {DIM}{arguments}{RESET}");
                        flush_stdout();
                    }
                    AgentEvent::ApprovalPending { request } => {
                        println!("\n{}", render::render_approval(&request));
                        print!("{YELLOW}approve?{RESET} [y/N] ");
                        flush_stdout();
                        pending_approval = Some(request.call_id);
                        mode = Mode::Approving;
                    }
                    AgentEvent::CommandOutput { stream, chunk, .. } => {
                        match stream {
                            OutputStream::Stdout => print!("{chunk}"),
                            OutputStream::Stderr => print!("{DIM}{chunk}{RESET}"),
                        }
                        flush_stdout();
                    }
                    AgentEvent::ToolCallFinished { tool_name, output, is_error, .. } => {
                        println!(
                            "\n{}",
                            render::render_tool_finished(&tool_name, &output, is_error)
                        );
                        flush_stdout();
                    }
                    AgentEvent::UsageUpdated { prompt_tokens, completion_tokens, .. } => {
                        println!(
                            "{DIM}tokens: prompt {prompt_tokens}, completion {completion_tokens}{RESET}"
                        );
                    }
                    AgentEvent::TurnCompleted { final_text, .. } => {
                        tracing::debug!(chars = final_text.len(), "turn completed");
                        println!();
                        flush_stdout();
                    }
                    AgentEvent::TurnCancelled { .. } => {
                        println!("\n{YELLOW}cancelled{RESET}");
                        flush_stdout();
                    }
                    AgentEvent::Retrying { attempt, max_attempts, delay_ms, reason, .. } => {
                        println!(
                            "{DIM}retrying ({attempt}/{}) in {delay_ms} ms: {reason}{RESET}", max_attempts.saturating_sub(1)
                        );
                        flush_stdout();
                    }
                    AgentEvent::Error { message, .. } => {
                        println!("\n{RED}error{RESET} {message}");
                        flush_stdout();
                    }
                    AgentEvent::ContextCompacted { before_messages, after_messages, .. } => {
                        println!(
                            "{DIM}compacted history: {before_messages} -> {after_messages} messages{RESET}"
                        );
                        flush_stdout();
                    }
                    AgentEvent::ModelInterrupted { .. } => {
                        println!("{DIM}Model step interrupted. Previous tool results are retained; send a follow-up to continue.{RESET}");
                    }
                    AgentEvent::WorkUpdated { .. } | AgentEvent::GenerationPulse { .. } => {}
                    AgentEvent::TodosUpdated { items, .. } => {
                        let done = items
                            .iter()
                            .filter(|item| item.status == quench_core::TodoStatus::Completed)
                            .count();
                        println!("{DIM}todos updated ({done}/{} done){RESET}", items.len());
                        flush_stdout();
                    }
                    AgentEvent::SupplementApplied { .. } => {}
                    AgentEvent::SupplementRejected { reason, .. } => {
                        println!("{DIM}{reason}{RESET}");
                        flush_stdout();
                    }
                    AgentEvent::TurnMetrics { .. } => {}
                    AgentEvent::TurnSnapshotUpdated {
                        files_changed,
                        insertions,
                        deletions,
                        ..
                    } => {
                        println!(
                            "{DIM}snapshot updated ({files_changed} files, +{insertions} -{deletions}){RESET}"
                        );
                        flush_stdout();
                    }
                    AgentEvent::StateChanged { state } => {
                        if state == AgentState::Idle && mode != Mode::Idle {
                            mode = Mode::Idle;
                            pending_approval = None;
                            println!();
                            print_prompt();
                        }
                    }
                }
            }
            line = line_rx.recv() => {
                let Some(line) = line else { break };
                match mode {
                    Mode::Approving => {
                        let decision = parse_decision(&line);
                        if let Some(call_id) = pending_approval.take()
                            && command_tx.send(UserCommand::RespondApproval { call_id, decision }).is_err() {
                                break;
                            }
                        mode = Mode::Busy;
                    }
                    Mode::Idle => {
                        let content = line.trim();
                        if content.is_empty() {
                            print_prompt();
                            continue;
                        }
                        if content == "/quit" || content == "/exit" {
                            break;
                        }
                        if content == "/compact" {
                            if command_tx
                                .send(UserCommand::CompactConversation)
                                .is_err()
                            {
                                break;
                            }
                            println!("{DIM}compacting conversation history...{RESET}");
                            mode = Mode::Busy;
                            continue;
                        }
                        if command_tx
                            .send(UserCommand::SendMessage {
                                content: content.to_string(),
                                images: Vec::new(),
                            })
                            .is_err()
                        {
                            break;
                        }
                        mode = Mode::Busy;
                    }
                    Mode::Busy => {
                        let content = line.trim();
                        if !content.is_empty() {
                            // The runtime queues messages that arrive mid-turn.
                            if command_tx
                                .send(UserCommand::SendMessage {
                                    content: content.to_string(),
                                    images: Vec::new(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    let _ = command_tx.send(UserCommand::Shutdown);
    match tokio::time::timeout(Duration::from_secs(3), runtime_task).await {
        Ok(Ok(Ok(()))) => println!("{DIM}bye{RESET}"),
        Ok(Ok(Err(error))) => eprintln!("{RED}runtime error{RESET} {error}"),
        Ok(Err(error)) => eprintln!("{RED}runtime task failed{RESET} {error}"),
        Err(_) => eprintln!("{YELLOW}runtime did not shut down within 3s{RESET}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_workspace_and_steps() {
        let args = parse_args(
            ["--workspace", "demo", "--max-steps", "3"]
                .into_iter()
                .map(str::to_string),
        )
        .expect("args parse");
        assert_eq!(args.workspace, Some(PathBuf::from("demo")));
        assert_eq!(args.max_steps, Some(3));
    }

    #[test]
    fn parses_equals_form_and_flags() {
        let args = parse_args(
            [
                "--workspace=demo",
                "--max-steps=0",
                "--model=gpt-5",
                "--permission=auto",
                "--mode=plan",
                "-c",
                "--help",
            ]
            .into_iter()
            .map(str::to_string),
        )
        .expect("args parse");
        assert_eq!(args.workspace, Some(PathBuf::from("demo")));
        assert_eq!(args.max_steps, Some(1));
        assert_eq!(args.model.as_deref(), Some("gpt-5"));
        assert_eq!(args.permission, Some(PermissionMode::Auto));
        assert_eq!(args.mode, Some(AgentMode::Plan));
        assert!(args.continue_latest);
        assert!(args.help);
    }

    #[test]
    fn rejects_unknown_argument() {
        let error = parse_args(["--nope"].into_iter().map(str::to_string))
            .expect_err("unknown argument must fail");
        assert!(error.to_string().contains("unknown argument"));
    }

    #[test]
    fn approval_answers_map_to_decisions() {
        assert_eq!(parse_decision("y"), ApprovalDecision::Approve);
        assert_eq!(parse_decision(" YES "), ApprovalDecision::Approve);
        assert_eq!(
            parse_decision(""),
            ApprovalDecision::Reject { reason: None }
        );
        assert_eq!(
            parse_decision("n"),
            ApprovalDecision::Reject { reason: None }
        );
        assert_eq!(
            parse_decision("file is generated"),
            ApprovalDecision::Reject {
                reason: Some("file is generated".to_string())
            }
        );
    }
}
