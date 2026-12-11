<div align="center">

# Quench

**A native Rust desktop coding agent — strictly decoupled, sandboxed, human-in-the-loop, persistent, and worktree-isolated.**

[![Release](https://img.shields.io/github/v/release/clockclock1/Quench?include_prereleases)](https://github.com/clockclock1/Quench/releases)
[![CI](https://github.com/clockclock1/Quench/actions/workflows/ci.yml/badge.svg)](https://github.com/clockclock1/Quench/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20%7C%201.85%2B-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-lightgrey.svg)](#quick-start)

English · [简体中文](README.zh-CN.md)

[Highlights](#highlights) · [Architecture](#architecture) · [Quick Start](#quick-start) · [Built-in Tools](#built-in-tools) · [Evaluation Suite](#evaluation-suite) · [Roadmap](#roadmap)

</div>

---

Quench is a native-Rust desktop coding agent engineered around strict separation between core runtime logic, sandboxed workspace tools, and the user interface. Ready for **`v0.1.0`** across **Milestones 1–4**, Quench delivers a non-blocking async kernel with JSONL session persistence, in-app multi-provider settings, resilient SSE retries, context compaction, five safety-hardened tools with Git Worktree isolation & safe base-branch merging, an interactive terminal shell (`quench-cli`), a native **GPUI + `gpui-component`** multi-session desktop workbench (`quench-ui`), a 10-task real-API evaluation harness (`quench-eval`), and automated tag-triggered GitHub Releases.

---

## Highlights

- **Zero-GUI Decoupled Core** — `quench-core` and `quench-tools` contain zero GUI dependencies and communicate with frontends (`quench-cli` and `quench-ui`) exclusively over lossless, ordered `tokio::sync::mpsc` channels (`UserCommand` ⇄ `AgentEvent`).
- **Native GPUI Multi-Session Desktop Workbench (`quench-ui`)** — Collapsible session sidebar (`Running` / `AwaitingApproval` / `Idle` / `Error` status lights, inline rename, delete confirmation), virtualized `MessageScroller` with selectable Markdown & collapsible tool cards, red/green Unified Diff approval dock, `Open in Editor` (`code -g` with OS opener fallback), smart tail-following with a `回到底部` jump button, and IME composition guard on `Enter`.
- **In-App Multi-Provider Settings & Key Safety (`quench-core::settings` + `quench-ui`)** — Persistent `settings.json` (`FileSettingsStore`, atomic write, `0o600` on Unix) with redacted `Debug` formatting, built-in presets (**OpenAI**, **DeepSeek**, **OpenRouter**, **Ollama**), native masked API key field with reveal toggle, custom external editor command, hot profile switching without restart, and cancellable connection testing. Automatically seeds from `QUENCH_API_*` on first desktop launch or opens the onboarding Settings overlay.
- **Concurrent Sessions, Git Worktree Isolation & Safe Base Merge** — `TokioAgentBridge` hosts multiple concurrent `AgentRuntime` instances on a dedicated OS thread (`quench-tokio-runtime`), so switching sessions never interrupts background turns. Git repositories can spawn isolated `quench/<id>` worktrees (`quench-tools::worktree`), review file diffs, and merge back via **Squash** or **Merge Commit** with clean main-checkout validation, automatic `git merge --abort` on conflicts (returning conflicted file lists), optional post-merge cleanup, and a **Copy Git Command** fallback.
- **Resilient Retries & Context Compaction** — `OpenAiCompatibleProvider` applies cancellable exponential backoff + jitter on `408`/`429`/`5xx` and transient network errors (honoring `Retry-After`) while surfacing live retry notices; `compaction` monitors prompt token budgets (`ctx XX%`), automatically or manually summarizes older turns without severing `assistant(tool_calls)` ↔ `tool` pairs, and saves `SessionRecord::Compacted` checkpoints.
- **Pure-Rust JSONL Session Persistence (`FileSessionStore`)** — Incremental per-session `<id>.jsonl` transcripts + atomic `index.json` metadata stored in the platform local data directory (`directories`), restoring session lists, cumulative token usage, UI timelines, and valid LLM `Conversation` history across restarts without C/SQLite dependencies.
- **Two-Phase Human-in-the-Loop Safety & Cancellation** — Mutating tools (`edit_file`, `write_file`) implement `prepare` → `execute` with `base_sha256` TOCTOU protection; each turn holds an independent `CancellationToken` tearing down SSE streams, pending approvals, and entire child process trees (`taskkill /T /F` on Windows, `killpg` on Unix).
- **Windows-Native & Thinking-Model Ready** — `edit_file` matches LF-normalized inputs against CRLF files while preserving original line endings on disk; `run_command` runs UTF-8 PowerShell with lossy byte decoding; `OpenAiCompatibleProvider` streams `delta.content`, incremental `delta.tool_calls`, `delta.reasoning_content`, token `usage`, and retries transient empty steps.
- **Built-in Headless Benchmark (`quench-eval`) & Release CI** — 10 isolated pure-`std` Rust benchmark tasks with JSON/Markdown scorecards, plus tag-triggered (`v*`) GitHub Releases building `quench` and `quench-ui` for Windows and Linux.

---

## Architecture

```mermaid
flowchart LR
    UI["quench-ui (GPUI Desktop) / quench-cli (Terminal)"]
    Bridge["TokioAgentBridge (quench-tokio-runtime OS Thread)"]
    Core["quench-core<br/>AgentRuntime · FileSessionStore · Worktree Facade · LlmProvider"]
    Tools["quench-tools<br/>WorkspaceRoot · ToolRegistry · Built-ins · Git Worktree"]
    LLM["OpenAI-Compatible SSE API<br/>OpenAI · DeepSeek · OpenRouter · Local"]
    Eval["quench-eval<br/>Headless Runner · 10 Tasks · Scorecard"]

    UI -- "BridgeCommand" --> Bridge
    Bridge -- "BridgeEvent" --> UI
    Bridge -- "UserCommand ⇄ AgentEvent" --> Core
    Core --> Tools
    Core <-- "SSE Streaming" --> LLM
    Eval --> Core
    Eval --> Tools
```

### Workspace Layout

| Crate | Role | Key Responsibilities |
|---|---|---|
| [`crates/quench-tools`](crates/quench-tools) | Workspace sandbox, tools & worktrees | `WorkspaceRoot`, two-phase `Tool` trait, `read_file`, `edit_file`, `write_file`, `grep_search`, `run_command`, `worktree` |
| [`crates/quench-core`](crates/quench-core) | Agent runtime, sessions & LLM client | Non-blocking `AgentRuntime`, `FileSessionStore` (JSONL), `FileSettingsStore`, `compaction`, `worktree` facade, `OpenAiCompatibleProvider` (SSE + retries) |
| [`crates/quench-cli`](crates/quench-cli) | Minimal terminal shell | Streaming output, ANSI-colored diff previews, interactive `[y/n]` approval prompt, `/compact`, `Ctrl+C` turn cancellation |
| [`crates/quench-ui`](crates/quench-ui) | Native GPUI desktop workbench | Multi-session `TokioAgentBridge`, GPUI-free `WorkbenchState` reducer, `sidebar`, `top_bar` (ctx gauge + Settings), `timeline`, `approval`, `composer` (retry banner), `settings` & `worktree_panel` |
| [`crates/quench-eval`](crates/quench-eval) | End-to-end benchmark runner | Isolated `tempdir` execution, auto-approval, hidden test injection, 0–100 scoring, JSON & Markdown reports |

Dependency topology is strictly acyclic:
- `quench-cli` / `quench-eval` → `quench-core` → `quench-tools`
- `quench-ui` → `quench-core` → `quench-tools` (`quench-ui` never depends directly on `quench-tools`). See [AGENTS.md](AGENTS.md).

---

## Quick Start

### Prerequisites

- **Rust 1.85+** (Rust 2024 edition, `cargo` resolver v3)
- **Git** (optional; required only for Git Worktree isolation — non-Git folders gracefully disable worktree creation)
- **Linux GPUI builds only**: `pkg-config`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libxcb-shape0-dev`, `libxcb-xfixes0-dev`, `libxcb-render0-dev`, `libfontconfig1-dev`, `libwayland-dev`, `libvulkan-dev`, `libasound2-dev`, `libssl-dev`, `libclang-dev`

### Option A: Download Prebuilt `v0.1.0` Binaries

Prebuilt archives containing `quench` (CLI) and `quench-ui` (Desktop GUI) for **Windows (`x86_64`)** and **Linux (`x86_64`)** are published on [GitHub Releases](https://github.com/clockclock1/Quench/releases):

- Download `quench-v0.1.0-windows-x86_64.zip` (or `quench-v0.1.0-linux-x86_64.tar.gz`) and extract it;
- Launch `quench-ui` directly — on first launch without `QUENCH_API_*` environment variables, Quench automatically opens the **Settings** onboarding overlay so you can pick a preset (OpenAI, DeepSeek, OpenRouter, Ollama), enter your API key, and click **Test Connection**.

### Option B: Build from Source & Verify Offline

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

### Launch the Desktop App (`quench-ui`) or CLI (`quench-cli`)

**Windows (PowerShell):**

```powershell
$env:QUENCH_API_BASE = "https://api.deepseek.com/v1"
$env:QUENCH_API_KEY  = "<your-api-key>"
$env:QUENCH_MODEL    = "deepseek-chat"

# Native GPUI desktop workbench
cargo run -p quench-ui

# Or minimal terminal shell
cargo run -p quench-cli -- --workspace . --max-steps 20
```

**macOS / Linux (Bash/Zsh):**

```bash
export QUENCH_API_BASE="https://api.deepseek.com/v1"
export QUENCH_API_KEY="<your-api-key>"
export QUENCH_MODEL="deepseek-chat"

# Native GPUI desktop workbench
cargo run -p quench-ui

# Or minimal terminal shell
cargo run -p quench-cli -- --workspace . --max-steps 20
```

**Desktop & REPL Controls:**
- **Desktop (`quench-ui`)**: Press `Enter` to send (`Shift+Enter` for newline; Chinese/CJK IME composition `Enter` only commits candidates), `Esc` or **Stop** to cancel an in-flight turn or retry backoff, click **⚙ Settings** to manage provider profiles & external editor commands, click the `⎇ <branch>` badge to review Worktree diffs and safely merge back to your base branch, click **Compact** to summarize long history, and click **Open in Editor** on Diff/tool cards.
- **CLI (`quench-cli`)**: Type a prompt and press `Enter`, type `/compact` to summarize context, type `y` or `n <reason>` for approval prompts, press `Ctrl+C` to cancel, or `/quit` to exit.

---

## Built-in Tools

| Tool | Approval Gate | Key Safeguards & Behavior |
|---|---|---|
| `read_file` | Ready (no prompt) | Line-range slicing (`start_line` / `end_line`, 1-based); caps output at 500 lines / 64 KiB with explicit truncation marker |
| `edit_file` | `NeedsDiffApproval` | Exact string match (`replace_all` optional); LF-normalized matching preserving original CRLF/LF on disk; SHA-256 TOCTOU check |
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

## Development, CI & Releases

Before committing any change, run the full workspace verification suite:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p quench-ui
```

Pushing a version tag (e.g. `git tag v0.1.0 && git push origin v0.1.0`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml), building release archives of `quench` and `quench-ui` for Windows (`x86_64`) and Linux (`x86_64`) and publishing them to GitHub Releases.

Architectural rules, dependency boundaries, and commit conventions are documented in [AGENTS.md](AGENTS.md).

---

## Roadmap

- [x] **Milestone 1 (Complete)** — Workspace architecture, sandboxed two-phase tools, non-blocking `AgentRuntime`, OpenAI-compatible SSE client (`reasoning_content` + tool calls), `quench-cli`, and the 10-task `quench-eval` suite.
- [x] **Milestone 2 (Complete)** — Native desktop GUI in `crates/quench-ui` powered by **GPUI + `gpui-component`** (`top_bar`, virtualized `timeline` with selectable Markdown & collapsible tool cards, red/green `approval` dock, multiline `composer`, and `Esc` / Stop cancellation).
- [x] **Milestone 3 (Complete)** — Pure-Rust JSONL `FileSessionStore` persistence & restart recovery, `git worktree` task isolation, concurrent multi-session `TokioAgentBridge`, collapsible session sidebar, `Open in Editor`, smart tail-follow scrolling, IME composition guard, and tag-triggered release CI.
- [x] **Milestone 4 (Complete — `v0.1.0`)** — In-app multi-provider `FileSettingsStore` with key masking & hot switching, safe Worktree merge back to base branch (`Squash` / `MergeCommit` + conflict abort), cancellable LLM HTTP retry with `Retry-After`, auto & manual context compaction checkpoints, and `CHANGELOG.md`.

See [CHANGELOG.md](CHANGELOG.md) for the full `v0.1.0` release notes.

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
