# Changelog

All notable changes to **Quench** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-11

First `v0.1.0` desktop & CLI release covering Milestones 1–4.

### Added

- **Core Agent Runtime & Sandboxed Tools (Milestone 1)**
  - `quench-tools`: Canonicalized `WorkspaceRoot` path sandbox, two-phase `Tool` trait (`prepare` -> `DiffPreview` + `StagedWrite` -> SHA-256 TOCTOU `execute`), `read_file`, `edit_file` (LF-normalized matching preserving CRLF/LF on disk), `write_file`, `grep_search` (`.gitignore`-aware via `ignore`), and `run_command` (UTF-8 PowerShell on Windows / `sh -c` on Unix, coalesced output streaming, full process-tree termination on timeout/cancel).
  - `quench-core`: Non-blocking `AgentRuntime` driving turns via `tokio::select!`, independent per-turn `CancellationToken`, lossless `UserCommand` / `AgentEvent` channels, and `OpenAiCompatibleProvider` SSE client supporting incremental `tool_calls`, `delta.reasoning_content`, and token `UsageUpdated`.
  - `quench-cli`: Minimal terminal REPL with streaming tokens, ANSI diff previews, interactive `[y/n <reason>]` approvals, `Ctrl+C` turn cancellation, and `/compact` support.
  - `quench-eval`: 10-task pure-`std` Rust end-to-end benchmark suite (`01_bugfix_*` through `10_win_noisy_logs_truncation`) with isolated `tempdir` execution, hidden test checks, and JSON/Markdown scorecards.

- **Native GPUI Desktop Workbench (Milestone 2)**
  - `quench-ui` built on `gpui-kit` (`0.11.0`) with a dedicated OS-thread Tokio runtime (`TokioAgentBridge`) and a 100% GPUI-free `state` reducer:
    - Top bar with workspace switcher, active model, runtime status light, and token usage;
    - Virtualized `MessageScroller` conversation timeline with selectable Markdown and collapsible tool-call cards;
    - Human-in-the-loop red/green Unified Diff & command approval dock with optional rejection reason;
    - Multiline `Textarea` composer (`Enter` sends, `Shift+Enter` inserts newline, `Esc` / **Stop** cancels in-flight turns).

- **Session Persistence, Multi-Session Concurrency & Git Worktrees (Milestone 3)**
  - Pure-Rust JSONL `FileSessionStore` (`<id>.jsonl` transcripts + atomic `index.json` in OS local data dir) restoring session history, cumulative tokens, UI timelines, and `Conversation` state across restarts.
  - Concurrent multi-session `TokioAgentBridge` keeping background turns alive when switching sessions.
  - Collapsible session sidebar (live status badges, worktree branch chips, inline rename, dirty-worktree delete confirmation).
  - Isolated Git Worktree creation (`quench/<id>`), diff summaries, `Open in Editor` (`code -g` with OS opener fallback), smart tail-following with `回到底部`, and IME composition `Enter` protection.
  - Cross-platform GitHub Release workflow (`.github/workflows/release.yml`) for `windows-x86_64` and `linux-x86_64`.

- **Daily-Use & `v0.1.0` Release Sprint (Milestone 4)**
  - **In-App Settings & Multi-Provider Persistence**: `SettingsStore` / `FileSettingsStore` (`settings.json` with atomic write and `0o600` Unix permissions), `QUENCH_API_*` first-run seeding, redacted `Debug` output (`mask_api_key`), hot profile switching via `UserCommand::UpdateConfig`, cancellable connection probe, and a GPUI Settings overlay featuring presets (OpenAI, DeepSeek, OpenRouter, Ollama), native masked API key input with reveal toggle, and configurable external editor command.
  - **Safe Worktree Merge Back to Base**: `merge_worktree_to_base` (`Squash` / `MergeCommit`) enforcing `quench/` branch prefix and clean main checkout checks, optional worktree auto-commit, guaranteed `git merge --abort` + cleanup on conflict returning conflict file lists, optional post-merge cleanup, UI merge panel with two-step confirmation, and `manual_merge_command` clipboard fallback.
  - **Resilient LLM Request Retry**: Exponential backoff + jitter (default up to 3 retries) for `408`/`429`/`5xx` and transient network failures, honoring capped `Retry-After` headers, skipping retries on `400`/`401`/`403`/`404`/`422`, zero-delay `CancellationToken` cancellation, and `AgentEvent::Retrying` status indicators.
  - **Context Budget & Conversation Compaction**: Prompt-token + incremental character budget tracking, `UserCommand::CompactConversation`, automatic pre-turn compaction above `context_window_tokens * auto_compact_ratio`, `assistant(tool_calls)` <-> `tool` pairing safety, `SessionRecord::Compacted` JSONL checkpoints, `top_bar` context gauge + `Compact` trigger, and collapsible timeline divider cards.
