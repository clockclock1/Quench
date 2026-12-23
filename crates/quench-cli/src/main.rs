//! Quench terminal shell: streaming REPL, ANSI diffs, `[y/n]` approvals and `Ctrl+C` cancellation.

mod manage;
mod render;

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use quench_core::{
    AgentConfig, AgentEvent, AgentRuntime, AgentState, ApprovalDecision, ENV_API_BASE, ENV_API_KEY,
    ENV_MODEL, UserCommand,
};
use quench_tools::{OutputStream, WorkspaceRoot};

use crate::render::{BOLD, DIM, RED, RESET, YELLOW};

const HELP: &str = "\
Quench — a minimal terminal coding agent (Milestone 1)

USAGE:
    quench [--workspace <DIR>] [--max-steps <N>]
    quench --guide | skills roots | skills list
    quench prefs keys | prefs get KEY | prefs propose KEY VALUE | prefs models | prefs show

OPTIONS:
    -w, --workspace <DIR>   Workspace root every tool call is sandboxed to (default: cwd)
        --max-steps <N>     Tool-loop budget per turn (default: 20)
    -h, --help              Print this help
    -V, --version           Print the version

ENVIRONMENT:
    QUENCH_API_BASE         OpenAI-compatible base URL (default: https://api.openai.com/v1)
    QUENCH_API_KEY          API key (required before the first request)
    QUENCH_MODEL            Model name (default: gpt-4o-mini)
    RUST_LOG                Log filter (default: warn)

REPL:
    Type a message and press Enter. Tool calls that touch disk or run commands ask for
    approval: `y` approves, `n` (or anything else) rejects — extra text becomes the rejection
    reason. `Ctrl+C` cancels the running turn, `/quit` exits.
";

#[derive(Debug, Default)]
struct Args {
    workspace: Option<PathBuf>,
    max_steps: Option<usize>,
    help: bool,
    version: bool,
}

fn parse_args(argv: impl Iterator<Item = String>) -> Result<Args> {
    let mut args = Args::default();
    let mut argv = argv.peekable();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "-h" | "--help" => args.help = true,
            "-V" | "--version" => args.version = true,
            "-w" | "--workspace" => {
                let value = argv
                    .next()
                    .ok_or_else(|| anyhow!("`{arg}` expects a directory"))?;
                args.workspace = Some(PathBuf::from(value));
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

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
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
    init_tracing();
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

    let workspace = match args.workspace {
        Some(path) => path,
        None => std::env::current_dir().context("cannot read the current directory")?,
    };
    let mut config = AgentConfig::from_env_in(&workspace);
    if quench_core::FileSettingsStore::default_location()
        .and_then(|store| store.apply_cli_web_preferences(&mut config))
        .is_err()
    {
        // Do not treat unreadable/corrupt saved policy as network consent.
        for name in ["web_search", "web_fetch"] {
            config
                .tool_permissions
                .insert(name.into(), quench_core::ToolPermission::Deny);
        }
        eprintln!(
            "Warning: could not read saved web permissions; web tools are disabled for this session."
        );
    }
    if let Some(steps) = args.max_steps {
        config = config.with_max_steps(steps);
    }
    let workspace_root = WorkspaceRoot::new(&config.workspace).with_context(|| {
        format!(
            "`{}` cannot be used as a workspace root",
            config.workspace.display()
        )
    })?;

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

    // stdin is pumped by a task so the REPL never blocks while events stream in.
    let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line_tx.send(line).is_err() {
                break;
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
                    AgentEvent::PlanArtifactSaved { display, truncated, .. } => {
                        let suffix = if truncated { " (truncated)" } else { "" };
                        println!("{DIM}plan saved to {display}{suffix}{RESET}");
                        flush_stdout();
                    }
                    AgentEvent::ModelInterrupted { .. } => {
                        println!("{DIM}Model step interrupted. Previous tool results are retained; send a follow-up to continue.{RESET}");
                    }
                    AgentEvent::WorkUpdated { .. } => {}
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
                        if let Some(call_id) = pending_approval.take() {
                            if command_tx.send(UserCommand::RespondApproval { call_id, decision }).is_err() {
                                break;
                            }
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
            ["--workspace=demo", "--max-steps=0", "--help"]
                .into_iter()
                .map(str::to_string),
        )
        .expect("args parse");
        assert_eq!(args.workspace, Some(PathBuf::from("demo")));
        assert_eq!(args.max_steps, Some(1));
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
