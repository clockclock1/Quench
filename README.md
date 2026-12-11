<div align="center">

# Quench

**A native Rust desktop coding agent — strictly decoupled, sandboxed, human-in-the-loop, and cancellable end-to-end.**

[![CI](https://github.com/clockclock1/Quench/actions/workflows/ci.yml/badge.svg)](https://github.com/clockclock1/Quench/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20%7C%201.85%2B-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-lightgrey.svg)](#quick-start)

English · [简体中文](README.zh-CN.md)

[Highlights](#highlights) · [Architecture](#architecture) · [Quick Start](#quick-start) · [Built-in Tools](#built-in-tools) · [Evaluation Suite](#evaluation-suite) · [Roadmap](#roadmap)

</div>

---

Quench is a lightweight, native-Rust coding agent engineered around strict separation between core runtime logic, sandboxed workspace tools, and the user interface. Milestone 1 delivers the full headless core, five safety-hardened tools, an interactive terminal shell (`quench-cli`), and a 10-task real-API evaluation harness (`quench-eval`) — laying the foundation for the native GPUI desktop UI in Milestone 2.

---

## Highlights

- **Zero-GUI Decoupled Core** — `quench-core` and `quench-tools` contain zero GUI dependencies and communicate with any frontend (`quench-cli` today, GPUI in Milestone 2) exclusively over lossless, ordered `tokio::sync::mpsc` channels (`UserCommand` ⇄ `AgentEvent`).
- **Two-Phase Human-in-the-Loop Safety** — Mutating tools (`edit_file`, `write_file`) implement a strict `prepare` → `execute` contract: `prepare` computes an in-memory unified diff (`similar`) without touching disk, and `execute` re-verifies the file's `base_sha256` before writing to block TOCTOU races.
- **End-to-End Non-Blocking Cancellation** — `AgentRuntime::run` never blocks on LLM streaming, approval prompts, or child processes. Each turn runs in a background task with its own `CancellationToken`, tearing down SSE streams, pending approvals, and entire process trees (`taskkill /T /F` on Windows, `killpg` on Unix).
- **Canonicalized Workspace Sandbox** — Every filesystem read, write, search, and command `cwd` resolves through `WorkspaceRoot` (`dunce::canonicalize`), blocking `..` traversal, out-of-workspace absolute paths, NUL bytes, and symlink escapes.
- **Windows-Native & Thinking-Model Ready** — `edit_file` matches LF-normalized inputs against CRLF files while preserving original line endings on disk; `run_command` executes UTF-8 PowerShell with lossy byte decoding; `OpenAiCompatibleProvider` streams `delta.content`, incremental `delta.tool_calls`, `delta.reasoning_content`, token `usage`, and retries transient empty steps.
- **Built-in Headless Benchmark (`quench-eval`)** — Evaluates real LLM performance across 10 isolated, pure-`std` Rust tasks with hidden post-run test injection, strict CRLF checks, first-try `edit_file` diagnostics, and JSON + Markdown scorecards.

---

## Architecture

```mermaid
flowchart LR
    UI["quench-cli (M1) / quench-ui GPUI (M2)"]
    Core["quench-core<br/>AgentRuntime · Conversation · LlmProvider"]
    Tools["quench-tools<br/>WorkspaceRoot · ToolRegistry · Built-ins"]
    LLM["OpenAI-Compatible SSE API<br/>OpenAI · DeepSeek · OpenRouter · Local"]
    Eval["quench-eval<br/>Headless Runner · 10 Tasks · Scorecard"]

    UI -- "UserCommand (SendMessage, RespondApproval, CancelCurrentTurn)" --> Core
    Core -- "AgentEvent (TextDelta, ApprovalPending, CommandOutput, UsageUpdated)" --> UI
    Core --> Tools
    Core <-- "SSE Streaming" --> LLM
    Eval --> Core
    Eval --> Tools
```

### Workspace Layout

| Crate | Role | Key Responsibilities |
|---|---|---|
| [`crates/quench-tools`](crates/quench-tools) | Workspace sandbox & tools | `WorkspaceRoot`, two-phase `Tool` trait, `read_file`, `edit_file`, `write_file`, `grep_search`, `run_command` |
| [`crates/quench-core`](crates/quench-core) | Agent runtime & LLM client | Non-blocking `AgentRuntime`, `Conversation` projection, `OpenAiCompatibleProvider` SSE parser, `max_steps` & empty-retry guards |
| [`crates/quench-cli`](crates/quench-cli) | Minimal terminal shell | Streaming output, ANSI-colored diff previews, interactive `[y/n]` approval prompt, `Ctrl+C` turn cancellation |
| [`crates/quench-ui`](crates/quench-ui) | Desktop GUI placeholder | Reserved for Milestone 2 native desktop interface (`GPUI` + `gpui-component`) |
| [`crates/quench-eval`](crates/quench-eval) | End-to-end benchmark runner | Isolated `tempdir` execution, auto-approval, hidden test injection, 0–100 scoring, JSON & Markdown reports |

Dependency topology is strictly acyclic: `quench-cli` / `quench-eval` → `quench-core` → `quench-tools`. See [AGENTS.md](AGENTS.md) for the full architectural invariants.

---

## Quick Start

### Prerequisites

- **Rust 1.85+** (Rust 2024 edition, `cargo` resolver v3)

### Clone & Run Offline Verification

```bash
git clone https://github.com/clockclock1/Quench.git
cd Quench
cargo test --workspace
```

### Configure an OpenAI-Compatible Endpoint

Quench works with OpenAI, DeepSeek, OpenRouter, or any local OpenAI-compatible Chat Completions SSE server:

| Variable | Description | Default |
|---|---|---|
| `QUENCH_API_BASE` | Chat completions base URL | `https://api.openai.com/v1` |
| `QUENCH_API_KEY` | Bearer API key (required before first request) | *(unset)* |
| `QUENCH_MODEL` | Model identifier | `gpt-4o-mini` |
| `RUST_LOG` | `tracing` log filter | `warn` |

### Launch the Interactive CLI

**Windows (PowerShell):**

```powershell
$env:QUENCH_API_BASE = "https://api.deepseek.com/v1"
$env:QUENCH_API_KEY  = "<your-api-key>"
$env:QUENCH_MODEL    = "deepseek-chat"

cargo run -p quench-cli -- --workspace . --max-steps 20
```

**macOS / Linux (Bash/Zsh):**

```bash
export QUENCH_API_BASE="https://api.deepseek.com/v1"
export QUENCH_API_KEY="<your-api-key>"
export QUENCH_MODEL="deepseek-chat"

cargo run -p quench-cli -- --workspace . --max-steps 20
```

**REPL Controls:**
- Type a prompt and press `Enter` to start a turn.
- When a tool requests approval (file diff or command execution), type `y` to approve or `n` (optionally followed by a reason, e.g. `n use read_file first`) to reject.
- Press `Ctrl+C` to cancel an in-flight turn immediately (LLM stream, pending approval, or running command).
- Type `/quit` to exit.

---

## Built-in Tools

| Tool | Approval Gate | Key Safeguards & Behavior |
|---|---|---|
| `read_file` | Ready (no prompt) | Line-range slicing (`start_line` / `end_line`, 1-based); caps output at 500 lines / 64 KiB with explicit truncation marker |
| `edit_file` | `NeedsDiffApproval` | Exact string match (`replace_all` optional); LF-normalized matching that preserves original CRLF/LF on disk; SHA-256 TOCTOU check |
| `write_file` | `NeedsDiffApproval` | Creates new files (and missing parent dirs) or overwrites text files; diffs against empty/prior content before approval |
| `grep_search` | Ready (no prompt) | Backed by `ignore::WalkBuilder` honoring `.gitignore` (`follow_links(false)`); capped at 200 matches / 64 KiB |
| `run_command` | `NeedsExecutionApproval` | PowerShell UTF-8 on Windows / `sh -c` on Unix; lossy UTF-8 decoding; 50 ms / 4 KiB coalesced streaming; 60s default timeout; full process-tree termination |

---

## Evaluation Suite

`quench-eval` benchmarks end-to-end agent reliability across **10 isolated, pure-`std` Rust tasks** under [`evals/tasks/`](evals/tasks) (10 points each, 100 points total):

| Tier | Tasks | Focus |
|---|---|---|
| `bugfix` | `01_bugfix_range_merge`, `02_bugfix_semver_parse` | Single-file logic diagnosis & precise `edit_file` patching |
| `refactor` | `03_refactor_multi_file_sig`, `04_refactor_config_struct` | Cross-file symbol discovery & synchronized multi-file refactoring |
| `new_module` | `05_newmod_ttl_cache`, `06_newmod_ini_parser` | Creating new modules via `write_file`, exports & unit tests |
| `self_heal` | `07_selfheal_compile_errors`, `08_selfheal_failing_suite` | Running `cargo test`, interpreting compiler/test stderr & iterating |
| `edge_cases` | `09_win_crlf_preserve`, `10_win_noisy_logs_truncation` | Strict byte-level CRLF preservation & locating rules past `.gitignore` noise + truncated `>64 KiB` logs |

### Running Evaluations

```powershell
# List all 10 tasks without making API calls
cargo run -p quench-eval -- --list

# Single-task smoke run
cargo run -p quench-eval -- --filter 01_bugfix_range_merge --max-steps 20 --out evals/results/smoke

# Full 10-task benchmark with JSON + Markdown scorecard export
cargo run -p quench-eval -- --max-steps 20 --timeout 180 --out evals/results/full-run
```

---

## Development & Contributing

Before committing any change, run the full workspace verification suite:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Architectural rules, dependency boundaries, and commit conventions are documented in [AGENTS.md](AGENTS.md).

---

## Roadmap

- **Milestone 1 (Complete)** — Workspace architecture, sandboxed two-phase tools, non-blocking `AgentRuntime`, OpenAI-compatible SSE client (`reasoning_content` + tool calls), `quench-cli`, and the 10-task `quench-eval` suite.
- **Milestone 2 (Next)** — Native desktop GUI in `crates/quench-ui` powered by **GPUI + `gpui-component`** (streaming transcript, side-by-side diff review, live command terminal pane, and one-click cancellation).
- **Milestone 3 (Planned)** — Persistent session history, configurable approval policies, and MCP tool integration.

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
