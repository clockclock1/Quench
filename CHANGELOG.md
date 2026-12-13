# Changelog

All notable changes to **Quench** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Embedded browser panel** — the right drawer gains a third tab that hosts a real Microsoft WebView2 view inside the workbench. `quench_core::browser` owns the GUI-free contract (address normalization with a `javascript:`/`data:`/`file:` deny list, a back/forward history with browser semantics, and point-to-physical-pixel geometry conversion, 10 tests). `crates/quench-ui/src/browser_host.rs` runs the host on its own COM STA thread with a Win32 message pump, embeds a `STATIC` child window, and drives `ICoreWebView2Controller` through `webview2-com` — no `wry`, no CEF, no new heavy dependency. The panel follows the drawer's visibility and is released together with its `msedgewebview2.exe` children. Non-Windows builds fall back to a stub that reports the feature as unsupported.
- **Workspace file hits in the command palette** — `Ctrl+K` now lists up to eight matching workspace files above conversations. `quench_core::filesearch` walks the tree with a bounded depth and node budget, skips build and VCS directories, and scores a basename hit above a path-only hit. The walk is rooted at the *active session's* workspace, so the files it offers are exactly the ones the drawer preview can resolve — an isolated worktree no longer lists files it cannot open.
- **Theme renderer command** — `render.renderer` in `theme.json` is an argv template (`{path}` / `{line}`) that `quench_tools::render` resolves for markdown and HTML-family files, letting a local `pandoc`-style toolchain render the fonts and HTML that GPUI's own preview cannot.
- **Sessions grouped by repository** — the sidebar buckets its list by `primary_workspace`, so every worktree of one repository sits under a single heading instead of each worktree claiming its own. The pinned band keeps one flat heading; recents gain a per-repository heading below it. Within a group the existing newest-first, workers-under-parent order is preserved, and groups themselves are ordered by their most recent session.
- **Second LLM protocol**: native Anthropic Messages provider (`AnthropicProvider`, `AnthropicStreamParser`) selected through `ProviderKind` and a single `llm::provider_for` constructor.
- **Model capability catalog** (`models.rs`): 28 known models, `context_window_or` may only narrow the configured window, plus vision/reasoning gates.
- **MCP over HTTP/SSE** (`McpHttpServer`, `McpConnection`) alongside stdio, with `Mcp-Session-Id` reuse, per-server headers, and the same isolated error surface.
- **Plugin contributions beyond skills**: markdown modes (`PluginMode`, `ModeSource::Plugin`) and MCP servers (`MAX_MCP_SERVERS_PER_PLUGIN`), merged by the bridge with user settings always winning.
- **Per-tool permissions** (`ToolPermission::{Allow, Ask, Deny}`) enforced in `AgentRuntime`, and a configurable subagent nesting depth (`max_subagent_depth`, default 2, clamped to 1–4).
- **Computer use moved to the cua desktop driver**: the same six tools (`screenshot`, `click`, `type_text`, `press_key`, `scroll`, `ui_tree`) now run through [`trycua/cua`](https://github.com/trycua/cua) instead of an in-crate Win32 / UI Automation implementation, so desktop control is cross-platform and the crate carries no platform or image code.
- **Nine interface locales** in `quench-ui`: En, ZhCn, ZhTw, Ja, Ko, De, Es, Fr, PtBr — 233 keys, checked exhaustively at compile time.
- **Settings rows** for tool permissions, subagent depth, and provider protocol.
- **Plan artifact panel** (`views/plans_panel.rs`): lists `.quench/plans`, previews the raw markdown, and can reopen a plan into the composer or execute it as a fresh session — all file access stays on the runtime thread behind `WorkspaceRoot`.
- **Session import entry** in the sidebar: file picker → `import_transcript` → refreshed session list.
- Release artifacts for macOS arm64 / x86_64 and a `SHA256SUMS.txt` manifest.
- **Worktree registry** — `.quench/worktrees.json` (schema 1, atomically rewritten) records every
  `quench/` worktree with its branch, base branch and creation time; the bridge registers on session
  creation and unregisters on delete and on a cleaned-up merge, and `prune_missing` drops entries whose
  directory disappeared. Registry failures never block a session.
- **Orphan worktree recovery** — after a restart the sidebar lists the `worktrees.json` entries that no
  session owns any more. *Recover* rebuilds a session on the existing checkout (and re-registers it),
  *Clean* deletes the checkout, its registry record and its `quench/` branch, and a checkout with uncommitted
  changes needs a second, forced confirmation before it is discarded.
- **Project overview document** — `docs/PROJECT_OVERVIEW.zh-CN.md`, a Chinese end-to-end walkthrough of
  the system prompt verbatim, tool contracts, runtime state machine, approval model, JSONL persistence,
  worktree isolation, desktop threading model, and the i18n design.
- **Computer-use tools (opt-in)** — `crates/quench-tools/src/computer.rs` provides the sandboxed desktop
  tools (`screenshot`, `click`, `type_text`, `press_key`, `scroll`, `ui_tree`), each delegating to a
  short-lived `cua-driver call <tool>` subprocess with JSON on stdin, and a capture directory under
  `.quench/screenshots` resolved through `resolve_for_write`. `AgentConfig::computer_use` (default
  **off**) gates registration in `spawn_session` — and is inherited by sub-agents — while the
  **Tools** settings tab toggles `AppSettings::computer_use`.
- **Read-only file preview in the work panel** — `quench-tools` gains `WorkspacePreview`
  (`Text` / `Image` / `Binary`) and `read_workspace_preview`, validated through `resolve_existing`
  and capped at 192 KiB of text / 8 MiB of image bytes. Clicking a file in the drawer's Files tab
  renders it in place through `PreviewState`; the trailing icon still hands off to the OS editor, and
  a late `WorkspaceFilePreviewed` for a path the user already left is discarded.
- **Worker sessions orchestrated in the sidebar** — sessions spawned by `task` fan-out are no longer
  hidden: they stay nested under their parent with a `task` badge, so multi-agent work is visible.
- **`F1` shortcuts overlay** — `crates/quench-ui/src/shortcuts.rs` asserts the documented table
  against the live bindings in `app.rs` via `include_str!`, and `views/shortcuts_overlay.rs` renders it.
- **Portable mode and release checksums** — `paths::data_root()` honours a `portable.txt` marker next
  to the executable so settings and sessions share one relocatable root (both stores are pinned to it
  by test), and `release.yml` emits a single `SHA256SUMS.txt` for the whole build matrix.
- **Search palette badges** — archived and worker hits now carry `archived` / `task` labels.
- **Customisable keyboard shortcuts** — `crates/quench-ui/src/shortcuts.rs` is the single source of
  truth for the eight bindable commands (grouped as session / navigation / composer), and the settings
  tab records a new chord by capturing the next keystroke, rejecting unbindable keys and conflicting
  pairs, offering a per-row *reset to default*, and persisting through `AppSettings::keybindings`. An
  override suppresses the old chord with `Unbind`; resetting re-asserts the default binding, because
  the `gpui` keymap can never drop a binding. The `F1` overlay reads the effective chords, so it can
  no longer drift from what the app actually listens to.

### Changed

- `quench-tools` and `quench-core` crate roots re-export the worktree registry API and the compaction
  turn-boundary helpers, so shells keep talking to contract types instead of module paths.
- Every localized view's `render` now takes `locale: Locale` as its first parameter, and all
  parameterized strings go through `fmt_*` helpers (`fmt_run_command_summary`, `fmt_diff_summary`,
  `fmt_source_dirty`, `fmt_turn_cancelled`, `fmt_retry_notice`, …) instead of string concatenation.
- Language and reading-scale changes persist immediately (`BridgeCommand::SaveSettings`) and apply
  without a restart.

### Fixed

- `AppSettings::to_agent_config` is now the only settings-to-runtime path; the previous per-field copy silently dropped custom headers and provider kind.
- `compaction::assemble_outcome`'s verbatim self-check counted the seeded system message as kept, which failed eight compaction tests.
- **Quench's own bookkeeping made the repository permanently dirty** — writing the worktree registry
  (or a saved plan) into `<repo>/.quench` made `git status --porcelain` non-empty, so every later
  merge failed the clean-main-worktree check. `has_uncommitted_changes` and `worktree_diff_summary`
  now ignore bookkeeping paths; a regression test covers registry + plan artifacts.
- **Windows shell wrapper reported passing commands as failures** — PowerShell's `-Command` wrapper
  maps its own `ErrorRecord` state to the exit code, so a green `cargo test 2>&1` that merely wrote to
  stderr exited non-zero. `EXIT_CODE_EPILOGUE` now re-exits with `$LASTEXITCODE` when a native command
  ran, falling back to `$?` otherwise; three regression tests cover it.
- **Expanded `run_command` card rendered an empty 控制台输出 block** — the UI only read streamed
  `command_output` events, which JSONL never persists, so replayed sessions stayed blank; `TextView::markdown`
  also clipped inside the height-capped drawer. `console_text()` now falls back to the final
  `ToolCallFinished.output`, and the block is a native scrollable mono pane.
- **Worktrees were created from the launch directory instead of the open session's workspace**, so
  `/worktree` could branch the wrong repository.
- **`New chat` inherited the worktree directory** instead of starting from the repository root, and a
  missing workspace directory was handed to the kernel unchanged.
- **Worktree drawer could hang forever on 正在加载变更…** — diff queries had no failure state and were
  not re-dispatched after a merge. Added `BridgeEvent::WorktreeDiffFailed` plus
  `worktree_event_invalidates_diff` refresh triggers.
- **Auto-commit reused the merge commit message**, producing two identical subjects in history.
- **Approval header, tool-step verbs, cancellation notices and placeholder session titles leaked
  English** in a Chinese shell; all now localize at event or render time.
- **Composer overlays**: the permission menu ignored `Esc`, the toolbar hard-clipped in narrow layouts
  (`COMPOSER_COMPACT_WIDTH`), and busy-time prompts now queue and auto-drain instead of being dropped.
- **Orphan worktree recovery dispatched against the wrong workspace** — the sidebar listing was computed
  for the launch workspace, but its buttons sent the active session's workspace, so the bridge answered
  `worktree … is not registered`. `OrphanWorktreesListed` now carries the workspace it was computed for,
  and the UI dispatches against that.
- **`LoadSettings` wiped the launch workspace** — `apply_settings_to_base` rebuilt the config with
  `to_agent_config(PathBuf::new())`, so later orphan and git probes resolved against the process directory
  and new sessions were created with an empty `primary_workspace`. The base workspace is now preserved.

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

