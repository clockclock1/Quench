# Changelog

All notable changes to **Quench** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.21.31] - 2026-12-29

### Added

- Full **TUI clipboard, selection & right-click context menu** (`crates/quench-cli/src/tui/{clipboard.rs,state.rs,mod.rs,ui.rs,i18n.rs}`):
  - Zero-dependency OS clipboard module (Win32 `OpenClipboard` / `CF_UNICODETEXT` on Windows; `pbcopy`/`pbpaste`, `wl-copy`/`wl-paste`, `xclip`/`xsel` on Unix).
  - Composer range selection (`selection_anchor`), visual focus highlight, `Ctrl+A` select all, `Ctrl+C` copy selection (or smart cancel/double-press quit when unselected), `Ctrl+Shift+C`/`Ctrl+Insert` copy selection or latest reply, `Ctrl+X` cut, `Ctrl+V`/`Shift+Insert` paste across composer/picker filters/approval reason, `Shift+Arrow`/`Home`/`End` selection extension, and mouse left-click/drag selection.
  - Localized floating right-click context menu anchored at cursor coordinates (`Copy`, `Cut`, `Paste`, `Select All`, `Copy Last Reply`) with keyboard & mouse support and updated `/help` shortcuts.

### Changed

- Overhaul **TUI list paging, scrollbars & anti-flicker rendering**:
  - Replace unconditional 100ms redraws with a dirty-gated event loop, wrap modern-terminal draws in Synchronized Output (`DECSET 2026`), and skip `terminal.clear()` on resize outside legacy `conhost.exe` to eliminate text and cursor flicker.
  - Add persistent `popup_scroll` / `picker_scroll` state with unified `clamp_scroll_to_selection()` and `page_list_state()` helpers so `PageUp`/`PageDown` advance both selection and viewport cleanly, `Up`/`Down` never snap back unexpectedly, and mouse wheel scrolls viewports smoothly across `/`, `@`, `ModelPicker`, and `SessionPicker`.
  - Add crisp proportional right-edge scrollbars (`#`/`:` ASCII on `conhost.exe`, `┃`/`│` on Unicode terminals) across popups, pickers, `Help`, `Info`, `Update` notes, and `Approval` diffs.

### Fixed

- Fix **CJK truncation, `SessionPicker` column drift & `conhost.exe` popup right-edge artifacts**:
  - Switch `Glyphs::clip()` from `chars().count()` to `unicode_width` display columns and pad `SessionPicker` titles by display width instead of `format!("{:<32}")`.
  - Add `clear_surface()` (explicit `BG_SURFACE` fill instead of `Color::Reset` `Clear` alone) and `pad_spans_to_width()` so highlights span cleanly edge-to-edge and stale double-width CJK glyphs never bleed through on legacy `conhost.exe`.

### 中文摘要

- **TUI 剪贴板、选区与浮动右键菜单**：新增零依赖跨平台剪贴板模块，支持 `Ctrl+A` 全选、`Ctrl+C` 复制选区（无选区保留取消/双击退出）、`Ctrl+X` 剪切、`Ctrl+V`/`Shift+Insert` 粘贴、`Shift+方向键`/`Home`/`End` 选区扩展与鼠标拖选；右键在鼠标处弹出本地化菜单（`复制` / `剪切` / `粘贴` / `全选` / `复制最新回复`），同步更新 `/help` 快捷键说明。
- **消除 TUI 文字与输入闪烁**：主循环改为脏标记按需重绘（空闲零重绘）；现代终端启用 `DECSET 2026` 同步输出帧并跳过缩放时的全屏 `clear()`。
- **统一弹窗分页、滚动与右侧比例滚动条**：为 `/`、`@` 补全与 `ModelPicker`、`SessionPicker` 增加持久滚动偏移与统一 `page_list_state()`，`PgUp`/`PgDn` 同步翻页、方向键平滑跟随、鼠标滚轮滚动视口；全部弹窗与审批框补齐单列宽比例滚动条。
- **修复中文截断溢出与右侧残影**：`Glyphs::clip()` 改为按终端显示列宽（`unicode_width`）截断，修复 `SessionPicker` 中文标题错位；新增 `clear_surface()` 与行尾 `BG_SURFACE`/`BG_ACTIVE` 背景补齐，彻底消除 `conhost.exe` 下弹窗右侧半格残影与不完整高亮条。

## [0.21.30] - 2026-12-29

### Changed

- Eliminate **per-frame UI render bottlenecks** in `quench-ui` for low-end hardware, large session counts, and long session histories:
  - Cache `Arc<ArtifactLinkIndex>` inside `timeline::render()` via `window.use_keyed_state("timeline-artifact-index", ...)` and maintain a shared `Arc<[String]>` snapshot (`workspace_tree_files_arc()`) in `WorkbenchState`, removing per-frame full-repo path string cloning, lowercasing, hashing, and dual-`HashMap` rebuilds (`O(1)` pointer/refcount hit).
  - Cache sorted `sidebar::rail_projects()` indices inside `window.use_keyed_state("sidebar-rail-groups", ...)` keyed on a zero-allocation data signature (`projects` + `sessions` metadata, active session, filter, archived toggle), and guard `SeenSessions` with `last_len` / `last_sig` to skip full session scans and `HashSet` clones when unchanged.
  - Upgrade `EXCERPT_CACHE` in `crates/quench-ui/src/views/timeline.rs` from linear `Vec::iter().find()` + `remove(0)` to `O(1)` `HashMap` + `VecDeque` eviction.
  - Add regression test `cached_rail_projects_reuses_sorted_groups_and_invalidates_on_change` covering 20 projects x 500 sessions.

### 中文摘要

- **消除 `quench-ui` 每帧核心热路径开销**（面向低配机、多会话与长会话历史场景）：
  - 在 `WorkbenchState` 中维护 `workspace_tree_files_shared: Arc<[String]>` 并于 `timeline::render()` 缓存 `Arc<ArtifactLinkIndex>`，消除每帧整仓文件路径字符串克隆、小写化、哈希及双 `HashMap` 重建（命中为 `O(1)` 指针比较与引用计数递增）。
  - 在侧边栏新增 `SidebarGroupCache` 缓存已排序的项目/会话索引分组，并为 `SeenSessions` 增加长度与首尾指纹守卫，数据未变更时跳过全量遍历、排序与 `HashSet` 分配。
  - 将 `timeline.rs` 中的 `EXCERPT_CACHE` 升级为 `HashMap` + `VecDeque`，实现 `O(1)` 查找与淘汰；新增 20 项目 × 500 会话缓存命中与失效回归测试。

## [0.21.29] - 2026-12-29

### Added

- Full **TUI system-language localization** (`crates/quench-cli/src/tui/i18n.rs`): `TuiLocale` (`En`, `ZhCn`, `ZhTw`) auto-detects `QUENCH_LANG` env -> saved desktop `settings.language` -> OS locale (`GetUserDefaultLocaleName` on Windows, `LC_ALL`/`LC_MESSAGES`/`LANG` on Unix) -> `En` fallback, covering headers, welcome tips, slash commands, status bar, modals, approval dialogs, and flash notices.
- Full **TUI/CLI updater parity** matching desktop updates:
  - Interactive **`/update` modal** (`ModalState::Update` with `[check|download|apply]` shortcuts, live download progress bar compatible with ASCII `conhost.exe`, cancel & resume via shared `<data_root>/updates/` cache and proxy config, scrollable release notes, header `↑ vX.Y.Z` badge, and silent background check opt-out via `QUENCH_NO_UPDATE_CHECK=1`).
  - **`quench update [check|download|apply]`** CLI management subcommand in `crates/quench-cli/src/manage.rs`.
  - **Windows silent in-place update for CLI/TUI**: add optional `/QUENCHRELAUNCH=ui|cli|none` to `packaging/windows/quench.iss`, `RelaunchTarget` / `launch_cli_silent_update()` in `quench-core`, and post-relaunch receipt cleanup in `quench-cli`.
  - **Symmetric sibling-process guards**: `sibling_cli_in_use()` prevents desktop silent updates from exiting into a locked `quench.exe` (even under force update), and `sibling_ui_in_use()` prevents CLI/TUI silent updates from exiting into a locked `quench-ui.exe` (using sharing probes plus `CreateToolhelp32Snapshot` / `QueryFullProcessImageNameW` fallback for `Program Files` per-machine installs).

### Changed

- Overhaul **TUI paging & scrolling** across `crates/quench-cli/src/tui/{state.rs,mod.rs,ui.rs}`: replace the hardcoded `.take(8)` cap on `/` and `@` popups with dynamic 10-row windowing and `X/Y ^/v` counters, route `PageUp`/`PageDown`/`Home`/`End` and mouse wheel cleanly across popups and all modals (`Help`, `Info`, `Update`, `ModelPicker`, `SessionPicker`, `Approval`), clamp scroll offsets to wrapped content, and add `Ctrl+Home`/`Ctrl+End` transcript jumps.

### Fixed

- Fix **false-positive update blockers & opaque busy messaging** in `quench-ui`:
  - Split `deferred_exit_ui_blockers()` (pure in-memory, zero OS snapshot overhead) and display exact blocking items directly on the Settings -> About & Updates card (e.g. open idle terminal, hidden drafts, pending saves).
  - Ignore whitespace-only drafts (`trim().is_empty()`) in `textarea`, `draft_texts`, and `update_has_unsent_work()`.
  - Clear `pending_execution_saves` on authoritative `BridgeEvent::SessionExecutionSaved` when `execution_revision >= *previous`, preventing stuck busy states while keeping `SessionUpdated` strict (`>`).

### 中文摘要

- **TUI 全局系统语言自适应**：新增 `TuiLocale`（简体中文 / 繁体中文 / 英文），按 `QUENCH_LANG` → 桌面端 `settings.language` → 系统语言 → 英文回退自动切换，覆盖顶栏、欢迎页、斜杠命令、弹窗、审批框与状态栏。
- **TUI 翻页与弹窗滚动全面优化**：`/` 与 `@` 补全列表改为动态窗口滚动并显示 `X/Y ^/v` 页码提示，补齐全部弹窗与审批框的 `PgUp`/`PgDn`/`Home`/`End` 与鼠标滚轮翻页，增加 `Ctrl+Home`/`Ctrl+End` 回到正文首尾。
- **TUI/CLI 与桌面端对齐的完整更新方式**：新增交互式 `/update` 面板（版本/体积/更新方式展示、实时进度条、取消与断点续传、滚动更新说明、顶栏更新角标）与 `quench update [check|download|apply]` 子命令，共享桌面端代理配置与下载校验缓存；Windows 注册安装支持通过 `/QUENCHRELAUNCH=ui|cli|none` 双阶段静默原地更新并自动重启 TUI。
- **双向进程占用保护**：新增 `sibling_cli_in_use()` 与 `sibling_ui_in_use()`，桌面端更新拦截运行中的 `quench.exe`，TUI/CLI 更新拦截运行中的 `quench-ui.exe`（含托盘驻留），支持 `HKCU` 共享探测与 `Program Files` 进程快照精准匹配。
- **修复更新占用误拦与提示不透明**：在「设置 → 关于与更新」直接展示具体阻塞项（零主线程快照开销）；纯空白字符草稿不再误拦更新；修复同版本号 `SessionExecutionSaved` 未清理 `pending_execution_saves` 导致的忙碌卡死风险。

## [0.21.28] - 2026-12-29

### Changed

- Strip **stale historical `reasoning_content`** on outbound LLM requests (`strip_historical_reasoning` in `crates/quench-core/src/runtime.rs`): assistant thinking strictly before the active turn (`index < base_len`) without a `provider_continuation` signature is omitted from wire payloads and ACP token counting, drastically reducing repeated prompt-token growth while preserving active-turn thinking (e.g. DeepSeek tool-call loops), Anthropic/Gemini continuations, and the durable JSONL/UI transcript.
- Tighten oversized single-call tool output limits to prevent context snowballing:
  - `grep_search`: `MAX_MATCHES` `200 → 120`, `MAX_BYTES` `64 KiB → 24 KiB`.
  - `run_command`: `MAX_OUTPUT_BYTES` `64 KiB → 24 KiB` (preserving head/tail 12 KiB with truncation note).

### Fixed

- Make **ACP sidecar persistence crash-safe** (`crates/quench-core/src/acp/store.rs`): write via unique temp files (`pid` + monotonic sequence) with `sync_all()`, maintain a verified `.acp.json.bak` snapshot before replacing primary state, automatically recover from `.bak` when primary is missing or corrupt while preserving corrupt files as `.corrupt`, clean `.bak` on `delete()`, and log a `warn!` instead of silently swallowing load errors in `runtime.rs`.
- Unify **per-turn footer statistics and completion time** in `quench-ui` (`state.rs`, `i18n.rs`, `views/timeline.rs`, `app.rs`):
  - Track `last_usage`, `context_tokens` (without downgrading authoritative prompt counts to estimates), and `completed_at_ms` on `TurnPresentation` across both live turns and session replay.
  - Render each turn's own context usage ratio instead of the whole session's live context percentage, fall back cleanly to `TurnPresentation` for elapsed duration/tokens/cost (including same-millisecond multi-record turns), and append local completion clock time (`HH:MM` today, `MM-DD HH:MM` on other days) via zero-dependency OS timezone APIs.

### 中文摘要

- **自动剥离历史轮次 `reasoning_content`**：在 `project_step_messages` 出站投影及 ACP 计 token 前清理已完成历史轮次（`index < base_len` 且无 `provider_continuation` 签名）的思考文本，保留当前活跃轮次思考、Anthropic/Gemini 签名续接及本地历史展示，大幅降低多轮对话重复计费的上下文膨胀。
- **收紧大输出工具单次返回上限**：`grep_search` 收紧至 `120` 条 / `24 KiB`，`run_command` 收紧至 `24 KiB`（头尾各保留 12 KiB 与截断提示）。
- **ACP 持久化防丢与自动备份恢复**：写盘改为唯一临时文件 + `sync_all()` + `.acp.json.bak` 有效快照备份；主文件缺失或损坏时自动从 `.bak` 恢复并将损坏文件保留为 `.corrupt`，加载失败记录 `warn!` 日志，不再被下一次空状态静默覆盖。
- **统一每轮结束总结左下角统计并补齐完成时间**：按轮次独立记录 `last_usage`、`context_tokens` 与 `completed_at_ms`；页脚上下文百分比改为该轮自身占比（不再误用整场会话实时值），回放与非流式收尾统一保留耗时/token/费用，并在末尾追加本地完成时刻（当天 `HH:MM`，跨天 `MM-DD HH:MM`）。

## [0.21.27] - 2026-12-29

### Changed

- Overhaul **legacy Windows `cmd.exe` / `conhost.exe` TUI compatibility** in `quench-cli`:
  - Add `Glyphs::detect()` (`crates/quench-cli/src/tui/glyphs.rs`) to automatically select strict 1-cell ASCII borders and glyphs on legacy `conhost.exe` (when `WT_SESSION`, `TERM_PROGRAM`, `ALACRITTY_SOCKET`, `WEZTERM_EXECUTABLE`, and `ConEmuPID` are absent), while preserving rounded Unicode on modern terminals. Supports `QUENCH_ASCII=1` and `QUENCH_UNICODE=1` overrides.
  - Clear the screen on `Event::Resize`, brighten border/muted colors for dark console readability, widen the `@` mention path column (up to 52 cells), enlarge `/help` layout spacing, add horizontal padding and visual-wrap cursor tracking to the composer, and reserve a 1-column left gutter (`layout_area`) in `g.ascii` mode so `conhost.exe` never clips column 0 (plus 1-space left indent on `TranscriptEntry::Assistant` lines for consistent alignment).
- Refresh **`README.md`** and **`README.zh-CN.md`** from `v0.21.2` to `v0.21.27`, documenting the full-screen TUI, `conhost.exe` compatibility, UI/TUI session-sharing behavior, dual UI styles, VS Code-style File Manager, adaptive 2–32 thread updater, expanded keyless search pool, and image/video generation auto-detection.

### Fixed

- Eliminate **East Asian Ambiguous Width cursor desync** in legacy Windows `conhost.exe`:
  - Add `arrow` (`->` / `→`) and `dash` (`-` / `—`) to `Glyphs`, and route every hardcoded `…`, `→`, `•`, and `—` in `state.rs` and `mod.rs` through `Glyphs` (`summarize_args`, `clip_one_line`, `clip_tail`, compaction notices, slash flashes, and skills modal).
  - Add `sanitize_ambiguous_char` / `sanitize_buffer_for_ascii` as a final render pass when `g.ascii` is active to neutralize ambiguous punctuation emitted by models or tool outputs (`—`, `–`, `‘`, `’`, `“`, `”`, `…`, `→`, `←`, `•`, etc.) while keeping CJK double-width glyphs intact.
- Fix **horizontal clipping in the TUI `Approval` modal**: wrap `ToolExecution` summary/JSON and `RecoveredToolBatch` lines to the panel width via `markdown::wrap_plain_spans` so full long commands remain readable and scrollable, and clip overlong modal titles cleanly.
- Verified live on Windows `cmd.exe` against both `solo-deepseek-v4.1-flash-1214` and `group/free-deepseek-flash`, including `ReadConsoleOutputCharacterW` buffer confirmation, long-command wrapping, and ambiguous-punctuation + CJK rendering.

### 中文摘要

- **老版 Windows `cmd.exe`（`conhost.exe`）TUI 完整适配**：新增 `Glyphs::detect()`，在缺少现代终端环境变量时自动切换严格单列宽 ASCII 边框与符号（可用 `QUENCH_ASCII=1` / `QUENCH_UNICODE=1` 强制覆盖）；同步优化 `Resize` 清屏、边框对比度、`@` 路径列宽、`/help` 排版、输入框水平内边距与折行光标计算，并在 `g.ascii` 模式下预留第 0 列左边距、为助手正文增加 1 格左缩进，彻底消除首字符与左边框裁切。
- **消除东亚歧义宽度字符导致的光标错位**：将 `state.rs` / `mod.rs` 中全部硬编码 `…`、`→`、`•`、`—` 改走 `Glyphs`，并增加 `sanitize_buffer_for_ascii` 最终兜底归一化，中和模型或工具输出中的弯引号、破折号、省略号与箭头，同时保留中文双列宽排版。
- **修复审批弹窗长命令横向裁切**：对 `ToolExecution` 与 `RecoveredToolBatch` 内容按面板宽度调用 `markdown::wrap_plain_spans` 自动折行并保留准确滚动，同时裁剪超长弹窗标题。
- **文档全面更新**：将 `README.md` 与 `README.zh-CN.md` 从 `v0.21.2` 同步更新至 `v0.21.27`，补齐 TUI、双界面风格、文件管理器、自适应 2–32 线程更新、多模态生成与 UI/TUI 会话共享现状说明。

## [0.21.26] - 2026-12-29

### Added

- Add a full-screen interactive **Terminal UI (TUI)** to `quench-cli` powered by `ratatui 0.30.2`, `crossterm 0.29` (`event-stream`), and `unicode-width 0.2`:
  - Tempered Steel dark palette, scrollable transcript with Markdown rendering, syntax-colored unified diffs, collapsible reasoning blocks & tool cards, and CJK double-width-aware wrapping.
  - Multi-line composer with cursor/word navigation, bracketed paste, input history, floating `/` slash command and `@` workspace file completion popovers (`quench_core::list_workspace_files`).
  - Interactive modals: scrollable **Diff Approval** (`y`/`s`/`n`/`r` + inline rejection reason), **Model/Provider picker**, **Session Resume picker**, and **Help**.
  - Live optional **Checklist (`Todos`) / Subagents** side panel (`Ctrl+G`), context usage gauge, estimated cost readout, and `TerminalGuard` + panic hook terminal restoration.
  - Automatically reuses Quench desktop `FileSettingsStore` multi-provider settings (with env var overrides), adds `-m/--model`, `-p/--print` non-interactive mode, `-c/--continue`, `-r/--resume`, `--mode`, `--permission`, and `--repl`/`--no-tui` fallback while keeping `--guide`, `skills`, and `prefs` untouched.

### Changed

- Set `Position = "Top"` on both `Software\Classes\Directory\shell\Quench` and `Software\Classes\Directory\Background\shell\Quench` in `packaging/windows/quench.iss` so **Open in Quench** sits in the top developer-tool group of the Windows Explorer folder context menu.

### Fixed

- Stop the **right dock from unexpectedly reopening** when saving unrelated Settings:
  - Preserve live `session_drawer_layouts` and `drawer_width_ratio` in `BridgeEvent::SettingsSaved` instead of calling `restore_session_drawer_tab`.
  - Persist auto-collapse visibility via `save_drawer_visibility_change` when closing the last tool or browser tab (`close_browser_tab`, `DockTab::Tool`).
  - Preserve the latest disk `session_drawer_layouts` and `drawer_width_ratio` inside `bridge::save_settings` to prevent stale-form disk races.
- Fix **mouse, scroll, and native WebView2 bleed-through** across overlays, modals, popovers, and context menus:
  - Hide the native Win32 WebView2 browser child while `exit_confirmation.pending` is active.
  - Add `.occlude()` to `composer-mode-popover` and `composer-model-popover`.
  - Block `on_scroll`, right-click, middle-click, and click bubbling consistently across `overlay-pane-scrim`, `composer-permission-backdrop`, `file-link-context-menu`, `image-lightbox-overlay`, `exit-confirm-overlay`, `settings-overlay`, `mcp-editor-overlay`, `provider-setup-overlay`/`dialog`, `scheduled-create-overlay`/`sheet`, `search-modal-overlay`, `shortcuts-overlay`, `rewind-modal-overlay`, `context-popover-backdrop`, composer popovers, and `timeline-text-context-menu`.

### 中文摘要

- **命令行完整交互式 TUI（Claude Code / Pi 风格）**：基于 `ratatui 0.30.2` + `crossterm 0.29` 重构 `quench-cli`，支持淬钢配色、Markdown/Diff 渲染与 CJK 精确折行、多行输入与历史回溯、`/` 与 `@` 补全弹窗、可滚动 Diff 审批弹窗、模型/Provider 与会话切换器、Todo/子代理侧栏、上下文与费用状态栏；默认自动复用桌面端多 Provider 配置，新增 `-p/--print`、`-c/--continue`、`-r/--resume`、`-m/--model`、`--mode`、`--permission`、`--repl`，保留 `--guide`/`skills`/`prefs`。
- **Windows 文件夹右键菜单置顶**：在安装脚本 `quench.iss` 中为目录与目录背景的 `Quench` 菜单项添加 `Position = "Top"`，与其他编程工具同组排在顶部。
- **修复右侧边栏改设置后自动弹出**：`SettingsSaved` 保留实时布局状态不再覆盖 `drawer_open`；关闭最后一个工具/浏览器标签页时立即持久化收起状态；后台 `save_settings` 落盘前保留磁盘最新布局，消除竞态。
- **修复全量弹窗/浮层/原生浏览器鼠标与滚轮穿透**：退出确认弹窗时隐藏原生 WebView2；为输入框模式与模型弹窗补齐 `.occlude()`；统一为全部遮罩、弹窗、气泡与右键菜单补齐滚轮、右键、中键及左键事件拦截。

## [0.21.25] - 2026-12-29

### Changed

- Overhaul the right-dock **File Manager** into a VS Code-style zero-drift layout:
  - Keep `files_management_bar` permanently mounted and unify onto a single `render_manageable_file_tree(..., active_path)` (removing the legacy split `preview_file_tree`) so opening or closing files never shifts the tree.
  - Reserve a persistent `32px` top tab strip on the preview pane (`预览` when empty, semantic extension-colored icons + `2px` top `border_focus` bar when open).
  - Add compact `25px` rows, `1px` vertical indent guides, `folder_open` / `folder` toggling, active row `2px` left bar, and right-overlay hover actions (`@` / external link) so filenames keep 100% idle width.
- Complete **Tempered Steel v5** optimization across all 5 remaining right-dock panels while preserving `Classic` style and existing test selectors:
  - **Review & Snapshots**: framed segmented `Git 改动` / `按轮快照` switcher with `2px` bottom accent bar, recessed `surface_deep` + `tokens.border` cards (`40×40` neutral icon box on empty snapshots), and bordered turn filter chips / file rows / snapshot cards.
  - **Terminal**: aligned `terminal-view-switcher`, shell picker bar, session tabs (`2px` top `border_focus` bar), empty terminal / background task cards (`40×40` neutral icon boxes), background launcher & log drawer, and all Environment cards & chips.
  - **Worktree**: centered `dock-primary` card (`surface_deep` + `tokens.border` + `12px` radius + `40×40` icon box), framed branch header, `TREE_ROW_HEIGHT` file rows with semantic status colors, two-button merge strategy segmented pill, and grouped switch card.
  - **Subagents**: aligned header/group/trace dividers, count pills, summary & `agent-result` cards, and centered `40×40` empty-state card (`agent-runs-empty`).
  - **Browser**: steel-framed `omnibox` (`surface_deep` + `tokens.border` + `9px` radius), toolbar bottom hairline, centered `40×40` blank placeholder, and recessed `12px` `browser-navigation-error` card with `outline()` retry button.

### Fixed

- Fix **duplicate accessibility node IDs** in `render_snapshots_review` by assigning explicit `.id(...)` values to each per-turn snapshot card (`snap-turn-card-{tid}`) and its `Label` elements (`snap-turn-title-{tid}`, `snap-file-path-{tid}-{fidx}`, `snap-file-stat-{tid}-{fidx}`), eliminating debug-build UIA `Duplicate a11y node id` panics and preventing release builds from silently discarding subsequent snapshot labels.

### 中文摘要

- **右侧栏文件管理器 VS Code 风格与零漂移重构**：常驻顶部操作栏并统一文件树渲染，右侧预览区常驻 `32px` 标签栏（含文件扩展名语义色图标与顶部 `2px` 钢蓝指示条），补齐 `25px` 紧凑行高、缩进参考线、目录开合图标、左侧 `2px` 选中条与悬浮覆盖操作按钮，打开文件界面零漂移。
- **审阅 / 终端 / 分支隔离 / 智能体 / 浏览器全量淬钢风格优化**：统一五面板的三层对比（`surface` / 下沉 `surface_deep` + `tokens.border`）、`40×40` 中性图标盒空状态/错误卡片、带 `2px` 底部橙条的分段切换器以及顶部 `2px` 钢蓝激活标签条；同步完成 debug 构建全量 UIA 实时截图复核并居中对齐智能体空状态文案。
- **修复按轮快照重复无障碍节点 ID**：为 `render_snapshots_review` 的轮次卡片与内部 `Label` 显式绑定唯一 `.id(...)`，消除 debug 构建 UIA 遍历 `Duplicate a11y node id` 崩溃与 release 构建丢弃后续标签的问题。

## [0.21.24] - 2026-12-29

### Added

- Add an **adaptive AIMD + throughput-feedback concurrency controller** (`AdaptiveController`) for update Range downloads (`MIN_PARALLEL_WORKERS = 2`, `INITIAL_PARALLEL_WORKERS = 4`, **`MAX_PARALLEL_WORKERS = 32`**), with per-route epoch deduplication, HTTP `429` throttle backoff cooldowns (`250ms`), and single-route parallel Range support with seamless sequential fallback.
- Add `pool_max_idle_per_host(MAX_PARALLEL_WORKERS)` on the updater HTTP client so keep-alive connections stay warm across up to 32 concurrent streams.

### Changed

- Upgrade **theme and UI style switching animation**: defer the discrete `Theme::change` polarity flip until midpoint (`p >= 0.5`) to eliminate frame-0 flash on dark/light switches, sync missing `switch` / `switch_thumb` / `list_hover` / `list_active` / `list_active_border` tokens, and add a soft full-window `360ms` cubic ease-out crossfade veil.

### Fixed

- Complete third-pass **Tempered Steel v5** visual parity across Settings, modals, chat cards, and the right dock:
  - Set the Settings right-pane background to `tokens.surface` (establishing the exact 3-layer steel hierarchy: `sidebar` / `surface` / recessed `surface_deep` cards with `12px` radius and `tokens.border` strokes) and keep the top header + close button (`×`) fixed so scrolled pages never collide with it.
  - Tighten Settings left-nav row height & group spacing in Steel mode so all **17 destinations (including Editor)** fit cleanly without scrolling.
  - Fix the **Editor** tab `Save` button clipping caused by redundant `.w_full()` on the flex input wrapper.
  - Polish `AnimatedSwitch` (clean icon-less `38×22` pill), `slider_track` (`5px` rail + `17px` solid accent thumb), `segment_track` (`9px` bordered pill), approval reason box, rewind info strip, active right-dock tab (`2px` top `border_focus` bar), and Review segmented switcher.
  - Localize `/theme` slash command description and 16 remaining English placeholders across Modes, Scheduled Tasks, Web Search, Skills, Subagents, Image Gen, and Video Gen.

### 中文摘要

- **更新下载自适应并发（最高 32 线程）**：引入 `AdaptiveController` 动态调配并发（保底 2 路、起步 4 路、上限 32 路），支持单线路自适应并行、吞吐增长扩容、平台期稳态停驻、骤降与 HTTP `429` 波次去重退避冷却，并同步设置 HTTP 连接池复用上限为 `32`。
- **主题切换动画优化**：暗/亮切换时将离散 `Theme::change` 极性翻转延后至动画中点避免首帧闪烁，补齐开关与下拉菜单语义色同步，并叠加 `360ms` 全窗口渐变遮罩过渡。
- **淬钢原型风格全页面精修**：对齐设置页三层钢灰层次（`#101317` / `#1C2027` / `#0E1013`）与固定页头防重叠、一屏完整显示全部 17 项设置导航、修复编辑器页「保存设置」按钮右边界裁切、优化纯净开关/实心橙滑块/右坞顶部 `2px` 钢蓝指示条/审批卡与回滚弹窗样式，并补齐 `/theme` 描述与 16 处中文占位符。

## [0.21.23] - 2026-12-29

### Added

- Auto-detect **image generation** and **video generation** models across all configured provider profiles (`is_image_gen_model`, `is_video_gen_model`, `detect_image_gen_models`, `detect_video_gen_models`, `resolve_image_gen_target`, `resolve_video_gen_target`), automatically registering `generate_image` and the new `generate_video` tool (`VideoGenConfig`, OpenAI-compatible `/videos/generations` with immediate URL/Base64 download and async job polling) on top-level sessions whenever a compatible model is detected or explicitly pinned.
- Upgrade **Settings → Behavior** with dedicated **Image generation** and **Video generation** cards displaying live auto-detection status, independent provider+model dropdown selectors (**Auto-detect (recommended)** plus detected `[Image]` / `[Video]` tags pinned first), and resolution/quality/duration fields.

### Changed

- Upgrade the **theme and UI style switching animation** to a VSync-driven **`window.request_animation_frame()`** **400ms cubic ease-out** crossfade, eliminating per-frame `Theme::change` churn (now only invoked when light/dark polarity actually changes).
- Default sidebar per-project visible sessions (`AppSettings::recent_session_page_size()`) from `10` to **`5`**, and turn the toggle button into a clean one-click **`Show N more` / `Show less`** expand-all and collapse-back control.

### Fixed

- Complete second-pass **Tempered Steel v5** visual alignment across all 16 Settings pages, welcome screen, right dock Review tab, and sidebar menus: neutral page-heading icon boxes, solid orange `DEFAULT` provider badge with neutral monogram box, unified proxy segmented track with `2px` bottom orange indicator bars, neutral About version pill, 56×56 welcome brand mark with 12px starter cards, neutral `Git` / `Turn snapshots` review switcher with `2px` bottom orange bar, left-aligned sidebar project menu items, and localized Chinese strings for storage summary and project memory placeholder.
- Avoid false-positive video model matches on `imagen-3*` (`gen-3` token boundary) and `wanx2.1-t2i-*` (`t2i` exclusion).

### 中文摘要

- **生图 / 生成视频模型自动识别与配置**：自动扫描全部已添加服务下的国内外主流生图与视频模型，检测到或手动指定后自动挂载 `generate_image` / 新增 `generate_video` 工具；在 **设置 → 行为** 中新增独立的状态提示、下拉选择（默认自动识别，识别项置顶标注 `[生图]` / `[视频]`）以及尺寸/质量/分辨率/时长配置。
- **主题切换动画升级**：改为显示器 VSync 驱动的 **400ms ease-out** 平滑过渡，仅在明暗极性切换时调用 `Theme::change`，消除逐帧重置卡顿。
- **左侧栏项目会话默认折叠至 5 条**：超出 5 个时自动折叠并显示「展开其余 N 个会话」，一键展开全部后变为「收起会话」可随时再次折叠。
- **第二轮淬钢风格全页面精修**：统一 16 个设置子页标题图标块、模型页热橙「默认」徽章与中性首字母块、代理与审阅页底部 2px 热橙指示条滑轨、关于页版本号胶囊、欢迎页 56px 品牌标与卡片、侧边栏项目菜单左对齐，并补齐遗漏中文文案及修复 `imagen-3`/`wanx2.1-t2i` 误判边界。

## [0.21.22] - 2026-12-29

### Added

- Add independent top-level **UI Style** switcher (`UiStyle::Classic` **Claude Code 风格** vs `UiStyle::TemperedSteel` **淬钢原型风格**, default on fresh installs) in **Settings → Appearance**, keeping all 18 classic themes untouched alongside 12 dedicated Tempered Steel v5 themes with full theme mockup cards.
- Add smooth **320ms ease-out theme and UI style switching animation** (`ThemeTokens::lerp` + `apply_tokens_to_gpui`), respecting reduced-motion preferences.
- Expand keyless built-in **`web_search`** with mainstream domestic and international engines (`Bing CN`, `Bing`, `360 Search`, `Baidu`, `Sogou`, `Yahoo`, `Mojeek`, plus existing `DuckDuckGo HTML/Lite`, `Wikipedia`, `GitHub`, `crates.io`, `Crossref`, `Hacker News`, `Stack Overflow`, and `Wiby`) using `html5ever` parsers, redirect decoding, and regional default ordering.

### Changed

- Upgrade `web_search` in-process shared `Ledger` with **health & latency routing**: automatically promotes recently healthy engines (fastest first), skips unavailable/cooling engines (`skipped (cooldown)`) without retrying, applies progressive failure backoff (`60s → 180s → 600s`) and `600s` cooldown for CAPTCHA/403/3xx/404/410/451 responses, tightens request timeouts (`2.5s` connect / `4.5s` total), and raises the response limit to `1.5 MB` for rich search pages.
- Default local Whisper voice deployment to the **software install directory** (`<exe_dir>/voice-whisper-v1.8.3-tiny`) with legacy `data_root()` detection fallback; hide the composer voice input button when voice is disabled or unconfigured.
- Automatically **collapse the right dock** (and exit maximize) when its last tool or browser tab is closed.

### Fixed

- Complete **Tempered Steel v5 visual parity** across topbar (`QUENCH`), sidebar active rows (`active` fill + `3px` orange bar), composer idle circular send button and inline model/reasoning pill, composer popovers (lifted above the textarea with neutral selection and clean headers), right dock tabs (flush `surface` tab + `2px` steel-blue top stripe), Settings navigation hover (`active` instead of tinted orange), Settings theme/style cards and `DEFAULT` badge, inline transcript model footer, and segmented control `2px` bottom orange indicator bars.

### 中文摘要

- **双界面风格与主题切换动画**：新增 **Claude Code 风格**（保留全部 18 套经典主题）与 **淬钢原型风格**（默认，独立 v5 布局 + 12 套专属主题预览卡）切换，并为全部主题与风格切换加入 320ms 平滑缓出过渡动画。
- **联网搜索升级**：扩充国内外免 Key 搜索引擎池（`Bing CN`、`360 搜索`、`百度`、`搜狗`、`Bing`、`DuckDuckGo HTML/Lite`、`Yahoo`、`Mojeek` 等），新增共享健康探测账本，自动优先调用最快可用引擎，自动跳过不可用/冷却/验证码/3xx/4xx 引擎（绝不绕过验证码）。
- **淬钢原型全页面精修**：逐页截图对齐顶栏、侧边栏、定时任务、对话底部、输入框及下拉菜单防遮挡、右坞标签与面板、设置导航/卡片/徽章以及分段控件底部 2px 热橙指示条。
- **本地语音与右侧边栏体验**：本地语音默认部署到软件安装目录，未开启或未配置时隐藏输入框麦克风按钮；关闭右侧边栏最后一个工具或网页标签时自动收起右栏。

## [0.21.21] - 2026-12-28

### Removed

- Completely remove **IDE mode** (`AppSettings::ide_mode`, titlebar toggle, `IdeTopBar`, `render_ide_file_explorer`, project-scoped session dropdown, and multi-window `ProjectWindowRegistry` / `WindowSlotMap`), restoring the streamlined single-window layout while retaining the Windows Explorer folder context menu (**Open in Quench**).

### Changed

- Remove the outer vertical scrollbar from the **Add AI Service** setup dialog on desktop widths so connection settings and both model panes adapt to the window height cleanly.
- Add **main-thread anti-freeze streaming throttling**: increase `spawn_pump` backlog pause (`2ms` → `8ms`), throttle `GlyphFramePulse` notifications, scale `RichCache::document` Markdown re-parse intervals for large outputs and unclosed code fences, and coalesce `live_progress_view` updates through a trailing flush timer.

### Fixed

- Require an active text selection before opening the timeline right-click copy menu, move the listener to `on_mouse_up(MouseButton::Right)` so inner file hyperlinks keep their own menu, copy full **Markdown** source via `SelectionFormat::Source` (for both `Ctrl+C` and context-menu **Copy**), switch the file-link context menu to `AnchoredPositionMode::Window`, and prevent right-click bleed-through across menu overlays and changed-file rows.
- Remove vertical slide offset jitter on `search_modal` and `dock-overflow-surface` entrance transitions (switching to pure opacity fades) and fix block-count indexing in `folded_active_turn_keeps_narration_attachments_and_approval_status_visible`.

### 中文摘要

- **彻底移除 IDE 模式**：删除单窗口 IDE 布局与多窗口 `ProjectWindowRegistry`，恢复精简的单窗口体验（保留资源管理器文件夹右键「在 Quench 中打开」）。
- **模型配置弹窗优化**：桌面宽度下移除「添加 AI 服务」弹窗最外层上下滚动条，自适应窗口高度一览无余。
- **主线程防卡死优化**：对事件泵回压、动画帧通知、大文本/未闭合代码块 Markdown 流式重解析及实时进度视图进行节流与尾合并刷新。
- **右键菜单与 Markdown 复制修复**：仅在框选文本后弹出右键菜单，不再抢占超链接右键菜单；`Ctrl+C` 与右键复制统一输出完整 Markdown（`SelectionFormat::Source`）；文件超链接菜单改为窗口坐标跟随鼠标，并修复菜单浮层与已修改文件行的右键事件穿透。
- **动效与测试修复**：移除搜索弹窗与工作区溢出菜单入场时的纵向位移抖动（改为纯透明度渐变），并修复折起活跃回合测试中的块数量计算。

## [0.21.20] - 2026-12-28

### Added

- Add Cursor-style **IDE mode** (`AppSettings::ide_mode`, toggled from the titlebar **IDE** button): switches the left slot to a dedicated project file explorer (reusing the manageable file tree with **Open folder / project** and refresh controls), keeps the agent chat on the right, and moves session switching to a top-bar dropdown **strictly scoped to the active project** (plus new chat in the current project and switch folder actions).
- Support **multi-window IDE mode** via an in-process `ProjectWindowRegistry`: different projects open in independent OS windows (`Quench — <project>`), while reopening the same project focuses its existing window (including normalized Windows path equivalence). Secondary windows omit duplicate tray icons, update checks, and placement persistence, and closing one only removes that window without quitting the remaining project windows.
- Add Windows Explorer folder and directory background context menu entry (**Open in Quench**, localized across all 13 installer languages) in `packaging/windows/quench.iss` (`HKA` registry keys, enabled by default as an optional installer task), with CLI `--open-folder` / positional folder parsing and atomic single-instance handoff (`open-folder-request.txt`).

### Changed

- Fresh installs now default **Live auto-expand active thinking** (`dialogue_display.follow_live_items`) to **enabled** and **Context usage display** (`context_usage_remaining`) to **Used** (`Some(false)`). Existing saved preferences are preserved unchanged.

### Fixed

- Position the timeline text right-click copy context menu using `AnchoredPositionMode::Window` with `snap_to_window_with_margin(8px)` so it follows the mouse cursor instead of anchoring at an offset relative to the scrolling timeline container.

### 中文摘要

- 新增参照 Cursor 的 **IDE 界面模式**（顶栏 **IDE** 按钮一键切换并持久化）：左侧为可拖拽调宽的文件资源管理器（带打开文件夹/项目与刷新按钮），右侧为 Agent 对话区；会话切换移至顶栏下拉浮层并严格限定在当前项目内（不会列出或切换其他项目的会话）。
- 新增 **IDE 模式多窗口支持**：不同项目可同时打开独立窗口，同一项目始终只保留一个窗口（重复打开直接聚焦已有窗口）；副窗口不重复创建托盘图标或执行自动更新检查，关闭副窗口不影响其他窗口。
- Windows 安装包与桌面端新增资源管理器文件夹及空白处右键菜单 **「在 Quench 中打开」**（支持冷启动与单实例交接打开/聚焦对应项目窗口）。
- 首次安装默认开启 **实时自动展开当前思考**，并将 **上下文用量显示** 默认设为 **已占用**（不影响已保存偏好的旧配置）。
- 修复时间线文本右键复制菜单未跟随鼠标位置的问题（改为窗口坐标系 `AnchoredPositionMode::Window` 定位）。

## [0.21.19] - 2026-12-28

### Added

- Add right-click context menu for selectable text across the conversation timeline (`assistant-message`, user prompt bubbles, thinking content, and tool console output) with localized **Copy** (`Ctrl+C` / `⌘C`), **Copy all text**, and **Select all** (`Ctrl+A` / `⌘A`), coexisting cleanly with artifact file-link menus.
- Add public English and Chinese benchmark reports ([`docs/BENCHMARKS.md`](docs/BENCHMARKS.md), [`docs/BENCHMARKS.zh-CN.md`](docs/BENCHMARKS.zh-CN.md)) linked from both READMEs, summarizing verified headless evaluation runs (`v0.21.9–v0.21.13-local` vs Codex CLI, partial Aider Polyglot/Exercism subset, `v0.21.0` vs Pi 1.11.0 baseline, and built-in `quench-eval` baseline).

### Changed

- Redesign sent user message image and file attachment rendering in `crates/quench-ui/src/views/timeline.rs`: display rounded image cards (`220×148` single / `108×84` grid) and compact click-to-open file cards (`EXT · parent_dir`) above the text bubble instead of raw `[Attached files]` path lists, while preserving the underlying prompt wire format and copy text.
- Shorten automatic background update check interval after a verified successful check from **6 hours** to **1 hour** (failed/unverified retries remain at 30 minutes).
- Increase `ListWorkspaceTree` indexing limit from `400` to `1200` files in `crates/quench-ui/src/bridge.rs`.
- Polish `@` conversation mention rows in the composer popover with a clean title and right-aligned `Chat · <id>` badge.
- Remove 12 internal planning/parity/audit markdown files (`SPEC.md`, `SPEC_EVAL.md`, `docs/PI_*`, `docs/QUENCH_*`, `docs/SETTINGS_PARITY.zh-CN.md`, `docs/SPEC_PARITY_V2.md`, `docs/PROJECT_OVERVIEW.zh-CN.md`, `docs/AGENT_RUN_INSPECTOR.md`).

### Fixed

- Allow `@` mention autocomplete immediately after CJK text, punctuation, brackets, and emoji (e.g., `阿文的保护@`), while still blocking ASCII word/email/URL characters (`email@domain.com`, `user:pass@host`, `@@`, `x@"a b`).
- Compact long conversation titles in inserted `@chat:` mention tokens to 12 characters with trailing punctuation trimmed, and ensure `RegisterConversationReference` registers the exact rendered token (`render_at_mention`).
- Support full-width Chinese colon `会话：` in conversation-only mention filtering, and prevent empty `@` mention popovers (`rows == 0`) from swallowing `Up`/`Down`/`Enter`/`Tab`.
- Wire missing `/export` slash command handler to `CommandAction::ExportMarkdown`, sync composer draft state on immediate slash commands (including `/clear`), move caret to end for argument commands (`/bg`, `/imagine`, `/freefall`, `/cua`, `/computer`), and reject Unicode/tab whitespace in `matching_slash_commands_for_locale`.
- Focus `TextViewState` on double/triple-click so `Ctrl+C` works immediately even when the composer textarea previously held focus.
- Linkify explicit in-workspace file paths (including gitignored or shell-generated files like `.run/*.zip`, `deploy/serve_frontend.py`, and `D:\...\job_analysis_deploy.zip`) while keeping Web/API routes, credentials, hashes, traversal paths, and out-of-workspace absolute paths as plain inline code; reveal archive/installer packages (`.zip`, `.tar`, `.gz`, `.7z`, `.exe`, `.msi`, etc.) directly in the OS file manager on left-click.

### 中文摘要

- **对话文本复制与右键菜单**：为助手回复（含段落、列表、行内代码）、用户气泡、思考正文与工具控制台补齐右键菜单（**复制** / **复制全部内容** / **全选**），并修复双击/三击后 `Ctrl+C` 焦点丢失问题。
- **文件超链接补全与归档定位**：支持将工作区内显式路径（含 `.gitignore` 忽略或命令行生成的文件，如 `job_analysis_deploy.zip`、`.run/*.zip`、`deploy/serve_frontend.py`）转为可点击超链接，严格排除 `/api`、`/jobs`、账号密码与越界路径；点击 `.zip`/`.exe` 等安装包直接定位到文件管理器，并将文件树缓存上限提升至 `1200`。
- **`@` 与 `/` 补全修复**：支持中文/标点/Emoji 后直接触发 `@`（如 `阿文的保护@`），精简长标题会话引用 token 至 12 字符并修复注册 token 不一致问题，兼容全角 `会话：`，空匹配不再吞按键；补齐缺失的 `/export` 处理、同步草稿、修复带参命令光标与 Unicode 空白判定。
- **发送附件卡片美化与更新间隔调整**：将图片与文件卡片移到用户气泡上方并精简展示（保留原始协议文本）；检查更新成功且元数据已验证后的自动检查间隔由 **6 小时**改为 **1 小时**。
- **仓库文档清理与公开评测**：移除 12 个内部规划/对比/督战文档，新增脱敏后的中英文公开评测报告 [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) 与 [`docs/BENCHMARKS.zh-CN.md`](docs/BENCHMARKS.zh-CN.md)。

## [0.21.18] - 2026-12-28

### Added

- Enable multimodal tool-result screenshot attachment across **all 4 provider protocols** (`Anthropic`, `OpenAiResponses`, `OpenAi` Chat Completions, and `GoogleGemini`), strictly gated on `supports_vision == Some(true)`:
  - `Message::to_openai()` (`crates/quench-core/src/conversation.rs`) serializes `Role::Tool` images as standard OpenAI `content` parts (`text` + `image_url`), leaving text-only tool messages unchanged.
  - `gemini::build_request()` (`crates/quench-core/src/llm/gemini.rs`) shares `inline_image_part()` between `Role::User` and `Role::Tool`, attaching sibling `inlineData` parts alongside `functionResponse`.
  - Updated `browser_cdp.rs` end-to-end tests and added `tool_images_project_as_content_parts_and_plain_string_when_empty`.
- Add `deepseek-flash` capability metadata entry (`128_000` context / `16_384` max output, `vision: false`, `tools: true`, `reasoning: true`) to `crates/quench-core/src/models.rs`.
- Politely wake lazy Chromium / Electron / QQNT UIA accessibility trees inside `computer_uia::win32::ui_tree()` by sending `WM_GETOBJECT(OBJID_CLIENT)` (with `SMTO_ABORTIFHUNG`) to the root window and `Chrome_RenderWidgetHostHWND` / `Chrome_WidgetWin_*` children when only `<= 2` shell nodes are visible, retrying after a brief settle delay (strictly background-only).

### Fixed

- Enable `DsmlStreamFilter` during `fresh_correction` retry steps (`!text_only_correction && (replay.is_none() || fresh_correction)`) in `crates/quench-core/src/runtime.rs`, closing the gap where leaked `<｜｜DSML｜｜ calls>` markup slipped through after a schema-validation retry. Add regression test `parses_doubled_fullwidth_bar_multiple_read_file_calls` in `crates/quench-core/src/llm/dsml.rs`.

### 中文摘要

- **修复重试轮 DSML 泄漏**：
  - 将 `runtime.rs` 中 `dsml_text_filter` 启用条件改为 `!text_only_correction && (replay.is_none() || fresh_correction)`，解决工具参数校验重试时 `<｜｜DSML｜｜ calls>` 绕过拦截直接吐到界面的问题；补充对应多调用回归测试。
- **四套 LLM 协议全部打通工具回传截图**：
  - 为 `OpenAi` Chat Completions（`Role::Tool` 多模态 `image_url` 分片）和 `GoogleGemini`（`functionResponse` 同级 `inlineData`）补齐工具截图回传；至此 `Anthropic`、`OpenAiResponses`、`OpenAi`、`GoogleGemini` 均支持（仍严格要求 `supports_vision == Some(true)`）。
- **补齐 `deepseek-flash` 能力表与 QQNT/Electron UIA 唤醒**：
  - 在 `models.rs` 补齐 `deepseek-flash` 能力条目（`128K/16K`、支持工具与推理）。
  - 在 `computer_uia.rs` 当顶层 `ui_tree` 仅返回 `<= 2` 个空壳节点时，后台发送 `WM_GETOBJECT(OBJID_CLIENT)` 唤醒 `Chrome_RenderWidgetHostHWND` 等子窗口并重扫（零前台干扰）。

## [0.21.17] - 2026-12-28

### Added

- Add a pure-Rust **Windows UI Automation (`IUIAutomation`)** background engine (`crates/quench-tools/src/computer_uia.rs`) using the workspace-cached `windows = "0.61.3"` crate (`Win32_System_Com`, `Win32_UI_Accessibility`) so both **Freefall** and **Cua** can perceive and act on modern apps without classic Win32 child `HWND`s (QQNT, VS Code, Chrome, Edge, Electron, WPF, Win11 Notepad).
  - Bounded `ControlViewWalker()` tree scanning with strict `IsPassword` redaction and smooth fallback to `EnumChildWindows`.
  - Background semantic actions resolved strictly within the bound window's own UIA subtree (works even when covered/behind other windows, never calls `ElementFromPoint` or `SendInput`): `InvokePattern`, `SelectionItemPattern`, `TogglePattern`, `ValuePattern::SetValue` (instant Unicode/CJK text entry), and `ScrollPattern::Scroll`.
- Add a second click-through, non-activating target highlight overlay (`Quench.AgentHighlightOverlay`) in `crates/quench-tools/src/computer_cursor.rs` rendering an anti-aliased rounded-rectangle border and faint translucent fill around targeted UIA controls (cyan for **Freefall**, violet for **Cua**, 480ms fade-out), and filter it from `list_windows()` and `is_driver_overlay()`.
- Add `click_with_outcome`, `type_text_with_outcome`, and `scroll_with_outcome` default methods to `DesktopBackend` so `dispatch_background_input()` returns structured `route` (`uia_invoke`, `uia_select`, `uia_toggle`, `uia_set_value`, `uia_scroll`), `effect`, `element_role`, and `element_label` metadata.

### Changed

- Tune virtual agent cursor timing for snappy Skydive-style responsiveness (`GLIDE_DURATION = 65ms`, `PULSE_DURATION = 320ms`, `IDLE_HOLD = 2200ms`, `FADE_OUT = 320ms`).
- Recognize UIA `"Document"` and `"ComboBox"` roles inside `is_text_control_class()` so `type_text(element_index=...)` works on Win11 Notepad, QQNT, VS Code, and Chrome editors while keeping password fields rejected.
- Gate non-Windows cursor rasterizer items (`computer_cursor.rs`) and `FreefallBackend::cursor_kind` (`computer_freefall.rs`) cleanly behind `#[cfg(any(windows, test))]` / `#[cfg(windows)]` (fixing Linux Clippy CI from `12ce307` and `b3f2a99`).

### Fixed

- Stop ancestor semantic invocation when `try_click_at()` encounters an editable control (`Edit`, `Document`, `ComboBox`) so clicking a search box inside a clickable card never invokes the outer card.
- Hard-reject password ancestors via `ControlFlow::Break(Err(...))` in `try_click_at()` and `try_set_text_at()`, and widen `try_scroll_at()` ancestor search depth from 6 to 10 for deep Electron scroll containers.
- Release `mem_dc` / `hwnd` cleanly on every failure path inside `LayeredCanvas::create()` and call `DestroyWindow(self.hwnd)` in `Drop`.

### 中文摘要

- **接入纯 Rust Windows UI Automation（`IUIAutomation`）后台语义引擎**：
  - 新增 `crates/quench-tools/src/computer_uia.rs`（复用已缓存 `windows 0.61.3`，零 `SendInput` / 零前台抢焦点 / 零外部二进制），让 **Freefall** 与 **Cua** 双引擎真正支持 **QQNT、VS Code、Chrome、Edge、Electron、WPF、Win11 记事本** 的语义控件树读取与后台直达操作（`Invoke` / `Select` / `Toggle` / `SetValue` / `Scroll`）。
  - 仅在绑定窗口自身 UIA 子树内命中（被其他窗口遮挡也能精准操作）；严格脱敏/拒绝密码框；执行后回传真实 `route` / `effect` / 控件角色与标签，减少无意义的截图 OCR 往返。
- **Skydive 风格高速虚拟光标 + 目标高亮框**：
  - `computer_cursor.rs` 动画提速至 `65ms` 滑行 + `320ms` 脉冲；新增穿透式目标高亮框 `Quench.AgentHighlightOverlay`（`Freefall` 青色、`Cua` 紫色，自动从 `list_windows` 屏蔽）。
- **深度复核修复**：
  - `is_text_control_class()` 补齐 `Document` / `ComboBox` 支持（解决 Win11 记事本 / QQNT / VS Code 文本输入被误拒）。
  - 修复点击输入框误触发外层卡片 `Invoke`、强化密码框祖先硬拒绝、滚动容器回溯深度扩至 10 层、补全 `LayeredCanvas` 资源释放。

## [0.21.16] - 2026-12-27

### Added

- Add a pure-Rust, click-through, non-activating Win32 virtual agent cursor overlay (`crates/quench-tools/src/computer_cursor.rs`) using `UpdateLayeredWindow` + `CreateDIBSection` premultiplied BGRA rendering (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`, `HTTRANSPARENT`). Distinct visuals distinguish **Freefall** (cyan pointer + `F` badge) and **Cua** (violet pointer + `C` badge) with smooth ease-out glide, click press/ripple (left/right/middle colors), typing halo pulse, scroll chevron tick, auto fade-out after 3.2s idle, and 0% CPU when hidden.
- Filter `Quench.AgentCursorOverlay` out of `list_windows()` and `is_driver_overlay()` so the virtual cursor window can never be targeted.

### Changed

- Distinguish `CuaRustBackend` (`crates/quench-tools/src/computer_cua.rs`) from `FreefallBackend` via `new_with_cursor(ComputerBackendKind::Cua)` and add window dimensions and element count metadata to Cua's `ui_tree` Markdown header.
- Post a leading `WM_MOUSEMOVE` before `WM_*BUTTONDOWN` in `computer_freefall::win32::click()` to refresh hover/hit-test state for WinForms, Qt, and Electron controls.
- Clarify in `ACP TAGS & STRICT VISIBILITY RULES` (`crates/quench-core/src/acp/rules.rs`) that bracketed markers such as `[acp-retain m00050]` are invisible internal bookkeeping and must never be emitted.

### Fixed

- Strip echoed bracketed ACP metadata tags (e.g. `[acp-retain m00050]`, `[acp-retain m00061]`, `[acp m00012]`, `[acp-keep b3]`) in both `strip_echoed_acp_tags()` and streaming `AcpTagStreamFilter` (`crates/quench-core/src/acp/refs.rs`) while strictly preserving legitimate CCR offload placeholders (`📦 [acp-stored #mNNNNN ...]`), Markdown links, and non-ref text. Add streaming and batch regression tests in `crates/quench-core/tests/acp.rs`.

### 中文摘要

- **新增纯 Rust 穿透式虚拟代理鼠标（`Freefall` & `Cua` 双引擎均支持）**：
  - 新增 `crates/quench-tools/src/computer_cursor.rs`（零新增依赖），基于 Win32 `UpdateLayeredWindow` + 预乘 BGRA 抗锯齿渲染，完全穿透鼠标事件、不抢焦点、不移动真实前台鼠标、空闲时 0% CPU。
  - **Freefall** 为青色箭头 + `F` 徽章，**Cua** 为紫色箭头 + `C` 徽章；支持平滑移动、点击波纹（左/右/中键分色）、输入光晕脉冲、滚动方向提示与 3.2s 后自动淡出。
  - 点击前先投递 `WM_MOUSEMOVE` 刷新 hover / hit-test 状态，提升 WinForms / Qt / Electron 后台点击命中率；`list_windows` 与 `is_driver_overlay` 自动跳过 `Quench.AgentCursorOverlay`。
- **拦截模型泄漏的方括号 ACP 标签（如 `[acp-retain m00050]`）**：
  - 扩展 `strip_echoed_acp_tags()` 与流式 `AcpTagStreamFilter`，剥离 `[acp-retain m00050]`、`[acp-keep b3]` 等模型臆造的内部记账标记并消除多余前导空格/换行；严格保留合法的 `📦 [acp-stored #mNNNNN ...]` 占位符与普通文本。
  - 同步更新 ACP 系统提示禁令并补充流式回归测试。

## [0.21.15] - 2026-12-27

### Added

- Add a streaming DeepSeek DSML tool-call interceptor and parser (`crates/quench-core/src/llm/dsml.rs`) wired into the agent runtime loop (`crates/quench-core/src/runtime.rs`), supporting spaced (`< | | DSML | | calls>`), fullwidth (`<｜DSML｜calls>` / `<｜DSML｜function_calls>`), and compact (`<|DSML|calls>`) variants while ignoring Markdown code fences/inline backticks and leaving normal streaming text unbuffered.
- Add `ensure_bound_pid` TOCTOU protection verifying `binding.pid == expected_pid` across all `bind_window` call sites in `crates/quench-tools/src/computer.rs`.

### Changed

- Refine `DEFAULT_SYSTEM_PROMPT` to encourage early minimal working implementations from stubs and strict fidelity to public API return/error contracts and valid edge inputs.
- Clarify in **Settings → Behavior** that toggling computer use applies to new sessions, and fix the notice tab reference (`设置 → 执行` → `设置 → 行为`).
- Update `ScreenshotTool`'s description to reflect background window-only capture on Windows.

### Fixed

- Intercept leaked DSML tool-call markup from model text instead of displaying raw tags, recover valid calls seamlessly with unique `dsml_<n>` IDs, normalize `ToolSearch` / `tool_search` (`tool_names` → `names`) to `activate_tools` only when `activate_tools` is advertised and no real `ToolSearch` exists, and trigger a bounded single system nudge when `ToolSearch` is leaked while all tools are already active.
- Distinguish already-active tools from newly activated tools inside `LazyToolSelector::handle_activate_call()` so requests like `activate_tools(["list_windows", "click"])` report `Already active (ready to call now)` even when unrelated MCP tools remain deferred.
- Enforce `ComputerUsePolicy::default().check_target(&window.app_name, &window.title)` before `ScreenshotTool::execute` (Windows & non-Windows), `UiTreeTool::execute`, and `read_exact_window_state`, closing a gap where password managers (`1Password`, `Bitwarden`, `KeePass`, `Keychain`) were blocked for input but still readable via screenshot or UI tree.
- Fix `native_tree_to_driver_json()` / `bound_element()` contract mismatches (`snapshot_id`, `element_index`, `element_token`, `screenshot_frame`), broaden `set_value` control matching to `is_text_control_class(role)` while keeping password rejection, fix the 1-based `element_index()` off-by-one, move the second `ui_tree` call in `dispatch_background_input()` into `spawn_blocking`, and fall back to built-in background `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` scrolling when `native_window_scroll::verify()` fails (fixes Electron/Chromium/Win11 apps).
- Unify `computer_freefall::win32::window_bounds()` to `GetWindowRect` for exact 1:1 pixel alignment with `PrintWindow`, guard `MAX_CAPTURE_DIM = 8192`, clamp/saturate pointer coordinates before `pack_lparam`, and block `"space"` key presses inside password fields.
- Classify gateway permission denial strings (`access denied`, `access_denied`, `无权访问`, `禁止访问`) as permanent errors in `crates/quench-core/src/error.rs` to fail fast without pointless retries.

### 中文摘要

- **拦截并修复模型泄漏 DSML 标记（如 `deepseek-flash` 输出 `< | | DSML | | calls>`）**：
  - 新增流式 DSML 解析器 `crates/quench-core/src/llm/dsml.rs` 并接入 `runtime.rs`：流式阶段即屏蔽原始标记，自动跳过 Markdown 代码块/行内反引号，正常完成且无结构化 `tool_calls` 时恢复为标准工具调用（全局唯一 `dsml_<n>` ID）。
  - 兼容 `ToolSearch` / `tool_search`（`tool_names` → `names`）归一化为 `activate_tools`；当所有工具已激活（无 `activate_tools`）时注入单次纠正提示让模型直接调用原工具。
  - `LazyToolSelector::handle_activate_call()` 区分“新激活”与“已处于激活状态”，避免误报 `No deferred tools matched`。
- **桌面控制安全加固与体验修复**：
  - 为 `ScreenshotTool::execute`（Windows/非 Windows）、`UiTreeTool::execute`、`read_exact_window_state` 补齐 `ComputerUsePolicy::check_target` 密码管理器拦截策略（`1Password`/`Bitwarden`/`KeePass`/`Keychain`）。
  - 在全部 4 处 `bind_window` 调用后增加 `ensure_bound_pid` 校验，防止窗口句柄 PID 复用（TOCTOU）。
  - 修复 `native_tree_to_driver_json()` 与 `bound_element()` 契约不一致、1-based `element_index` 越界、统一 `GetWindowRect` 坐标对齐、新增 `MAX_CAPTURE_DIM = 8192` 上限、阻止密码框 `space` 按键、为现代自绘窗口补充后台滚轮回退。
- **网关错误与提示细节**：
  - 识别 `access denied` / `access_denied` / `无权访问` / `禁止访问` 为永久错误快速失败；修正提示标签名 `设置 → 执行` → `设置 → 行为` 并说明开关对新会话生效。

## [0.21.14] - 2026-12-27

### Changed

- Enable `computer_use` by default across `AppSettings::default()`, legacy settings deserialization (`default_true`), and `AgentConfig::new()` (using the built-in background-only pure-Rust **Freefall** engine, with zero foreground mouse or focus interference).
- Remove the floating `"Press Esc to stop"` (`按 Esc 停止`) hint below the composer box while keeping the Esc stop shortcut and stable footer spacing intact.

### Fixed

- Propagate `settings.computer_use` inside `AppSettings::to_agent_config()` (which previously copied `computer_backend` while dropping `computer_use`, causing sessions created or resumed with an active model selection to report `controls_enabled = false / usable = false` even when enabled in Settings), and add a regression test covering default `true`, explicit `false`, and legacy JSON deserialization.

### 中文摘要

- **修复计算机使用已开启却不可用**：
  - 修复 `AppSettings::to_agent_config()` 漏传 `config.computer_use = self.computer_use;` 的问题（此前按会话模型创建/恢复时会退回默认值 `false`，导致 `computer_driver_status` 一直返回 `controls_enabled=false / usable=false`）；补充对应回归单测。
- **计算机使用默认开启**：
  - `AppSettings::default()`、旧配置缺省反序列化（`default_true`）以及 `AgentConfig::new()` 均默认开启 `computer_use`（默认走内置纯 Rust **Freefall** 后台引擎，不影响前台鼠标与焦点；用户显式关闭为 `false` 仍会被保留）。
- **界面精简**：
  - 移除输入框下方的「按 Esc 停止」提示文案（Esc 停止快捷键功能保持不变，底部边距保持稳定不抖动）。

## [0.21.13] - 2026-12-27

### Added

- Port the pure-Rust **Freefall** background desktop-control engine (`crates/quench-tools/src/computer_freefall.rs`, MIT License) as Quench's default computer-use backend alongside a pure-Rust built-in **`Cua`** backend (`crates/quench-tools/src/computer_cua.rs`), removing any dependency on external Python or `cua-driver` binaries on Windows.
- Add a pure-Rust minimal PNG encoder (`crates/quench-tools/src/computer_png.rs`) backed by `flate2` + IEEE CRC-32 for off-screen `PrintWindow` window captures, plus a shared backend trait and privacy/password-redaction helpers (`crates/quench-tools/src/computer_backend.rs`).
- Enforce strict background-only isolation across both backends: every action binds to `(hwnd, pid, start_time)` (`GetProcessTimes`), refuses password controls (`ES_PASSWORD` across Win32/WinForms/VCL/RichEdit), refuses modifier chords (`ctrl`/`alt`/`shift`/`win`), never captures the full desktop, and never calls `SetCursorPos`, `SendInput`, `mouse_event`, `SetForegroundWindow`, or `BringWindowToTop`.
- Add `computer_backend` (`freefall` default / `cua`) to `AppSettings` and `AgentConfig` with a backend selector in **Settings → Execution**, and add `/freefall`, `/cua`, and `/computer` composer slash commands for direct manual text invocation alongside model tool calls.

### Changed

- Update `DEFAULT_SYSTEM_PROMPT` and `TurnLoopGuard::render_hint()` to emphasize extreme/boundary inputs (empty, duplicate, adjacent, min/max overflow, invalid types including booleans for numeric inputs, negative/out-of-range values) and direct public API contract parity with UI handlers rather than rushing completion immediately after a first green run.

### Fixed

- Classify positional `git branch <name>` (e.g. `git branch example-local`, `git branch feature main`) without explicit listing/query flags as `Mutating` instead of `ReadOnly`, and guard `-t`/`--track`/`--create-reflog`.
- Upgrade `workspace_state_fingerprint` to full-content hashing up to `512 KiB` per file (`32 MiB` total), catching middle-of-file same-size rewrites with restored `mtime` (e.g. `128 KiB` files), and return `None` (`[Verification status unknown]`) whenever coverage is incomplete rather than silently sampling only file edges.

### 中文摘要

- **纯 Rust 内置双后台计算机操控引擎（零 Python、零外部二进制）**：
  - 直接移植 `walidboulanouar/freefall`（MIT）纯 Rust Windows 后台引擎作为**默认**引擎（`Freefall`），同时内置纯 Rust 重构的 `Cua` 引擎（`Cua (Rust)`），不再依赖外部 `cua-driver.exe`。
  - 新增基于 `flate2` + IEEE CRC-32 的纯 Rust PNG 编码器与统一 `DesktopBackend` 契约层，覆盖密码框识别（`ES_PASSWORD`）与 `ui_tree` 脱敏（`[password redacted]`）。
  - 两种引擎均严格遵循**零前台鼠标/焦点干扰**红线：每次操作校验 `(hwnd, pid, start_time)` 防 PID 复用，截图仅使用 `PrintWindow`（禁用全屏回退），输入仅走 `PostMessageW`（禁止 `SetCursorPos`/`SendInput`/`SetForegroundWindow` 与后台修饰键组合）。
  - 支持**模型直接工具调用**与**手动输入文字调用**（新增 `/freefall <指令>`、`/cua <指令>`、`/computer <指令>`），并在「设置 → 执行」提供默认引擎切换。
- **评测修复（基于 `v0.21.12` 复测报告）**：
  - 系统提示词与 `TurnLoopGuard` 提醒收尾前覆盖极值/边界/非法类型（含布尔值）及直接公共 API 合同（与 UI 路径保持一致），不再仅因首次跑通就催促结束。
  - 修复 `git branch example-local` 等无列举参数的位置分支创建命令误判为 `ReadOnly` 的问题（改为 `Mutating`）。
  - `workspace_state_fingerprint` 升级为单文件 `≤512 KiB`（总计 `32 MiB`）全量内容哈希，完整捕获 `128 KiB` 文件中间等长改写 + 恢复 `mtime`；超限或覆盖不完整时直接返回 `None` 保守标记 `[Verification status unknown]`。

## [0.21.12] - 2026-12-27

### Added

- Highlight verified available updates directly on the bottom-left sidebar version badge (`● v<version> ↑`) with a VSync breathing dot (`reduce_motion`-aware), `status_ok` styling once staged and ready to install, 9-language tooltips showing exact target version and download progress, and click-through to **Settings → About & Updates**.
- Add bounded metadata + content fingerprinting (`workspace_state_fingerprint`) for unclassified `Other` shell commands so silent filesystem mutations — including same-size rewrites with restored `mtime` — invalidate prior green verification, while oversized/unreadable workspaces conservatively transition to `[Verification status unknown]`.

### Fixed

- Close shell exit-code masking gaps in `classify_shell_command` using quote-aware AND/OR statement splitting (`split_shell_segments`) and unconditional `pipefail` tracking (`pipefail_toggle`): un-`pipefail`ed pipes (`cargo test 2>&1 | tail -n 20`), `||` fallbacks/skips (`cargo test || true`, `true || cargo test`, `failing && echo done || true`), trailing commands (`cargo test; echo done`), background `&`, and conditional/subshell `set -o pipefail` (`true || set -o pipefail; ...`, `false && ...`, `echo | ...`, `... | cat`, `... || true`) are conservatively classified as `Other`.
- Invalidate prior green verification on failing `Mutating` commands (without resetting stall/failure counters) and expand mutation detection to cover `python3`/`pathlib`/`os` (`.unlink(`, `os.remove(`, etc.), Node `fs` (`rmSync`, `unlinkSync`, etc.), `git` mutating subcommands, and mutating flags on otherwise-readonly verbs (`find -delete/-fprint/-exec`, `git branch -D`, `git diff --output=...`, `rg/grep --pre=...`).

### 中文摘要

- **左下角版本号更新提示**：
  - 自动检查发现**已校验**的新版本时，侧边栏左下角版本号会升级为紧凑高亮胶囊 `● v<当前版本> ↑`（遵循 `reduce_motion` 的原生 VSync 呼吸动画；安装包校验就绪时切换为绿色），适配 `220px` 窄侧栏且不挤压「设置」按钮。
  - 悬停 Tooltip 与无障碍标签覆盖 9 种语言，显示具体目标版本号与下载进度；点击直接跳转 **设置 → 关于与更新**。未校验镜像提示不会误亮点。
- **P0 验证分类器与工作区指纹加固（连续复测达到 14/14 代码正确、14/14 限时正确、0 超时）**：
  - 修复引号感知的 POSIX AND/OR 语句切分与无条件 `pipefail` 跟踪：未受 `pipefail` 保护的管道、`||` 回退/短路（含 `&& echo done || true`）、后续分号/换行命令、后台 `&`，以及被 `||`/`&&`/管道子壳/错误掩盖的 `set -o pipefail` 均保守降级为 `Other`，不再误置绿灯。
  - 失败的 `Mutating` 命令同样清除旧绿灯（且不重置失败/停滞计数）；补齐 `pathlib`/`os`（`.unlink(`、`os.remove(` 等）、Node `fs`、`git` 变更子命令，以及 `find -delete/-fprint/-exec`、`git branch -D`、`git diff --output=...`、`rg/grep --pre=...` 等伪只读命令写副作用识别。
  - 对未知 `Other` 命令执行前后计算有界元数据+内容指纹（`≤64 KiB` 全量哈希，超大文件首尾采样），捕获等长且恢复 `mtime` 的改写；扫描超限（>2000 项）或失败时保守标记 `[Verification status unknown]`，不再静默保留绿灯。

## [0.21.11] - 2026-12-26

### Added

- Add `ghproxy.net` as a third public unauthenticated GitHub release mirror (`MIRRORS = ["gh-proxy.org", "gh-proxy.com", "ghproxy.net"]`) ranked by real measured throughput.
- Add conservative shell command classification (`ShellCommandKind`: `ReadOnly`, `Verify`, `Mutating`, `Other`) with quote-aware redirection parsing in `TurnLoopGuard` so only real test/build/lint commands mark verification green or clear failure state, while file-mutating shell commands conservatively invalidate prior green checks.

### Changed

- Bypass the Windows system proxy first for public unauthenticated updater mirror hosts in `System` mode (with bounded `1.8s`/`3s` direct timeout and automatic fallback on network error or `403`/`429`/`5xx` status) while keeping `github.com` routed through the system proxy.
- Replace blind round-robin segment dispatch in `download_parallel` with live EWMA throughput-aware selection capped at 1 concurrent connection per distinct host when multiple routes are healthy, shrink segments from `1 MiB` to `512 KiB`, and raise slow-route failover threshold from `16 KiB/s` to `32 KiB/s`.

### Fixed

- Stop repeated identical passing verification commands from inflating `verified_commands_at_epoch` or falsely triggering strong convergence hints, and cover all counterexamples (`edit -> ls/cat/echo`, `green -> shell write`, `fail -> exit-0 read-only`, duplicate passing tests, quoted `>` comparisons).

### 中文摘要

- **更新下载器实测大幅提速**：
  - 在默认的「系统代理」模式下，公开无鉴权镜像源自动优先直连（避开代理导致 `gh-proxy.com` 跌至 `3 KB/s`、`gh-proxy.org` 被腰斩的问题），限时 `1.8s/3s` 且在直连失败或返回 `403`/`429`/`5xx` 时自动回退系统代理；官方 `github.com` 仍走系统代理。
  - 新增 `ghproxy.net` 独立镜像源（按实测速度排序：`gh-proxy.org`、`gh-proxy.com`、`ghproxy.net`）。
  - 并发 Range 调度由无差别轮询改为「按源限 1 路并发 + EWMA 实时吞吐优先派发」，避免单源多连触发限流；分片从 `1 MiB` 缩小为 `512 KiB`，慢源熔断阈值提高到 `32 KiB/s`。
- **P0 验证绿灯语义加固（基于 2026-12-26 `v0.21.10` 对比评测）**：
  - `TurnLoopGuard` 新增保守的 `ShellCommandKind` 分类器与单/双引号感知重定向检测：`ls`、`cat`、`echo` 等只读或未分类 `exit 0` 命令不再误置绿灯或清除失败状态；含写入/重定向的 Shell 命令自动失效旧绿灯（`shell_write_invalidated`）；重复运行同一条已通过测试仅提示 `[Reuse hint]` 而不再虚增已验证计数。

## [0.21.10] - 2026-12-26

### Added

- Add end-to-end `Supplement` parity with `UserMessage`: atomic `UserCommand::WithdrawSupplement` (move back to queue, withdraw & edit, or discard from `注入中` rows), `SessionStore::fork_at_user_entry` supporting Edit/Branch on mid-turn supplements, top-level timeline splitting, and identical user-bubble styling with a subtle `补充` pill.
- Add session-level queue persistence in sibling `queued-prompts.json` (`PersistedQueuedPrompt`, `BridgeCommand::SaveQueuedPrompts`, `BridgeEvent::QueuedPromptsLoaded`, cleanup on delete, sync flush on shutdown) while downgrading in-flight `SupplementPending` entries to `held = true` on restart.
- Add draft-swap editing (`swap_queued_prompt_with_draft`), smooth wheel scrolling + drag-to-reorder (`move_queued_prompt`, `2×3` grip handle, drop highlight), contextual tray status hints, live pulsing `注入中` status dots, rounded left accent bars, and full-text/attachment hover tooltips on the queue/steer tray.
- Add native VSync (`60–240Hz+`, honoring `reduce_motion`) slide/disclosure/scrim transition animations across `composer`, `settings`, `settings_skills`, `settings_management`, `settings_mcp_cards`, `settings_studio`, `terminal_panel`, `worktree_drawer`, `agent_runs`, `sidebar`, `top_bar`, `rewind_modal`, `search_modal`, `shortcuts_overlay`, and `app` overlays/toasts.
- Add smart multi-image optimization (`MAX_IMAGE_EDGE = 2048`, `750 KiB` soft target for opaque photos, lossless PNG kept for compact UI screenshots and alpha PNGs) and EXIF orientation auto-correction before encoding.
- Add evidence-driven verification convergence & batching soft hints to `TurnLoopGuard` (`[Verification green]`, `[Verification green at current state]`, `[Reuse hint]`, `[Verification invalidated]`, and `[Efficiency hint]` after 4+ sequential shell commands with no edits yet), motivated by the 2026-12-26 lightweight Codex comparison.

### Changed

- Keep opaque JPEG/WebP re-encodes in JPEG instead of inflating to PNG during resize or EXIF correction.
- Classify permanent image/payload rejection messages (e.g. `payload too large`, `too many images`, `unsupported image`, Chinese equivalents) as non-retryable so requests fail fast instead of spinning through the retry budget.
- Surface bounded localized retry reasons in the composer retry pill (`HTTP xxx`, `响应超时（Ns 无数据）`, `网络连接或上传中断`, `响应流提前中断`, `流式数据帧异常`, `模型返回空响应，正在重试`, `服务临时中断`).

### Fixed

- Fix queue `↑`/`↓` arrow visibility to track visual `fifo_rank` instead of raw vector index, and update `promote_queued_prompt`/`demote_queued_prompt` to skip `Held` and `SupplementPending` entries.
- Fix `swap_queued_prompt_with_draft` preserving the slot's `Held` vs. `Queued` delivery state, persist `dispatch_supplement` send failures and restored steer drafts, and use the deduplicated queue `id` in `BridgeEvent::QueuedPromptsLoaded`.

### 中文摘要

- **排队与「补充」全链路完善（参照 Claude Code / Codex Desktop）**：
  - 新增 `WithdrawSupplement` 原子撤回（支持「撤回并转为排队 / 撤回并编辑 / 撤回取消」）、`fork_at_user_entry` 让 `补充` 与普通用户消息具备同等的 **复制 / 编辑 / 分支** 能力，并将 `补充` 提升为时间轴顶层独立气泡。
  - 新增会话级队列持久化 `queued-prompts.json`（重启时将 `注入中` 降级为 `未发送`，避免静默重放新回合）；支持与当前草稿无损交换编辑、平滑滚轮与拖拽重排（`2×3` 点阵把手 + 插入高亮）。
  - 托盘头部补充状态引导（`完成后自动发送` / `已暂停自动发送` / `待发送`）、圆角左状态竖条、`注入中` 脉动圆点与完整正文/附件 Tooltip；修复 `fifo_rank` 排序箭头错位、`Held` 槽位交换状态继承、发送失败/回填未落盘及启动恢复 ID 去重问题。
- **全仓高刷 VSync 过渡动画补齐**：
  - 补齐输入区排队/附件/图片/按钮（`注入本轮`、`停止`）、设置页技能分组/项目卡片/MCP 卡片/模型高级参数/原始 JSON 折叠区、语音/更新/反馈横幅、终端子标签/Shell 选择/后台日志、右侧工作区各面板、后台任务、侧边栏菜单、顶栏状态以及全部弹窗/遮罩/Toast 的原生 VSync 过渡动画（尊重系统 `reduce_motion`）。
- **多图上传与重试诊断修复**：
  - 新增 `MAX_IMAGE_EDGE = 2048` 与 `750 KiB` 软目标智能缩放压缩（保留小图与透明 PNG 无损；不透明 JPEG/WebP 重编码不反向膨胀成 PNG），并自动应用 EXIF 旋转纠偏避免手机实拍图横置/倒置。
  - 补齐永久性图片/请求体错误识别，避免无效重试；重试栏完整展示安全本地化原因（HTTP 状态码、超时秒数、网络上传中断、流中断、空响应等）。
- **Agent 收敛与效率优化（基于 2026-12-26 轻量对比评测）**：
  - `TurnLoopGuard` 新增基于 `write_epoch` 的软约束提示：编辑通过验证后提示收敛、重复运行已通过验证提示复用、≥3 次通过验证提示停止冗余检查、再编辑后自动提示验证已失效，以及零改动连续 ≥4 次 Shell 调用时提示合并只读检查。

## [0.21.9] - 2026-12-26

### Added

- Add privacy-safe structured agent diagnostics (`crates/quench-core/src/diagnostics.rs`, `tracing` target `quench::trace`) emitting truncated SHA-256 hashes, tool/loop-guard actions, and pre-flight vs. provider-reported token budget attribution without storing raw prompts, paths, outputs, or secrets.
- Add post-write `after_sha256` and `changed` digest metadata to `edit_file` and `write_file` outputs so the runtime can verify objective file-state progress even without a snapshot store.
- Add per-step pre-flight serialized request budget checking (`estimate_request_budget`, CJK-aware message tokens + tool JSON schema bytes + framing overhead + output reserve), single-turn pair-safe step compaction (`find_step_boundary_split` / `hard_trim_within_turn`), outbound oversized tool-output clipping (`trim_oversized_tool_results_view`), and usage overrun attribution (`check_usage_budget` / `OverrunAttribution`).
- Add multi-route parallel Range segment download (`1 MiB` segments, up to 4 concurrent work-stealing workers) to the updater with strictly contiguous resumable prefix writes, automatic route disabling when `Range` is ignored, low-speed failover watchdog, and full SHA-256 verification before install staging.
- Show smoothed live transfer speed (`KiB/s` / `MiB/s`) inside the Settings update download progress row.
- Add Claude Code / Codex Desktop style queue & steer UX: visible in-flight `Ctrl+Enter` supplements (`active_pending_supplements()` kept strictly outside the FIFO queue), dual **Steer** / **Queue** toolbar buttons when busy, `Ctrl+Shift+Enter` (`⌘+Shift+Enter`) queue chord, distinct `#N` / `Steering` / `Not sent` status pills, separated `+N` attachment badges, and a **Clear** button (`clear_queued_prompts`) preserving in-flight items.

### Changed

- Upgrade `TurnLoopGuard` to require objective progress: no-op writes (`changed == false`) and A→B→A write oscillations no longer clear stall counters; command output fingerprinting normalizes timestamps, elapsed durations, and hex addresses; stalled edit→test cycles clear only when a command passes or its normalized failure output changes; unmistakable stuck loops terminate cleanly with `[无进展循环保护已暂停]` instead of spinning to the step cap.
- Fix ACP mid-turn token tracking so `reported_tokens` advances from the last provider usage plus deltas of appended messages instead of dropping to `None`.
- Upgrade updater route ranking (`routes::ranked`) from a 1-byte `bytes=0-0` TTFB probe to a bounded throughput probe (up to `128 KiB`), and tighten HTTP `read_timeout` from `20s` to `12s` with an `8s` segment idle timeout.
- Make `Ctrl+Enter` (`⌘+Enter`) universally send when idle (regardless of `enter_to_send`) and steer when busy (gracefully falling back to the FIFO queue during turn transitions).

### Fixed

- Align timeline `Supplement` rows flush right with `UserMessage` by honoring `ctx.embedded_assistant` to avoid double `centered_row` `24px` right-edge padding, and restore the same three action buttons (**Copy**, **Edit**, **Branch**) right-aligned under the bubble.

### 中文摘要

- **Agent 核心加固（基于 2026-12-26 Terminal-Bench-2.1 中期测评）**：
  - 每步请求发送前执行完整预检预算评估（CJK 感知消息 + 工具 JSON schema + 框架开销 + 输出预留），新增单轮长任务配对安全压缩（`find_step_boundary_split` / `hard_trim_within_turn`）、出站超大工具输出头尾裁剪与发送前超限拦截（`[预算保护已暂停]`）。
  - 修复 ACP 单轮中途消息增长后丢弃 provider 真实用量的缺陷，新增 `check_usage_budget` 超限归因与隐私安全 `quench::trace` 结构化诊断轨迹（不含原始提示词、路径、输出与密钥）。
  - `edit_file` / `write_file` 输出补充 `after_sha256` 与 `changed` 摘要；升级 `TurnLoopGuard` 基于客观进展判定，识别无变化写入、A→B→A 往复回退、去噪后的重复失败修改→测试循环，并在明确死循环时优雅暂停（`[无进展循环保护已暂停]`）。
- **更新下载提速**：
  - `routes::ranked()` 升级为最多 `128 KiB` 的吞吐测速优选；新增多源并发 `1 MiB` Range 分片下载（最多 4 路工作窃取、严格连续前缀断点续传、低速看门狗自动切源、自动禁用忽略 `Range` 的源、落盘前完整 SHA-256 校验）。
  - HTTP `read_timeout` 收紧至 `12s`，设置页更新进度条补充平滑实时下载速度（`KiB/s` / `MiB/s`）。
- **排队与 `Ctrl+Enter` 交互完善（参照 Claude Code / Codex Desktop）**：
  - `Ctrl+Enter`（`⌘+Enter`）空闲时统一立即发送，运行中触发「注入本轮」（轮次切换时平滑降级加入队列）；新增 `Ctrl+Shift+Enter` 键盘排队快捷键与宽工具栏「注入本轮」快捷按钮。
  - 直接注入请求立即显示在待发送条中（`注入中` 强调徽章，严格独立于 FIFO 队列），重构 `#N` / `注入中` / `未发送` 状态胶囊、独立 `+N` 附件徽章与「清空队列」按钮。
- **时间线「补充」气泡对齐与三按钮**：
  - 修复 `Supplement` 在 `render_assistant_turn` 内被 `centered_row` 重复包裹导致的 `24px` 右侧缩进，现在与普通用户消息像素级右对齐，并统一展示 **复制、编辑、分支** 三个按钮。

## [0.21.8] - 2026-12-26

### Added

- Add reusable VSync-driven smooth wheel momentum scrolling (`SmoothWheelState`, `smooth_wheel_canvas`, `smooth_wheel_overlay` in `motion.rs`) and enable it across the sidebar session list (`session-list`), Settings navigation rail (`settings-nav-scroll`), Settings body (`settings-body-scroll`, deferring to inner scrollable model panes), and both provider model configuration lists.

### Changed

- Upgrade transcript wheel scrolling (`timeline_scroll.rs`) to shared silky constants (`WHEEL_LEADING_FRACTION = 0.08`, `WHEEL_DECAY_TAU = 0.088s`, `WHEEL_STOP_PX = 0.15`, velocity clamp `(vp_h * 1.8).max(960.)`), eliminate the jarring 22% cold-start lunge, keep frame scheduling active whenever `armed || remaining != 0.`, and notify `MessageScrollerState` directly instead of calling full-window `window.refresh()` on every scroll tick.
- Tighten `StreamRevealPacer` (`INITIAL_SLICE_CHARS = 3`, `MAX_STEP_CHARS = 3`, `LINE_BREAK_PAUSE = 55ms`, `75..210 chars/s`), gracefully drain remaining lines after a fast model sends `TurnCompleted` instead of dumping multiple lines in one frame, unify `is_revealing` across `RichCache::document` / `reply_text_motion` / `wrap_stream_height_glide` (`tau = 65ms`), and pace collapsed live thinking excerpts (`thinking-excerpt-pacer-*`) left-to-right line-by-line.
- Retain the active thinking row's `ProgressDocument` entity while `active && show_thinking` so folding and re-expanding a live streaming thought performs only an O(delta) update instead of destroying and synchronously re-parsing the entire Markdown AST; also cache thinking header `title_width` shaping.
- In `follow_live_items` mode, re-expanding an actively streaming thinking block clears any sticky pin (`set_process_disclosure_with_follow_live` / `toggle_reasoning_with_follow_live`) so it still auto-collapses smoothly once streaming finishes.

### Fixed

- Fix the Windows exit deadlock (`Quench (未响应)`) caused by a three-thread cycle (`UI thread -> TokioAgentBridge::drop::join -> BrowserHost::drop::join -> WebView2 SendMessage -> UI thread`):
  - Add `QuenchApp::begin_confirmed_exit` (used by both the in-app exit modal and titlebar close) to move `TokioAgentBridge::shutdown()` off the UI thread so the Win32 message pump stays responsive during teardown, bounded to `2.5s` before `window.remove_window()` + `cx.quit()`.
  - Replace unbounded `thread.join()` in `TokioAgentBridge` (`3s` timeout) and `BrowserHost` (`2s` timeout) with bounded waits and replace `drop(runtime)` with `runtime.shutdown_timeout(Duration::from_millis(500))`.
- Fix `StreamRevealPacer` misclassifying a single-character `\n` slice as a blank line and skipping `LINE_BREAK_PAUSE`.

### 中文摘要

- 新增统一原生 VSync 平滑滚轮引擎（`motion.rs`：`WHEEL_LEADING_FRACTION = 0.08`、`WHEEL_DECAY_TAU = 0.088s`、`WHEEL_STOP_PX = 0.15`），全面接入：
  - 主时间线（消除首帧 22% 猛蹿与 36ms 骤停，连续滑行不漏帧，并用局部 `cx.notify()` 替代每帧全窗 `window.refresh()`）。
  - 侧边栏会话列表、设置页左侧导航 / 正文（自动避开内层模型列表）以及模型目录/配置双列表。
- 彻底修复流式输出突然弹出多行与缩略行跳变：
  - 高速模型提前 `TurnCompleted` 封口时，继续逐行左→右平滑排空（每帧 `<= 3` 字、遇 `\n` 严格停顿 `55ms`），不一次性倾倒多行；同时统一 `is_revealing` 推迟文件链接改写与高度裁剪解除（`wrap_stream_height_glide` 缓动优化为 `65ms`）。
  - 折叠态思考缩略行（`thinking-excerpt-*`）接入独立逐字节奏控制器，左→右逐字流畅滚动。
  - 修复单字符 `\n` 落帧时被误判为空行而跳过行尾停顿的问题。
- 优化实时思考折叠体验：
  - 流式思考期间保活 `ProgressDocument` 并缓存标题测量宽度，消除折叠再展开时的全量同步重解析卡顿。
  - 开启「实时自动展开当前思考」时，流式思考中先折叠再重新展开不会写入持久置顶标记，思考结束后仍会自动平滑折叠。
- 修复点击退出确认弹窗「退出」后窗口卡死未响应（`UI → tokio → WebView2 BrowserHost → UI` 三线程死锁）：新增 `begin_confirmed_exit` 后台关闭流程保持 UI 消息泵畅通，并为 `TokioAgentBridge`（`3s`）、`BrowserHost`（`2s`）与 Tokio Runtime（`500ms`）补齐有界超时退出。

## [0.21.7] - 2026-12-26

### Changed

- Refine **Auto-expand active thinking** (`DialogueDisplay::follow_live_items`): remove automatic expansion for tool calls so tool rows always stay collapsed by default (manual expand/collapse still works normally), and update ZhCn/ZhTw/En labels and help text accordingly.
- Tune `DisclosureMotion` curves to snappy `240ms` open / `190ms` close cubic `ease-out` so collapse begins moving visibly on frame 1 without a dead freeze and open no longer wastes tail frames on sub-pixel movement.
- Upgrade `DisclosureMotion::body_with_rows` collapse preview from a faint 6%-opacity box (capped at 6 bars) to a lightweight, GPU-cheap, non-interactive shrinking rail with up to 24 proportional horizontal bands (zero text layout, zero hitboxes, zero `debug_selector`s), so manual and auto-collapses of both short and tall turns read clearly at full native refresh rate.
- Tighten `StreamRevealPacer` (`INITIAL_SLICE_CHARS = 3`, `MAX_STEP_CHARS = 4`, `90..240 chars/s`) with strict `\n` line-break stops and a brief `45ms` pause between lines, and widen `gpui-base` wave budget (`GLYPH_FADE = 360ms`, `GLYPH_STAGGER = 8ms`, 46-unit budget) so coalesced background Markdown parses still cascade smoothly left to right line by line.
- Add `wrap_stream_height_glide`, a refresh-rate-independent exponential height glide (`tau = 55ms`) around live streaming replies so line breaks, wraps, lists, and code blocks expand smoothly instead of snapping vertically in a single frame.

### Fixed

- Eliminate redundant per-frame `scroller.remeasure_items` callbacks during disclosure animations (`needs_boundary_remeasure()` only fires on cold measurement and final settle), cutting callback churn in half (`cb=2 -> cb=1`) and eliminating per-frame `SumTree` rebuilds and duplicate scroll notifications.
- Cache prepared `args_md`, `console_str`, and `output_md` `SharedString` values per tool row in `render_tool_step`, eliminating per-frame JSON re-parsing, string clamping, and allocations during tool/turn expand animations while hitting `TextViewState::set_element_text`'s O(1) pointer fast path.
- Skip retroactive `linkify_artifact_markdown` rewrites while actively streaming (`CachedDocument::active`) so newly completed filenames no longer break `strip_prefix()` inside `gpui-base` and flash the entire reply opaque via `note_replace()`. Artifact links are still generated cleanly as soon as the message seals.

### 中文摘要

- 将 **「实时自动展开当前思考和工具」** 调整为 **「实时自动展开当前思考」**：工具调用始终保持折叠（仍可手动点击展开），同步更新简中 / 繁中 / 英文设置文案与说明。
- 优化思考 / 工具 / 轮展开折叠动画与帧率：
  - 消除动画中段逐帧重复调用 `scroller.remeasure_items` 导致的双回调（`cb=2 → cb=1`）、`SumTree` 重建与多余通知，仅在冷测量与落位帧同步一次高度。
  - 将展开/折叠调整为 `240ms / 190ms` 利落三次 `ease-out`，消除折叠前几帧静止与展开尾段空转；折叠时渲染零交互、零文字排版的轻量收缩条带预览（最多 24 条自适应填充长轮），保证手动与自动收起都清晰流畅。
  - 在 `render_tool_step` 中缓存 `args_md` / `console_str` / `output_md` 的 `SharedString`，消除动画期间逐帧 JSON 解析与字符串拷贝，命中 `TextViewState` O(1) 指针快速路径。
- 彻底优化流式输出动画：
  - 收紧 `StreamRevealPacer`（首帧 `3` 字、每帧最多 `4` 字、`90..240 chars/s`），遇 `\n` 严格停在行尾并短暂停顿 `45ms`，配合拉宽至 `360ms / 8ms`（46 单位错峰预算）的渐显波浪，防止后台 Markdown 解析合并后整块闪出。
  - 流式期间跳过回溯式 `linkify_artifact_markdown` 改写，避免破坏 `strip_prefix()` 触发 `note_replace()` 闪白重置动画；封口完成后再生成可点击文件链接。
  - 新增 `wrap_stream_height_glide`（帧率无关 `55ms` 指数缓动），消除换行、折行与代码块展开时的单帧硬跳。

## [0.21.6] - 2026-12-25

### Added

- Add an opt-in **Auto-expand active thinking and tools** mode (`DialogueDisplay::follow_live_items`, searchable in Settings -> Conversation): automatically expands streaming thinking blocks and running tools while live, then smoothly collapses each to a concise summary as soon as it finishes. Manual expand/collapse choices always take priority.
- Add smooth one-shot arrival animations for freshly pushed live thinking blocks and tool call rows (`fresh_items` transient tracker, 12px upward glide + smoothstep fade + soft fading accent/running tint, never replayed on history loads or session switches), plus initial-mount unfurl support (`DisclosureMotion::sample_with_initial_open`) so newly arriving auto-expanded rows glide smoothly from `0 -> natural_height`.
- Add display-side VSync `StreamRevealPacer` with a refresh-rate-independent fractional `carry` accumulator: slices bursty or coalesced streaming deltas into `<= 14` Unicode characters per frame so `gpui-base`'s `stream_fade` never drops per-word/CJK staggering to zero, ensuring silky left-to-right sequential reveal at identical wall-clock speed across 60Hz, 120Hz, 144Hz, 240Hz, and 360Hz+ displays without delaying underlying state, copy, or completion.

### Changed

- Move the per-turn modified-files summary card (`render_turn_changes_summary`) out of the process fold to right below the final answer summary as a **collapsed-by-default** card using `DisclosureMotion`. Expanding reveals clickable file chips where left-click opens the file for review in the right panel/browser and right-click opens the full `file_link_menu` (open in right panel, preview in browser, open with default/other app, open in editor, reveal in explorer/folder).
- Upgrade `DisclosureMotion` open/close curves to `280ms` quartic `ease-out` (approximating `cubic-bezier(0.22, 1, 0.36, 1)`) with `8px` gentle downward unfurl and `220ms` quintic `smootherstep` close.

### Fixed

- Ensure `ToolCallRequested` collapses `reasoning_expanded` before calling `seal_streaming()` when `auto_collapse_thinking` is enabled, keeping thinking state consistent across tool transitions.
- Fix high-refresh-rate speed inflation in `StreamRevealPacer` (previously `.clamp(1, 14)` forced >= 1 char per frame on 144/240Hz+ monitors) while preserving full uncapped VSync frame pacing across the app.
- Keep `parse_windows_proxy_server` and Windows-only force-update helpers cleanly gated with `#[cfg(windows)]` / `#[cfg(any(windows, test))]` so all Linux CI jobs pass `-D warnings` cleanly.

### 中文摘要

- 新增 **「实时自动展开当前思考和工具」** 模式（`DialogueDisplay::follow_live_items`，可在 设置 → 对话显示 中开启并支持搜索直达）：思考中与工具执行中自动展开实时查看，完成后自动丝滑折叠为单行摘要；手动展开/收起始终优先。
- 新增思考块与工具调用的实时入场动画（上浮 `12px` + smoothstep 渐显 + 淡出强调色/运行色微光，不重播历史行），并增强 `DisclosureMotion::sample_with_initial_open` 使刚到达且默认展开的实时项从 `0 -> 实际高度` 平滑展开（展开 `280ms` 四次 `ease-out` / `8px` 下展，收缩 `220ms` 五次 `smootherstep`）。
- 新增纯展示层原生 VSync `StreamRevealPacer` 与小数累加器 `carry`：解决高速模型突发或事件合并导致大段文本整块闪出的问题（每帧最多推进 `14` 个 Unicode 字符，确保每行严格从左到右逐字柔和渐显），并在 60 / 120 / 144 / 240 / 360Hz+ 显示器上均顶满原生刷新率且保持一致流速，不影响底层数据、复制或完成态。
- 将「本轮修改文件」卡片从过程折叠内移到**结束总结正文下方**，默认折叠并接入平滑展开动画；展开后左键直接审阅（右侧面板/浏览器），右键打开完整操作菜单（右侧面板打开、右侧浏览器预览、默认/其他应用打开、编辑器打开、在资源管理器中打开文件夹等）。
- 修复 `ToolCallRequested` 切入工具调用前未收起已完成思考 `reasoning_expanded` 的状态缺口，以及此前已在 `main` 上修复的 Linux CI `dead_code` 门禁。

## [0.21.5] - 2026-12-25

### Added

- Add a danger **Force Update** button (`settings-force-update` and update handoff panel) that immediately stops active tasks, voice jobs, and background runtimes and proceeds with the verified silent update while synchronously flushing drafts.
- Surface exact localized blocker reasons in update handoff status and `tracing::info!` logs (active task, open terminal, unsent draft in any session, pending attachment/queue, voice job, open provider/catalog editor, pending save, update transfer, or exit confirmation) so users always know why a deferred update is waiting.
- Inherit the previous page's model selection and execution modes when creating a new session (clamping `Goal` to `Agent` while preserving `PermissionMode`, falling back to configured defaults when empty), and persist per-session composer drafts atomically to `<data_root>/composer-drafts.json` (clearing on submit/empty/delete and flushing synchronously on shutdown).
- Add a native VSync message send animation: freshly submitted user and supplement bubbles glide smoothly upward into place with a soft fading accent glow while the send button icon performs a launch-and-reload pulse (zero idle frames, invariant `RowHeights` and action gap, `reduce_motion`-safe).
- Add live `AdaptiveHttpClient` and OS system proxy snapshot detection (`SystemProxySnapshot` / `current_system_proxy`) reading Windows `HKCU\...\Internet Settings` (`ProxyEnable`, `ProxyServer`, `ProxyOverride`) and environment proxy vars dynamically; automatically switches between system proxy, updated proxy ports, and direct connections mid-session without dropping active turns, and refreshes pooled sockets after transport errors across all four LLM providers, model discovery/probes, and `web_search`.
- Replace the native OS `window.prompt` quit dialog with a themed, animated in-app close confirmation modal (`exit-confirm-overlay`) supporting Escape and scrim dismissal.

### Changed

- Upgrade streaming output animation: align `TextViewMotion` reveal timing to `280ms / 10ms` with `CubicBezier(0.22, 1.0, 0.36, 1.0)` easing and a `620ms` frame lease (so CJK phrases reveal smoothly character by character instead of flashing whole chunks), animate the streaming footer with reusable 3-dot wave + breathing label, gently pulse active thinking/tool/retry icons, and glide freshly sealed answer footers into place (`last_sealed_item`).
- Refine `DisclosureMotion` expand/collapse transitions: split open (`260ms ease-out` with gentle downward unfurl) and close (`200ms quintic smootherstep` with soft tinted retract guide) with smoothstep opacity curves.
- Smooth out missing UI transitions: glide `ComposerDockMotion` both ways (sending first message and clicking New Task from a conversation), add upward glide + staggered starter chip entrance on the welcome view, slide in newly created sidebar session rows with a fading accent wash, and polish top bar title swaps, session switch veil, settings tab switches, and queued prompt strip entrances.
- Simplify timeline folding from 3 layers to 2 by removing the redundant Layer 2 in-turn activity group fold (`activity-group-*`): thinking rows, tool calls, compaction records, and subagent topology rows now render flat and directly inside the Layer 1 turn fold.

### 中文摘要

- 新增「强制更新」按钮（设置页与更新交接栏），可立即终止任务、语音作业与后台运行时并安全落盘草稿后直接执行静默更新；同时精确显示并记录阻塞更新的具体原因（运行中任务、未关闭终端、后台会话草稿、待发送附件/队列、语音任务、编辑器/保存中状态等）。
- 新建会话自动继承创建前页面的模型与权限模式配置（`Goal` 自动收敛为 `Agent` 并保留权限模式，无前置配置则回退默认值）；新增会话级输入框草稿原子持久化（`composer-drafts.json`，发送/清空/删除会话时清理，退出或强制更新前同步落盘）。
- 新增消息发送飞行动画（刚发送的用户与补充气泡柔和上浮并带渐隐强调色光晕，发送按钮箭头上弹复位，不影响行高与滚动位置，遵守 `reduce_motion`）。
- 优化并加固网络自适应能力：新增 `AdaptiveHttpClient` 与实时系统代理检测（Windows 注册表 + 环境变量），在「系统」模式下运行中开关系统代理或变更端口会自动平滑切换（关则直连、开则走代理），传输异常时自动刷新连接池并重试，不断会话；覆盖 OpenAI / Responses / Anthropic / Gemini 四大协议、连接测试、模型拉取与 `web_search`。
- 运行中关闭窗口的确认弹窗改为应用内主题弹窗（支持点击遮罩或 `Esc` 取消），不再弹出系统原生对话框。
- 优化流式输出动画（升级至 `280ms / 10ms` 渐变尾迹与 `CubicBezier` 缓动、`620ms` 帧租约，中文分片逐字柔和渐显；底栏三点波浪 + 呼吸文字；思考/工具/重试图标轻呼吸；完成底栏柔和落位）。
- 优化自动展开/收缩动画（展开 `260ms ease-out` 下展，收缩 `200ms quintic smootherstep` 柔滑收起）并补齐新建任务输入框双向滑移、欢迎页主视觉与建议按钮错峰入场、侧边栏新建会话行滑入高亮、顶栏标题切换、会话切换遮罩、设置 Tab 切换与待发送队列条入场动画。
- 简化时间线折叠层级：去掉第 2 层轮内活动组折叠（`activity-group-*`），仅保留第 1 层整轮总折叠与第 3 层单条思考/工具详情折叠，过程步骤扁平直显。

## [0.21.4] - 2026-12-25

### Added

- Add a native VSync `ease-out-cubic` glide animation (`smooth_scroll_to_end` / `BottomGlide`) when clicking the timeline jump-to-latest button: glides directly over 180–320ms for nearby positions, stages ~1.6 viewports above the tail for very long histories without laying out thousands of intermediate rows, cancels immediately on manual wheel/click/scrollbar input, and honors `reduce_motion`.
- Add `TurnLoopGuard` in `quench-core` to detect redundant reads/searches with no intervening edits and escalating identical no-progress tool loops (2 / 3–4 / 5+ repeats with de-sensitized `tracing::warn!`), clearing automatically after successful `edit_file`/`write_file` operations and injecting only transient prompt hints.

### Changed

- Trim standing prompt prose in `network_tools.rs` and `tool_budget.rs` by 57.1% (`7,713 B` -> `3,308 B`, saving `4,405 B` / ~1,100+ tokens on every request) while preserving every safety rule, approval requirement, CAPTCHA/security-challenge boundary, and sandbox constraint.
- Strengthen DeepSeek `OutputLimit` recovery in `OutputRecovery`: step extended reasoning down to `Minimal` on repeated length truncations (without overriding explicit `Off`/`Low`/`Minimal`), discourage whole-file `write_file`/large heredoc retries, and retain a turn-wide `[Output budget]` reminder after `>= 2` truncations.

### Fixed

- Eliminate upward scroll drift, teleportation, and premature top-edge stalls across both short (`< 512` rows) and large estimated (`>= 512` rows) histories by switching `TranscriptWheel` from global pixel `set_offset_from_scrollbar` lookups to row-anchored `(item_ix, offset_in_item)` relative scrolling backed by an exact `RowHeights` cache and on-demand measurement of newly crossed rows before `gpui::list` paints.
- Preserve exact row anchors in `remeasure_anchored_range` instead of round-tripping through global pixel Y when already anchored on a real row, cancel pending wheel queues on scrollbar track clicks/drags, and keep symmetric `ScrollBounce` headroom whenever unmeasured rows remain above or below the viewport.

### 中文摘要

- 新增置底按钮平滑下滑动画（`smooth_scroll_to_end` / `BottomGlide`）：近距离按 `ease-out-cubic` 在 180–320ms 内逐帧滑落到底部并自动恢复跟随，超长历史先无感定位到末尾约 1.6 屏处再丝滑下滑（避免强制解析大量历史行）；手动滚轮/点击/拖动立即中断，遵循 `reduce_motion`。
- 修复向上翻看历史时的位置漂移、跳转与不跟滚轮问题：将滚轮从基于全局像素坐标的 `set_offset_from_scrollbar` 改为基于 `(item_ix, offset_in_item)` 的逐行锚定相对滚动，配合 `RowHeights` 精确行高缓存与跨行前按需实测（同步覆盖 `<512` 与 `>=512` 两种规模），修复 `remeasure_anchored_range` 误走全局 Y 往返以及滚动条点击/拖动未取消残留滚轮队列的问题。
- 基于 Terminal-Bench 2.1（`v0.21.1`）测评报告优化 Agent 能力：常驻提示词精简 **57.1%**（`7,713 B → 3,308 B`，每次请求直省 `4,405 B` / 约 `1,100+` tokens，完整保留全部安全与审批约束）；新增 `TurnLoopGuard` 无进展循环与重复读取分级提醒（成功编辑后自动清零）；强化 `OutputLimit` 恢复策略（连续截断降级推理档位、禁止整文件重写并保留整轮 `[Output budget]` 提醒）。

## [0.21.3] - 2026-12-25

### Changed

- Refine Markdown rendering across all 18 dark and light themes: eliminate double-stacked table header vertical padding (`34px` -> `15px`), replace harsh vertical column grid lines with calm horizontal-only rules, soften table and code-block borders via `markdown_frame_border`, switch table headers to `inset_control_surface()` with `FontWeight::SEMIBOLD`, sharpen `HEADING_SCALE` (`[1.40, 1.22, 1.10, 1.0, 1.0, 1.0]`), and apply shared `apply_markdown_chrome` (inline code chips, blockquotes, muted list markers) across replies, user messages, notices, compaction summaries, drawer previews, and approval arguments.
- Expand the image preview lightbox dynamically to match the current window viewport (`image_lightbox_bounds`, capped at `1600px` wide with `ObjectFit::Contain`) instead of the cramped `460px × 400px` box, and move `mime · size` metadata inline in the header row to maximize viewing height.
- Remove redundant non-runtime Python scripts (`evals/diagnostics/` optional Linux-only observer tools and unused `packaging/windows/make_icon.py`), reducing repository Python content by ~85% while keeping CI release asset verification and the model catalog refresh tool intact.

### 中文摘要

- 优化 18 套深/浅色主题的 Markdown 渲染：修复表头双倍垂直内边距（`34px` → `15px`），去除刺眼的列间竖向网格线改用柔和横向分割线，柔化表格与代码块外框，表头改用 `inset_control_surface()` 与 `SEMIBOLD` 字重，微调 `HEADING_SCALE`（`[1.40, 1.22, 1.10, 1.0, 1.0, 1.0]`），并通过统一的 `apply_markdown_chrome` 美化助手回复、用户气泡、通知条、压缩摘要、右侧栏预览和审批参数中的行内代码、引用块与列表标记。
- 图片预览弹窗改为按当前窗口视口自适应放大（`image_lightbox_bounds`，最大宽 `1600px` 并以 `ObjectFit::Contain` 保持比例清晰显示），取代原先局促的 `460px × 400px` 弹窗；将 `mime · size` 信息内联到标题栏以腾出更多展示高度。
- 清理多余的非运行时 Python 脚本（`evals/diagnostics/` 可选外部诊断工具与无引用的 `packaging/windows/make_icon.py`），减少约 85% 的仓库 Python 体积，保留 CI 发布校验脚本与模型目录刷新脚本。

## [0.21.2] - 2026-12-25

### Fixed

- Stop the timeline from twitching upward when scrolling further down at the bottom: guard `follow_tail` so an already settled tail anchor is never overwritten by GPUI's `(item_count, 0)` sentinel, and clamp `TranscriptWheel` / `TranscriptScrollbar` offsets to `[-max, 0]`.
- Extract official bilingual release notes directly from the already-fetched GitHub release page HTML when `api.github.com` is rate-limited or falls back to `confirm_at_official_website()`, with zero extra requests and without trusting mirror bodies.
- Detect the real Windows Inno Setup installation scope (`install_requires_elevation()`) so per-user installs (`%LOCALAPPDATA%\Programs\Quench`) clearly indicate zero-UAC silent auto-updates while per-machine (`Program Files`) installs accurately explain why Windows asks for admin elevation.

### 中文摘要

- 修复滚动到对话最底部后继续向下滚动会往上抽搐的问题：`follow_tail` 在已处于底部且持续跟随尾部时不再覆盖已落定的锚点，并在 `TranscriptWheel` / `TranscriptScrollbar` 中统一将偏移钳制在 `[-max, 0]`。
- 修复 `api.github.com` 限流/回退时更新页丢失发布说明的问题：直接从已拉取的官方 GitHub Release 页面 HTML 提取完整双语更新说明（零额外请求、不信任镜像正文）。
- 新增 `install_requires_elevation()` 按真实 Windows 安装作用域提示更新权限：仅当前用户安装明确提示免管理员授权静默更新，系统目录（Program Files）安装准确说明原因及免弹窗切换方式。

## [0.21.1] - 2026-12-25

### Added

- Send dedicated Quench client and per-request identifiers (`x-quench-client`, `x-quench-version`, `x-request-id` UUIDv4) on OpenAI Chat, OpenAI Responses, Anthropic, Gemini, and model-discovery requests without overriding user-configured headers.
- Add structured, de-sensitized `tracing::warn!` diagnostics for OpenAI-compatible ambiguous tool-call identities (counts and flags only; never arguments, tool names, or credentials).
- Add transient, zero-overhead runtime hints when a turn nears its step budget (`<= 4` remaining) or hits repeated consecutive `run_command`/`edit_file`/`write_file` errors, plus a concise staged-verification rule in `DEFAULT_SYSTEM_PROMPT`.

### Changed

- Consolidate consecutive settled activity groups in the chat timeline into one compact PI-Desktop-style work-log row and remove the redundant aggregate tool-count suffix when per-category counts are shown.
- Tighten embedded ACP standing system instructions from ~4,700 B down to 2,360 B (2,451 B with CCR) while keeping every safety rule and tool contract intact (~50% smaller per request).
- Raise transient retry endurance (`MAX_STEP_RETRIES`: `10 -> 12`, `RetryPolicy::default().max_retries`: `10 -> 12`, `max_delay`: `20s`, `step_backoff_ms` cap `5s`, `MAX_EMPTY_RETRIES`: `2 -> 4`) and step down extended reasoning level only during `OutputLimit` recovery requests (without altering saved config or overriding `Off`/`Low`/`Minimal`).
- Complete native VSync transition animations across the composer retrying/Esc hints, checklist progress bar fill, MCP management cards, Settings save error bar, Skills catalog/editor switches, and subagent runs list/detail views (all idle-zero-cost and `reduce_motion`-safe).

### Fixed

- Stop mapping malformed non-JSON SSE `data:` frames without pending tool calls to `AmbiguousToolIdentity` (which previously stripped tools and aborted after 1 retry), safely ignore proxy keepalive/heartbeat/empty JSON frames across all providers, accept case-insensitive/empty `type`, string `index`, `finish_reason: "end_turn"|"complete"|"max_tokens"`, `delta.reasoning`, and normalize safe tool-argument wrappers (blank/`"null"`, double-encoded JSON, Markdown code fences, trailing commas) while keeping genuinely truncated/conflicting batches rejected.
- Allow safe unique-catalog fuzzy tool-name canonicalization (trim whitespace, strip `functions.`/`default_api:`/`tools.`/`tool.`, unique case/hyphen fold) strictly within the current step's advertised `request.tools` before permission/shape checks.
- Allow bounded transient transport retries during text-only recovery (`MAX_TEXT_ONLY_TRANSIENT_RETRIES = 4`) so a single proxy hiccup cannot abort an active explanation.
- Broaden `LlmError::retry_label()` to recognize transient SSE/proxy/TLS/EOF/gateway/Cloudflare/Chinese interruption messages with clean non-leaking labels while keeping permanent auth/quota/model/policy errors terminal.
- Fix collapsed reasoning rows, collapsed live activity groups, and standalone live thinking previews so they continuously display the **newest tail** measured against real font width with left-side ellipsis instead of staying frozen on the opening prefix.

### 中文摘要

- 所有模型请求与模型发现接口统一附带 Quench 客户端标识与独立请求 ID（`x-quench-client`、`x-quench-version`、`x-request-id` UUIDv4），不覆盖用户自定义请求头。
- 对齐 PI-Desktop 视觉观感：连续已完成的活动组自动合并为单行工作日志，已有分类计数时去掉冗余的“N 次工具调用”尾巴。
- 彻底修复 SSE 假性工具身份冲突与过早中断：无挂起工具时的损坏非 JSON 帧不再误报 `AmbiguousToolIdentity`；跨协议忽略代理心跳/空帧；兼容 `type` 空/大小写、字符串 `index`、`end_turn`/`complete`/`max_tokens`、`delta.reasoning`；安全归一化空/`"null"`、双重编码、代码块包裹及尾随逗号参数；仅在当前已下发工具目录内唯一匹配时归一化工具名，严格保留真实冲突与截断拒绝。
- 大幅提升瞬态重试韧性：`MAX_STEP_RETRIES` 与默认重试策略提至 `12`（最多 13 次尝试）、`MAX_EMPTY_RETRIES` 提至 `4`、纯文本恢复新增独立瞬态重试、扩展 `retry_label()` 识别并脱敏常见网关/TLS/EOF/中文抖动提示。
- 新增去敏 `AmbiguousToolIdentity` 结构化诊断日志，并在 `OutputLimit` 恢复时仅对单次请求逐级下调过高推理档位（不改用户配置、不覆盖 `Off`/`Low`/`Minimal`）。
- 新增仅异常触发的剩余步数（≤4 步）与连续报错提醒，并补充最小目标测试优先提示；ACP 常驻系统提示词由 ~4,700 B 精简至 2,360 B / 2,451 B（缩减近一半且完整保留全部安全规则与工具契约）。
- 补齐剩余缺失的原生 VSync 过渡动画与脉冲动效（输入框重试条与 Esc 提示、任务进度条平滑推进、MCP 卡片测试脉冲/展开/确认/反馈、设置保存错误条、技能列表与编辑器切换、子代理列表/详情切换与运行中脉冲），确认主窗口保持屏幕最高刷新率且静止零帧开销。
- 修复折叠思考行、折叠进行中活动组及实时等待行的缩略预览：全部改为按真实字体宽度从左侧省略、实时跟踪最新尾部内容，不再停在开头。

## [0.21.0] - 2026-12-25

### Added

- Replace the Quench brand icon across desktop assets, Windows ICO, and Linux SVG.
- Allow dragging, pasting, or picking any local file type or folder into the composer, attaching exact clean local paths while continuing to inline supported decodable images.
- Enable background sessions to drive their own isolated parked browser hosts with the same capabilities as the foreground tab, seamlessly adopting live pages when switching back.
- Persist right-drawer file preview tabs and active preview selection per session across session switches and restarts, and preserve drawer layout snapshots even without open web pages.
- Display full, untruncated release notes matched to the active UI language inside Settings -> About & Updates (falling back cleanly when only one language is published).

### Fixed

- Sort sidebar projects and sessions by latest user-sent message time instead of latest run time, and refine sidebar/Settings visual density and theme swatch symmetry (`9×2` at ≥32×32px touch targets).
- Enforce single-instance focusing on Windows, cap rotated `desktop.previous.log` growth, and fix the sidebar filter clear button not triggering filtering.
- Preserve live activity expansion and folding categories when switching into background running turns, collapsing cleanly when finished.
- Audit and unify cross-overlay mutual exclusion, global shortcuts, `Esc` z-order dismissal, sub-editor navigation (`Ctrl+K` / `F1` / New Task / Scheduled Tasks), and composer focus restoration.
- Improve task checklist real-time progress prompts, force-collapse completed checklists to a single minimal row, and prevent post-task session lockups by reaping closed runtimes and resetting `Idle` on `TurnCompleted` / relay exit.

### 中文摘要

- 更换全新 Quench 品牌图标（覆盖桌面端资源、Windows `.ico` 多尺寸图标与 Linux `.svg`）。
- 加强输入框文件输入：支持拖入、粘贴或选择任意类型的本地文件与文件夹，直接附加干净的本地路径（去除 `\\?\` 前缀），支持的解码图片仍自动内联。
- 后台会话支持使用独立隐藏的浏览器宿主（导航、执行脚本、截图与布局查询与前台一致，不打扰前台页面），切回时自动对齐标签页并还原实时内容。
- 加强右侧栏状态保存与恢复：按会话持久化文件预览标签页与当前预览文件（切换与重启均保留），避免空快照丢弃侧栏布局，并防止旧归档覆盖最新宽度/开关状态。
- 检查更新改为按当前界面语言完整显示更新日志，取消 3 行与 120 字符截断（单语言发布时自动兜底）。
- 侧边栏按“最新发送”排序，并完成侧边栏与设置页细节美化（含 18 套主题对称 `9×2` 色卡与 `≥32×32` 触控高度）、单实例唤醒、旧日志体积限制及筛选清空修复。
- 优化对话过程折叠分类与后台会话切回时的展开/收起状态。
- 全面梳理并修复全局 UI 交互漏洞：统一瞬态菜单与模态互斥、从 Settings 子弹窗按 `Ctrl+K` / `F1` / 定时任务 / 新建任务直接干净退出、`Esc` 层级对齐与关闭后焦点恢复。
- 优化任务清单实时进度提醒（减少长期停在 `0` 最后突然全完成），全部完成后折叠为单行最小态，并修复任务完成后可能卡死（关闭的 runtime 回收、`TurnCompleted` 与 relay 退出复位 `Idle`）。

## [0.20.0] - 2026-12-25

### Fixed

- Replace the Windows update-only waiting screen with bounded preparation, idle, installer authorization, and state-saving phases, elapsed-time feedback, and cancellation before authorization. Preserve staged verified packages and return to the update settings when a handoff fails.
- Harden the Windows Setup handoff: detect a failed launcher early, prevent duplicate launches while the known process is still active, cancel uncommitted attempts, reject expired or stale authorization, and persist the update receipt and window/session-browser state before committing. Keep package validation, installation scope, and rollback protections.

- Redesign the project/session sidebar, workspace tool dock and all 17 Settings destinations with a consistent hierarchy, compact controls, clearer selection and status feedback, responsive navigation and usable narrow file previews. Keep all existing actions, permissions, persisted choices and native browser bounds.

### 中文摘要

- Windows 自动更新显示校验、等待空闲、安装器授权、保存状态等阶段及耗时；提交前可取消，超时或失败返回设置，保留已校验安装包供重试。
- 加固安装程序交接：尽早检测启动失败，阻止已知安装器进程仍在运行时重复启动，拒绝过期授权；确认升级收据及窗口、侧栏浏览器状态已写入后才提交，保留安装包校验、安装范围和回滚保护。

- 统一项目/会话侧栏、工作区七类工具面板和全部 17 个设置页面的层级、状态与控件样式；窄窗口设置顶部导航、长名称及文件预览自适应，保留原有功能、权限、配置及浏览器原生边界。

## [0.19.3] - 2026-12-25

### Added

- Optional per-provider/model adaptive output recovery: set an explicit base and hard maximum, allow one bounded higher-output request after a safely recoverable explicit limit, and return to the base. Existing models keep their settings unless opted in.

- Group intermediate reasoning and tool activity into stable stages. Keep current work and approvals visible, compact completed groups automatically, and prioritize explicit expand/collapse choices during streaming and conversation reloads.

### Fixed

- Recover safely from rejected tool argument schemas without forcing the model to reproduce an already visible text or reasoning prefix. Validate fresh proposals, preserve earlier results and enforce ordinary approval, cancellation and replay safeguards.
- Make Continue from here a dedicated same-conversation recovery action. Preserve unsent drafts and attachments, avoid duplicate submissions, and require confirmation before re-running a whole turn that may repeat operations.
- Reduce repeated ACP standing instructions and tool descriptions while retaining schemas, context recovery and permission rules. Encourage focused independent read/search batches and targeted re-verification.
- Fix embedded-browser local file URL encoding and preserve query/fragment identity, including Unicode and special characters. Bind navigation completion and errors to the actual native navigation, keep stale events from replacing newer pages, recover a closed last-tab backing state, and display loading/error/retry feedback. Existing browser ownership and local-file authorization boundaries remain enforced.

- In Full Auto, compatible public browser navigation does not require an extra independent-network-route confirmation. Other modes, explicit refusals, permission ceilings, and unsafe fallback restrictions remain enforced.


- Preserve the embedded browser's per-conversation tabs, active page, zoom, and drawer layout across restarts. Restore only safe saved addresses, validate local HTML/SVG against the owning workspace, load inactive tabs on selection, and retry pending state writes rather than silently losing them.

- Correct the dependency lockfile used by the unpublished v0.19.2 tag. Preserve all third-party dependency versions; v0.19.3 supersedes that failed packaging attempt.

### 中文摘要

- 新增按提供商与模型单独启用的安全输出升档：明确设置基础值和硬上限，仅在可安全恢复的明确截断后升档一次，再回落；未启用的现有模型配置不变。
- 修复工具参数不符合声明后模型恢复被前缀比较阻断的问题。保留已有工作与工具结果，严格验证新提议，保持权限、取消及防重复执行约束。
- 桌面端「从此处继续」使用同会话独立恢复操作，保留未发送草稿及附件，防止重复提交；重新运行整轮前提示可能重复操作并确认。
- 精简 ACP 常驻说明及工具描述，保持工具参数结构、上下文恢复与权限规则，鼓励聚焦的独立读查批次和针对性复核。
- 内置浏览器正确处理中文、空格及特殊字符的本地文件路径，保留查询/锚点；用实际导航状态显示加载、失败与重试，修复关闭最后一个标签后的恢复及旧导航事件覆盖问题。
- 中间思考和工具按稳定阶段显示进度，结束后自动紧凑收起，用户手动开合优先；审批、未解决错误、附件、最终答复仍独立可见，并保持滚动位置与会话切换中的选择。

- 全自动模式下，合法公开网页导航不再因为浏览器与读取器的网络线路独立而额外确认；询问/自动编辑模式、主动拒绝、禁止访问和不安全目标继续受原有约束。

- 修复侧栏浏览器重启后标签丢失：按会话保存标签顺序、当前页、缩放及侧栏布局；校验安全网址和所属工作区的本地 HTML/SVG，非活动页按需加载，持久化失败自动重试。

- 修正 v0.19.2 未成功打包的依赖锁文件版本，保留原有第三方依赖；v0.19.3 为本轮首个正式发布版本。

## [0.19.1] - 2026-12-24

### Fixed

- Keep Markdown code-block language, copy and preview controls inside the actual block, including nested lists and blockquotes and narrow chat columns.
- Paste clipboard screenshots and explicitly selected images outside the workspace directly. Normalize large clipboard bitmaps locally, preserve small native-format images and alpha, and compress/downscale only as needed for the existing provider payload limits. Ordinary file references remain workspace-bound.
- Limit the Windows-only update error notice helper to Windows so Linux UI lint does not fail for unused code.
- Include the tagged version's changelog in GitHub Release notes while preserving build and download information.

### 修复

- 代码块的语言标签、复制和预览操作区按块本身布局，修复列表及引用中越出边框的问题。
- 修复剪贴板截图及工作区外显式选择图片的导入，无需手动落盘；本地编码、必要时自动压缩和缩放，保留原有发送限制及普通文件引用的工作区隔离。
- 修复 Linux UI Clippy 的 Windows 专用方法未使用警告；后续 GitHub Release 自动加入该版本的更新说明。


## [0.19.0] - 2026-12-24

### Added

- Optional evaluation-only bounded dynamic output recovery: allow one higher-cap request after an explicit, safely recoverable output limit, then return to the base cap. Disabled unless explicitly configured; the product defaults do not change.
- Opt-in OpenAI-compatible numeric wire diagnostics report actual JSON composition, repeated read-only payload size bounds and reported usage/cache metrics without changing requests or logging their contents.
- Reproducible offline evaluation diagnostics cover cumulative generated-token accounting and persisted source changes at model-request boundaries.

### Fixed

- Explicit output-limit interruptions across supported model protocols preserve committed tool results, reject incomplete tool batches and cannot silently complete with an empty answer.
- ACP compression rejects incomplete, in-flight or protected tool-call batches before folding; sibling tool results cannot silently disappear from both the projection and archive.
- File reads expose precise truncation ranges; shell output preserves head/tail and diagnostics within a bounded combined output budget; ACP recovery avoids redundant standing rules.
- Browser navigation errors, verification pages and stale documents are distinguished from successful page reads. Diagnostics are tab-scoped; prepared controls cannot act on a different tab, and delayed navigation events cannot take over a newer document.
- Native search handles mixed-language product queries and bounded format fallbacks while retaining important entities and constraints. Public page reads preserve table rows and label bounded, typed publisher offer metadata without executing scripts or treating snippets as verified prices.
- Drawer resizing and transcript scroll anchoring remain stable across horizontal/diagonal drags. Tool cards with reused provider call IDs are associated with their originating turn.

### 中文摘要

- 新增默认关闭的有界动态输出升档及无损数值诊断；工具调用截断时保留已提交结果，不处理不完整批次。
- 修复 ACP 压缩部分工具批次时遗漏其他工具结果的问题；未完成或受保护批次拒绝压缩。
- 增强文件读取截断与命令输出诊断，新增脱敏离线评测工具。
- 改善浏览器导航隔离、验证页处理、混合语言搜索与发布方报价元数据读取；修复抽屉拖动、聊天滚动锚点和复用工具调用 ID 的归属问题。


## [0.18.0] - 2026-12-24

### 简体中文

- **更自然的对话体验。** 思考和正文使用统一的流式文字渐显，随显示器回调更新，结束后停止请求动画帧。修复中文输入法组合输入、菜单焦点恢复、`@` 引用、会话切换和浏览器/输入框/对话区域滚动串扰。输入框保持上文下工具栏结构，紧凑的提问卡片、对话内容宽度、自适应布局及全部 17 个设置页统一视觉规范。实际呈现帧率仍取决于设备和负载。
- **语音听写与本地部署。** 在设置 → 语音开启麦克风后，可在输入框里开始、停止或取消；转录文字追加到录音所属会话的草稿，不自动发送。Windows x64 CPU 支持一键部署官方 whisper.cpp v1.8.3 与多语言 tiny 模型（约 82 MB 下载、固定 SHA-256 校验、显示进度/路径、可取消），经确认只删除未被修改的 Quench 管理文件，不碰手工配置或文件。其他平台使用手工 Whisper CLI 路径（录音依赖平台能力）。远端支持选择 OpenAI 兼容语音供应商，独立指定转录模型、语言、服务 URL 和密钥，可主动用静音样本测试已保存的配置；使用远端时停止录音才上传音频，采用 HTTPS 或本机回环 HTTP。
- **技能管理重构。** 参考 DSH Skills Manager 的双层分类布局，先选全局/项目范围，再区分 Quench 原生与公共兼容技能；项目下可切换项目或指定 Agent 范围。搜索、筛选、查看及管理状态更直接；Quench 管理的技能可增删改查，外部发现的技能只读源文件，可以启停，不擅自改写。
- **原生子智能体容量与模型独立。** 每个根会话所有后代共用 1–32 个活动名额（默认 8，驻留但空闲的 worker 也计入），最大委派深度可设 0–4（默认 2，0 禁止委派）。子任务可以在当前供应商下单独选择模型和该模型支持的推理档位，会话型 worker 可取消或释放名额；智能体面板显示状态、实际模型及近似输出 tok/s。仍受明确角色、模型能力、授权和容量限制；不承诺跨进程冷恢复或任意层级自由消息互通。
- **更优先使用原生能力。** 在工具可用且获准的前提下，给模型明确的原生文件、搜索、内嵌浏览器和桌面控制入口及优先使用指引，避免无谓地先绕到 shell。对于明确支持视觉和原生多模态工具返回的模型，可附上受限的真实截图像素；否则保留截图路径、DOM 或无障碍树等信息。权限、工具禁用规则、浏览器授权与外部驱动的系统权限均不绕过，模型行为也不保证每次相同。
- **搜索结果与故障处理。** 各查询独立执行备用后端链，避免一条慢查询阻塞其他查询；改进多来源去重、相关度、来源标识与结果数量分配，处理编码异常及不合规响应，并明确区分成功、部分可用和失败。专用索引和 Wiby 爬取范围不会冒充整个互联网；用户明确选择的搜索服务不会被静默换掉。
- **更可靠的公开网页读取。** 支持经可安全验证的 HTTP/HTTPS CONNECT 或 SOCKS5 代理访问公开地址：本地解析校验后固定数值 IP，TLS 仍验证原始站点名。拒绝非公开地址、异常重定向和无法安全验证的线路，包括 PAC/WPAD、SOCKS5h 等；读取失败不会静默绕过代理或授权，若改用浏览器需再按其权限得到明确授权。

### English

- **A calmer conversation layout.** Reasoning and answer text share the same streaming reveal, paced by display callbacks and stopped when animation ends. Fix Chinese IME composition, menu focus restoration, `@` references, session switches and unintended scroll propagation between the browser, composer and conversation. The composer retains its stacked text-and-controls layout, question cards are more compact, and conversation width, responsive layouts and all 17 settings pages follow a common visual system. Presented frame rate still depends on hardware and workload.
- **Voice dictation and local deployment.** Enable the microphone in Settings → Voice to start, stop or cancel recording in the composer. Transcripts append to the originating session's draft, never auto-submit. Windows x64 CPU can deploy official whisper.cpp v1.8.3 and multilingual tiny in one click (about 82 MB to download, pinned SHA-256 verification, progress, location and cancellation); confirmed removal affects only unchanged Quench-managed files, not manual paths or files. Other platforms use manual Whisper CLI paths and their available capture utilities. Choose an OpenAI-compatible remote speech provider with a separate transcription model, language, URL and key; explicitly test saved settings with a silent sample. Remote audio is uploaded upon stopping recording, via HTTPS or loopback HTTP.
- **Reorganized skill catalog.** Inspired by DSH Skills Manager, choose Global or Project, then Quench-native or Public & compatible skills. The project view also exposes the project and agent scopes. Search, filter and inspect details with clearer management controls. Quench-managed skills can be created, edited, removed or toggled; externally discovered sources remain read-only and can be enabled or disabled without rewriting their files.
- **Native delegation capacity and independent models.** Descendants of one root conversation share 1–32 active slots (default 8; idle resident workers still occupy a slot). Set the delegation depth from 0–4 (default 2; 0 disables delegation). A child can choose a model on the current provider and a supported reasoning tier. Session workers can be cancelled or released. The agent panel reports state, actual model and approximate output tok/s. Roles, model capabilities, authorization and capacity still constrain execution; this is not cross-process cold resumption or unrestricted tree-wide messaging.
- **Prefer the appropriate native tool.** When available and authorized, give the model concrete entry points and guidance for native file, search, embedded browser and desktop-control tools instead of unnecessary shell workarounds. Known vision-capable models using a compatible native multimodal tool-result protocol may receive bounded real screenshot pixels; other models receive paths, DOM or accessibility trees. Explicit denials and browser/driver/OS permissions remain in force. Model compliance is not guaranteed.
- **Better search results and failure reporting.** Each query has its own fallback chain so a slow query does not hold up all the others. Improve multi-source deduplication, relevance, source labels and result allocation; handle malformed or misencoded responses and distinguish successful, partial and failed coverage. Specialist indexes and Wiby are not represented as full-web search. Explicitly selected search backends are not silently replaced.
- **Safer public-page fetching through proxies.** On verifiable HTTP/HTTPS CONNECT and SOCKS5 routes, locally resolve and validate the destination, pin the numeric IP, and still verify the original hostname in TLS. Refuse non-public destinations, unsafe redirects and unverifiable routes such as PAC/WPAD or SOCKS5h. A reader failure cannot silently bypass the configured route or grant browser access; browser fallback requires its own authorization.

## [0.17.0] - 2026-12-24

### 简体中文

- **运行中切换权限。** 在输入框底部切换权限后，本轮下一次工具审批就按新模式判断。已经弹出的确认仍须处理，已经开始的命令不会被撤销；禁用规则和沙箱限制不变。
- **提前选好下一轮模型。** 不必停下当前任务即可更换供应商、模型和推理档位。当前轮及其工具调用后的续答沿用原设置；下一条新消息（包括排队后开始的新轮次）使用新选择。直接补充到当前轮的消息不会切换模型。
- **图片与文件分开处理。** 粘贴图片、选图或拖入图片时，Quench 解码实际内容再确定 MIME 类型。PNG、JPEG、WebP 保留原格式；BMP 和单帧 GIF 转为 PNG。动画 GIF、无法解码或超限的图片不发送。每条消息最多 6 张，每张最多 5 MiB、16,777,216 像素；转换后的 PNG 也须符合大小限制。发送图片需要支持视觉输入的模型。非图片文件仅作为工作区相对路径引用，不会当作附件上传。
- **Windows 更新不必手动退出。** 使用官方 Setup `.exe` 安装的用户，从 v0.17.0 起可在设置的更新区域点“下载、更新并自动重启”。下载和 SHA-256 校验在后台进行；有运行中的任务、终端、排队消息或未发送草稿时，Quench 等待，不强制退出。安装程序确认就绪、应用再次确认空闲后，旧进程正常退出，随后替换文件并启动新版。Windows 如要求授权，仍需确认。便携版、MSI、macOS 和 Linux 仍使用手动安装；从旧版升到 v0.17.0 时请沿用原更新方式。

### English

- **Change permissions during a run.** A change in the composer applies to the next tool authorization decision in the active turn. An existing approval prompt still needs an answer, and a command already running is not undone. Explicit denials and sandbox restrictions still apply.
- **Pick the model for the next turn.** Change the provider, model or reasoning effort without stopping a task. The active turn keeps its original settings, including follow-up requests after tools. The next new turn, including a queued message, uses the new selection. A supplement sent directly into the active turn does not switch models.
- **Images and file references are distinct.** Paste, pick or drop an image; Quench decodes the bytes to identify its media type. PNG, JPEG and WebP retain their format; BMP and single-frame GIF become PNG. Animated GIFs, undecodable images and oversized images are rejected. A message can include up to six images, each at most 5 MiB and 16,777,216 pixels; converted PNGs must also fit the byte limit. Sending images requires a vision-capable model. Other files are workspace-relative references, not uploaded attachments.
- **Update on Windows without quitting manually.** Starting with v0.17.0, official Setup `.exe` installations offer **Download, update & restart** in Settings. Download and SHA-256 verification run in the background. Quench waits for running tasks, terminals, queued messages and unsent drafts. Once Setup signals readiness and the app confirms it is idle, the old process exits normally before files are replaced and the new version launches. Windows may still ask for authorization. Portable, MSI, macOS and Linux installs keep the manual package path. To reach v0.17.0 from an older client, use that client's existing update procedure.

## [0.16.0] - 2026-12-23

### 简体中文

- **工作面板只留一行标签。** 点窗口标题栏右侧固定的侧栏开关，然后用 **＋** 打开工具选择页。文件、终端和网页共用这行标签，可以拖动排序、单独关闭；每个网页保留自己的历史，地址栏紧接标签栏。**⌄** 可切换到挤出视野的标签，也可直接新建网页。面板的**放大／还原**只在当前窗口内展开工作区，不会最大化系统窗口。
- **技能有了明确的归属。** 在**设置 → 技能**按全局、当前项目或指定 Agent 查找技能。Quench 自己管理的技能可以新建、查看、编辑、删除或停用；外部发现的技能可以查看和启停，不会改写来源文件。指定 Agent 的技能只供该角色使用，可跨项目生效。
- **MCP 按服务器管理。** 在设置里搜索、添加、编辑、启停或删除本地 stdio 和远程 Streamable HTTP 连接。可以显式测试已启用的连接。停用或删除会阻止已有会话再发起调用；新建会话即可使用新启用或编辑后的工具。同一连接留空凭据字段会保留已存值，不会把请求头或环境变量的值回显到编辑器。
- **窄窗口与动态效果。** 技能和 MCP 的详情、状态与操作不再挤在细长的一行。面板展开、标签落位和菜单渐显按显示回调推进，支持减少动态效果；关闭的标签不再截获点击。这些过渡没有固定 60 FPS 上限；实际呈现帧率取决于屏幕、系统和负载。
- **计划模式保留，独立的“计划产物”功能移除。** 只读计划仍保存在会话中，任务清单仍可使用；不再自动另写计划 Markdown，也不删除已有文件。

### English

- **One tab strip for the work panel.** Use the fixed panel toggle on the right of the window title bar, then **+** to open the tool launcher. Files, terminals and web pages share this strip; drag to reorder or close individual tabs. Each page keeps its own history, with its address bar directly below. **⌄** lists overflow tabs and offers **New browser tab**. **Expand panel / Restore panel** changes the workspace split, not the OS window.
- **Skills have an explicit scope.** In **Settings → Skills**, search the global library, the current project, or one agent. Create, inspect, edit, delete or disable Quench-managed skills. Externally discovered skills can be inspected or toggled without editing their source. Agent-specific skills follow the selected role across projects.
- **Manage MCP connections individually.** Find, add, edit, enable, disable or remove local stdio and remote Streamable HTTP servers in Settings. Test an enabled connection on demand. Disabling or removing a server blocks subsequent calls from existing sessions; start a new session for newly enabled or changed tools. When editing the same connection, blank credential fields preserve the stored values without revealing headers or environment variables.
- **Narrow windows and motion.** Skill and MCP cards separate details, status and actions instead of squeezing them into one thin row. Panel expansion, tab changes and menu entrances use display-paced frames and respect reduced motion. Closed tabs stop accepting clicks immediately. These transitions have no fixed 60 FPS cap; presented frame rate still depends on the display, OS and workload.
- **Plan mode stays; standalone plan artifacts are gone.** Read-only plans remain in the conversation and task checklists are unchanged. Quench no longer writes a separate Markdown file automatically. Previously saved files are left untouched.

## [0.15.0] - 2026-12-23

### English

- The right sidebar now opens to a tool launcher. Only open tools appear as tabs: reopen a tool to select its existing tab, reorder tabs, or close the last one to return to the launcher. Switching tools preserves the panel width, and opening the launcher no longer starts file or Git scans.
- The composer keeps the message above its toolbar. At the default desktop scale the empty composer is about 736 × 98 px at its widest; narrower windows fit the available space, and multiline drafts grow without moving the toolbar beside the text.
- Settings and dialogs share a 38 px baseline for form controls, with more space between labels, fields and actions. The workspace mode editor switches to one column on narrow windows. Approval and question cards, agent details, file rows and terminal panels follow the same spacing rules without enlarging code or diff lines.
- Moving over settings navigation or across a search result no longer repeatedly changes its hover state. Menus and dialogs fade in without sliding under the pointer. Quench requests display-paced frames while its animations are active and stops requesting them when idle. Streamed Markdown appears as text arrives instead of fading in on a separate 33 ms timer.
- Validation: 437 desktop UI tests passed. A Windows check observed display callbacks at about 100 Hz; this measures callback cadence, not presented frames or a guaranteed frame rate on other displays.

### 简体中文

- 右侧栏现在从工具选择页打开，只为已打开的工具显示标签。再次打开同一工具会选中已有标签；标签可以调序，关闭最后一个后回到工具选择页。切换工具不会改变侧栏宽度，打开选择页也不会提前扫描文件或 Git 状态。
- 输入区保留上下结构：文字在上，工具栏在下。默认桌面缩放下，空输入框最宽时约为 736 × 98 像素；窗口变窄时跟随可用宽度，多行草稿向上扩展，不会把工具栏挤到文字旁边。
- 设置和弹窗的常规表单控件以 38 像素为基准高度，标签、字段和操作之间留出更多空间。工作区模式编辑器在窄窗口自动改为单列。审批卡、问答卡、智能体详情、文件列表和终端面板也统一了间距，代码和差异视图仍保留紧凑行高。
- 鼠标在设置导航或同一搜索结果内移动时，不再反复切换悬停状态。菜单和弹窗原位渐显，不会在指针下滑动。应用在动画进行时按显示回调请求绘制，静止后停止主动请求；流式 Markdown 收到即显示，不再等待单独的 33 毫秒淡入计时器。
- 验证：437 项桌面 UI 测试通过。Windows 上观测到约 100 Hz 的显示回调；这是回调频率，不等于实际呈现帧率，也不代表其他显示器上的帧率保证。

## [0.14.0] - 2026-12-23

- **Auto** permission is now fully automatic: native web search/fetch and regenerated tool proposals run without any approval prompt. Saved per-tool **Deny** policies, Plan mode, turn permission ceilings and the workspace path sandbox still apply.

- Auto mode understands conversational public-search requests such as “去网上找 MCP，开源项目的”. An immediately preceding, directly typed project topic can carry into that lookup; search terms from files, tool output or model reasoning alone cannot. This does not change paid-service, unrelated-domain, or non-Auto approvals.

- If an OpenAI-compatible provider cuts off a tool call, Quench discards the entire response batch and retries only that model step up to twice. Earlier tool results stay in place. A corrected text answer can finish immediately; regenerated actions require one-time review before normal tool permissions apply, except for already-requested, scoped public searches in Auto mode. Cancellation, filtering and permanent API errors do not restart the turn.

- The browser drawer now belongs to its conversation. New chats start blank, returning restores that conversation’s tabs, and delayed browser events or background-agent commands cannot take over the current chat’s page. Browser account sign-ins stay shared as before.

- Question cards now put each choice on its own row and accept custom answers directly on the card. Submitting an answer leaves the main composer draft and its attachments alone.

- The project sidebar lists main conversations only. Worker transcripts stay available from their parent conversation without taking up a pinned or recent row.

- On restart, Quench reopens the last conversation you viewed, even if a different project had newer activity. Restoring a session does not send a message or resume an interrupted task.
- The desktop updater can resume an interrupted download and reuse a verified package after restart. A registered Windows Inno Setup installation can be updated in place without its wizard after you explicitly confirm. While work is running, choose **Update when idle** to wait for tasks, terminals and unsent drafts instead of stopping them. This one-time request is cancellable and does not survive an ordinary restart. Other installation types can reveal the package for manual installation. Failed or cancelled installation does not discard the verified package; Quench clears it when the target version starts at the same installed location.

## [0.13.0] - 2026-12-23

### Running conversations

- Add instructions to an active turn with **Ctrl+Enter** (also **Cmd+Enter** on macOS), or use **Send now** on a queued item. The current response or tool call finishes before the supplement reaches the next model request. Unapplied input stays available for review.
- Quench now retries the **interrupted model step**, not the whole turn. Recoverable errors share a budget of ten retries after the first attempt. The timeline shows the attempt and delay; completed tool effects are never replayed by this recovery. If text or reasoning was already shown, a successful replay must match both prefixes before new output can appear. If safe recovery fails, keep the partial answer and continue from it. Cancellation and permanent errors such as invalid credentials do not enter a retry loop.
- The model's ordered checklist survives later messages, compaction and reopening. Only an explicit checklist update changes an item: the final answer no longer triggers an extra model review or implies completion. Cancelled items are excluded from the progress denominator; blocked items remain visible.

### Delegation and parallel work

- The **Agents** drawer separates role definitions from actual job runs. Inspect the role, effective model and reasoning setting when known, timestamps, bounded activity history and returned report for the selected job. Prior records with no terminal event are marked unconfirmed after reopening. Delegated-work progress is separate from the model's checklist.
- Up to four compatible reads in a tool batch can overlap, including workspace and skill reads, configured SSH reads, worker-status lookups and approved native web reads. Eligible read-only worker jobs can also overlap. Approvals, mutations and order-sensitive tools remain barriers, and the model gets results in request order.
- Native search can overlap the first requests of three distinct unmetered queries while retaining ordered fallbacks within a query. In interactive Agent + Auto, eligible searches the user requested and suitable public HTTPS documentation links the user provided can run without an extra prompt. Other web requests, denied tools and limited turns keep their previous checks.

### Desktop and configuration

- Choose **Ask**, **Accept edits** or **Auto** for new desktop chats in Settings → Behavior. Existing sessions keep their own permissions; upgrading does not opt anyone into automatic approvals.
- The context inspector distinguishes the latest provider input from cumulative usage and shows estimated context categories for newly recorded requests. Both side panels remember their state per session. New text fades in by chunk unless reduced motion is enabled.
- Idle sessions no longer reserve a sidebar status icon. Running and unread-completion indicators remain. The jump-to-latest target is larger.
- See whether a Cua Driver is available without inspecting the screen or granting control. Quench can discover a separately installed driver; it is **not** bundled with these packages.

## [0.12.0] - 2026-12-22

- Task progress now restores each turn’s saved checklist and folds when its turn succeeds or all items are complete. Reopen the header to inspect the actual counts. If a final answer leaves a stale list, Quench can make one additional, tool-free model request (up to eight seconds, billed as model usage) to confirm completions against successful tool results. Unverified tasks stay open.
- Set the model inactivity timeout in Settings → Behavior. The default is five minutes; choose any whole number of seconds or no timeout. A silent turn retries up to twice before any model output, but never automatically replays a partial answer or tool call.
- The session sidebar shows Running, Completed, or Idle on each row. A background completion stays marked across restarts until that session is opened; an already-visible completion returns to Idle. Approval and error icons keep their diagnostic detail.
- The jump-to-latest arrow no longer clicks the message underneath it. Scrolling away from the bottom pauses following new output; scrolling back to the bottom resumes it. Turn details stay open through intermediate responses and tool steps, and only auto-collapse when the turn ends.
- Activity groups show their own progress and outcomes. A finished group stays finished while the turn waits for the next model response; only the waiting turn pulses, unless reduced motion is enabled.
- Scroll through an expanded reasoning panel without moving the chat. Streaming keeps your reading position until you return to the bottom.
- The workspace skill editor reads the name, full description, and body together from the same document. Only the catalog shortens the description for display.
- Add regression coverage for resolving legacy model names, keeping explicit provider choices, and applying model changes to one session without changing global settings.
- Let the custom-framed Windows desktop window participate in the system’s maximize and restore transitions without adding a second title bar.
- Update the English and Chinese quick starts with the supported release targets, portable downloads, and checksum manifest.

## [0.11.0] - 2026-12-22

- **Breaking change**: Remove the plugin runtime, permissions, manifest loader, and marketplaces. Old directories remain untouched and inactive. To keep an old app-created skill, review and copy its Markdown to `.quench/skills/<name>/SKILL.md`, then refresh Skills. MCP import and explicit server settings remain independent of skills.
- Discover standalone skills in project and user directories. Use `quench --guide`, `quench skills` and `quench prefs` to inspect and manage the setup. See the [operations guide](docs/AGENT_OPERATIONS.md).
- Keep model and reasoning effort choices per session and refine delegation scopes and controls.
- Improve conversation scrolling, question cards, window placement and Windows update handoff.
- Cross-compile macOS ARM64 releases on Intel runners and verify the CLI and desktop binary architectures before packaging.

## [0.10.0] - 2026-12-22

- Align task progress with the composer, show live completion counts and let users expand a scrollable checklist.
- Fold sent prompts longer than 1,200 characters or 12 lines into a four-line preview. Copy keeps the full text. Editing also restores attachments.
- Add native keyless search with source selection, batch queries, fallback and per-provider cooldowns. Public page reads have a separate approval and bounded response size. See [native web tools](docs/NATIVE_WEB_SEARCH.md).
- Avoid a division by zero when a metrics sample has no elapsed time or token count.

## [0.9.0] - 2026-12-22

- Show the active context-compaction strategy and effective model window. Keep compaction events inside the run details rather than splitting the conversation.
- Add cumulative cache, input/output, model and tool timing, first-token latency, and output-rate metrics to the context panel. Keep unavailable provider measurements distinct from measured zero values.
- Improve live tool-event rendering and Windows command output delivery. Ask before closing the desktop app while work is still running.
- Preview and merge MCP configurations from a JSON file, a pasted `mcpServers`/`servers` object, or supported local config locations. Preserve existing entries, show per-entry diagnostics, and import new servers disabled until explicitly enabled.
- Improve Windows MCP command resolution, Streamable HTTP/SSE response handling, and credential-safe connection errors. Legacy standalone SSE is not supported; start a new session for changes to enabled tools to take effect.
- Expose built-in Explorer, Reviewer and Worker subagent roles alongside custom roles. Quench runs these locally using the active provider/model and the parent’s permission limits; no vendor-hosted subagent API is assumed.

## [0.8.1] - 2026-12-22

- Redesign Settings > About with clearer version information, download progress, and actionable update errors.
- Check for updates automatically without downloading or installing them. Use the Windows system proxy, including automatic proxy configuration, while preserving explicit proxy settings.
- Select among GitHub and two download mirrors, retry failed transfers, and resume partial downloads. Verify installers against GitHub's official SHA-256 checksums, including when the GitHub API is rate-limited.

## [0.7.0] - 2026-12-21

- Migrate the embedded Windows browser host to Tauri `wry` (`0.57`) with Win32 mouse passthrough (`EnableWindow`) and coalesced bounds updates, eliminating the black screen and drag stalls while resizing the right drawer splitter; add theme/backdrop sync, in-panel popup interception, live loading/title indicators, zoom controls, DevTools button, and open-in-external-browser action.
- Add a built-in full-height IDE Terminal & Background Process drawer tab with automatic host OS, shell, and developer CLI detection (automatically selecting the newest installed PowerShell 7 `pwsh` on Windows with exact version metadata in the system prompt, zero console window popups via `CREATE_NO_WINDOW`, and full process-tree teardown).
- Integrate a pure-Rust Billion-Context (`acp-kernel`) hierarchical context compaction engine with `/acp` status inspection alongside safe tool-pair-preserving checkpoints.
- Add true in-place message edit & rewind (`rewind_modal`) with optional per-turn file snapshot rollback, plus fixed Review tab rollback usability and session-level right-drawer width ratio persistence.
- Add workspace artifact hyperlinks (`quench-file://`) in assistant replies (left-click previews HTML/SVG in the right browser or code in the Files tab; right-click opens a context menu with default app, app picker, editor, Explorer reveal, and copy path) and `syntect` syntax highlighting in the right-side file preview pane.
- Add 18 curated symmetric dark/light theme palettes with visual color swatches, VSync-paced animations across tool disclosures and welcome-to-chat composer transitions, automatic collapse of finished tool groups, scroll-anchored disclosure expansion without vertical jump, default unlimited tool steps per turn, automatic provider model list discovery, and structured retryable turn-error cards.

## [0.6.8] - 2026-12-21

- Add desktop right-click context menus across sidebar projects, sessions, file trees, preview trees, and git review rows (Open folder, Open in editor, Open in terminal, Copy path, Pin/Unpin, Rename, Archive, Fork, Export Markdown, and Delete), plus persistent session pinning and double-click inline rename.
- Fix Windows titlebar button hit-testing by isolating interactive titlebar controls from `WindowControlArea::Drag`, and add quick-open workspace actions (folder, editor, terminal) and a live agent status pill to the title bar.
- Uncap animations to run on the display's native VSync refresh rate (60–240Hz+), enable VSync-paced smooth wheel scrolling across all conversations, virtualize right-drawer diffs and file previews with `uniform_list` and caching, cache streaming Markdown documents and `TextViewStyle` heading closures, and optimize third-party dependencies in dev builds (`[profile.dev.package."*"] opt-level = 2`).
- Refine the GPUI visual hierarchy, motion, and interactions inspired by Zed: smooth VSync focus rings and rotating dropdown chevrons in the composer, quintic smootherstep dock transitions, left accent bars on active sidebar/palette rows, filter clear button, elevated welcome starter cards, progress-bar todo strip, modal/popover shadows and glide entrances, continuous resize-handle drag feedback, and bottom-right copy toast notifications.
- Improve composer paste handling (clipboard images and file paths), CJK IME safety, multiline prompt history navigation, inline `Enter` submission, selectable command console output, and Windows system tray exit cleanup.

## [0.6.7] - 2026-12-20

- Add native OpenAI Responses and Google Generative AI endpoints alongside Chat Completions and Anthropic Messages.
- Improve first-run service setup and model editing, including per-model settings and visible scrolling in compact windows.
- Keep keyboard focus in Settings dialogs, reveal offscreen Settings rows, and focus the browser address bar when opened manually.
- Show the destination once in browser approvals and report failures, denials, and cancellations in collapsed tool activity.
- Fix a Windows accessibility crash in multiline source previews and keep the active file tab and its close button visible in narrow panels.
- Keep file previews and drafts scoped to their workspaces. Clear stale file suggestions and insert quoted paths without sending a message.

## [0.6.6] - 2026-12-19

- Keep the composer anchored and improve scrolling and switching in long conversations. Refine loading and panel transitions, and add pure black and white themes.
- Group the sidebar by project, order projects and sessions by recent activity, and reuse empty sessions instead of stacking duplicates. On Windows, clean up unused duplicate placeholders when the desktop owns the data-directory lock.
- Improve model discovery and multi-select import. Add per-model context, output, and reasoning controls backed by provider metadata and an offline model catalog.
- Dismiss permission menus without triggering the control behind them. Make project menus dismissible with Escape or an outside click, and keep the custom model entry accessible during first-time setup.
- Clarify approval and tool outcomes. Remove the Remote Hosts and Cloud Sync settings pages from desktop navigation.

## [0.6.5] - 2026-12-18

- Refresh the Quench app icon for Windows and Linux. Windows now ships the new artwork at nine sizes for the app, installer, and shortcuts.
- Improve the desktop layout and interactions against the PI Desktop reference: a two-column model picker with inline reasoning, expandable thinking and tool rows, and better compact-window handling.
- Keep real project session counts and exact navigation in Settings. Add a project actions menu with pin, archive, restore, and new-task actions; archived projects still require explicit restore.
- Add read-only workspace preview tabs and a split file tree, with isolation across sessions and workspaces.
- Improve MCP editing and recoverability, and make failed-turn details and Continue usable without losing the composer draft.

## [0.6.4] - 2026-12-18

- Use a compact mode menu, a right workspace launcher, a stand-alone scheduled-tasks page, and list-first model, skill, MCP, subagent and project settings.

- Add independent interface and reply zoom controls, real transcript display choices, shortcut unbinding and scoped resets, and separate mode and prompt editors.

- Unify the Windows composer model and reasoning picker, add searchable real model sources, and dock the composer at the bottom.
- Organize the sidebar around pinned, recent and project sessions, with persistent sorting and accessible project/session operations.
- Group thinking and tool activity without hiding approvals or final answers, and show real outcomes in collapsed tool rows.
- Refine settings layout, sidebar preferences, separate reply and code fonts, and context meter defaults without resetting existing profiles.

- Match the Windows display language in the interactive EXE installer, including Simplified and Traditional Chinese and ten other translations. Keep English as the fallback.
- Add the Quench app icon to the Windows installer, desktop app and installed shortcuts.
- Start Quench on Windows without a separate console window; desktop diagnostics remain available in the local log, and the CLI stays a console application.

## [0.6.3] - 2026-12-18

- Preserve Back and Forward in the embedded Windows browser when an approved Agent link click changes pages before the user interacts with the page.
- Make background keypress errors accurately describe the single-key contract without suggesting unsupported shortcuts.

## [0.6.2] - 2026-12-17

Reissues the v0.6.1 fixes below after the original packaging run could not acquire a macOS ARM64 runner. No application changes beyond the version bump.

## [0.6.1] - 2026-12-17

- Route Agent browser actions to the embedded Windows WebView2 by default without opening a debugging TCP port. Keep explicit external CDP opt-in separate.
- Wait for observed browser navigation and synchronize the address bar, including in-page links and redirects.
- Require a matching process and window for desktop input. Keep automated input scoped to that window and refuse unsupported background delivery rather than using the active desktop.
- Recover from transient accessibility-driver replies with a bounded, target-scoped retry.

## [0.6.0] - 2026-12-17

Reworked desktop settings and controls, plus safer updates, LAN pairing, and MCP management.

- Align the interiors of Settings pages with PI-Desktop grouping; make palette results match specific controls as well as whole destinations.
- Persist Appearance, Conversation, Voice, and shortcut preferences, including actual composer behavior, sidebar pagination, and explicit transcription routing.
- Separate defaults for new agent sessions and add reversible project actions, MCP connection verification, and real editing for agent configuration.
- Organize proxy routing, LAN, storage, power, sync, SSH, and update controls by task without replacing Quench's native backends.
- Reorganize Settings around the four PI-Desktop groups, with separate pages for Conversation, Voice, Instructions, Cloud Sync, Remote Hosts, and Info. Keep Quench-specific tools discoverable.
- Restore composer focus when leaving Settings and keep drafts and attachments intact when editing queued prompts. Keep long queues scrollable and expose compact controls to keyboard and screen readers.
- Smooth dock reversals and keep WebView2 within its drawer, without covering browser controls or settings overlays. Respect reduced motion and make approval, cancellation, and tool status visually distinct.
- Add optional scored agent exercises for atomic inventory batches and the CLI's input, output, and exit-code contract.
- Verify downloaded installers against the GitHub release SHA-256 or published manifest and check the cached artifact again before launch.
- Apply scheduled model, mode and permission overrides to the exact run session and show the linked outcome in Automation history.
- Pair the LAN companion with a scannable QR code and deliver supported file attachments to the selected session.
- Add browser-based OAuth for remote HTTP MCP servers. Login is tied to the current app run; open a new session to use the authenticated tools.

## [0.5.0] - 2026-12-15

Session isolation, recoverable desktop workflows, native multi-architecture installers (`x86_64` & `arm64`), and arch-aware auto-updates.

### Added

- **Multi-Architecture Native Installers & Packaging** (`.github/workflows/release.yml`, `packaging/`)
  - **Windows (`x86_64` & `arm64`)**: interactive Inno Setup 6 installer (`-setup.exe`, per-user default with optional Desktop shortcut and CLI `PATH` entry), per-machine WiX v5 installer (`.msi`), and portable `.zip`.
  - **Linux (`x86_64` & `arm64`)**: native `.deb` (Debian/Ubuntu) and `.rpm` (Fedora/RHEL/openSUSE) packages with FreeDesktop `.desktop` entry and SVG icon, alongside portable `.tar.gz`.
  - **macOS (`arm64`)**: compressed `.dmg` disk image with `Quench.app` bundle and `/Applications` link alongside portable `.tar.gz`.
  - **Multi-architecture CI** (`.github/workflows/ci.yml`): runs `core` and `ui` checks natively on `windows-latest`, `windows-11-arm`, `ubuntu-24.04`, and `ubuntu-24.04-arm`.
- **Architecture-Aware Installer-First Auto-Updater** (`crates/quench-core/src/updates.rs`)
  - Added `pick_platform_asset_for_arch` so `x86_64` and `aarch64`/`arm64` hosts always select matching-architecture binaries (preventing alphabetical `arm64` vs `x86_64` mismatches) and prefer native installers (`.exe`/`.msi`, `.dmg`, `.deb`/`.AppImage`/`.rpm`) over archives.
- **Session Isolation, Versioned File Confirmations & Transcript Navigation** (`crates/quench-ui/`)
  - **TOCTOU-protected file actions**: deleting workspace files and discarding Git changes now snapshot SHA-256 + Git status on the worker thread (`FileChange::prepare`/`execute`), show localized native confirmation dialogs across all 9 locales, and refuse to apply if the file changed or the drawer/session switched.
  - **Bridge workspace validation**: creating a session on a missing directory no longer silently falls back to another project; instead it surfaces a localized recovery prompt offering to pick a valid folder.
  - **Per-session routing**: queued prompts, plan execution (`CreatePlanSession`), attachments, generated images, and live/file voice transcription now stay bound to their originating session even when switching tabs.
  - **Transcript hit navigation & shared snapshots**: Command Palette search hits scroll directly to the matching block with a temporary accent highlight; `TimelineItems` shares immutable `Arc` rows and cached block grouping across frames.
  - **User message image thumbnails**: user messages display clickable image thumbnails with lightbox preview and localized fallback when an image cannot be decoded.

### Fixed

- **Windows Native Tray**: implemented Win32 `SetWindowSubclass` close-to-tray hide/restore (preserving maximized window state and handling both click and double-click), Explorer `TaskbarCreated` re-registration, and a 9-locale native tray context menu (`Show Quench` / `Quit`).
- **Settings Draft Preservation**: saving a provider profile no longer fails because of an unrelated draft in the MCP JSON editor, and `SettingsSaved` clears any previous inline save error banner.
- **Compact Window Adaptations**: composer popovers clamp height cleanly to short viewports, welcome chips hide gracefully below `560px` height, and Settings Studio collapses rail width and padding cleanly on narrow screens.

## [0.4.0] - 2026-12-15

Major desktop UI & UX parity release introducing a full-window Settings Studio, pure-Rust Markdown syntax highlighting, unified agent turn presentation, and 100% UI wiring of all Wave 1–7 backend capabilities.

### Added

- **Agent Conversation & Markdown Overhaul**
  - **Pure-Rust syntax highlighting**: enabled `gpui-kit` `syntect` (`two-face`) highlighting across fenced code blocks in the timeline and Markdown file previews, with full-width language headers and copy actions.
  - **Table contrast & horizontal scroll**: added semantic `TablePalette` tokens in `theme.rs`, fixed `TextViewStyle::is_dark`, enabled horizontal scroll on wide tables, and calibrated proportional heading scale (`HEADING_SCALE`).
  - **Unified turn presentation**: suppressed orphan action bars under intermediate pre-tool commentary (`is_intermediate_assistant`), introduced a unified Turn Footer (model badge + context usage + regenerate/fork/copy), added live activity status feedback (`LiveActivity`) between tool execution and text streaming, borderless collapsible thinking preview, inline subagent topology card, and an upgraded `TurnChangesCard`.
- **Full-Window Settings Studio** (`crates/quench-ui/src/views/settings.rs`, `settings_studio.rs`, `settings_market.rs`)
  - Replaced the cramped modal with a full-window Studio layout (`< Back to app`, live localized settings search, 4 grouped sections: `Preferences / Agent / Workspace / System`, and centered `760px` content column).
  - **Providers & AI Capabilities**: redesigned stacked provider cards (monogram badge, default pill, reorder, presets, capability toggles, `ModelTuningConfig`, `ProviderTlsConfig`, and `VendorAccount`s) plus a dedicated **AI & Capabilities** tab (`AgentMode`, `ThinkingLevel`, `WebSearchBackend`, `ToolBudgetPolicy`, `ImageGenConfig`, `VoiceConfig`).
  - **Marketplaces, Projects, Import/Export, S3 Sync, Pairing & Updater**: live-wired 2-column Plugin / MCP / Skill marketplaces with `PluginConsentScope` (`FS / Net / Svc`), `ProjectStore` + Git Clone, auto-scan external session importer + Markdown export, S3/R2 encrypted Push/Pull + data directory relocation, WebUI pairing QR SVG + paired devices list, and Release download/verify/launch updater.
  - **Desktop & Safety Controls**: wired `close_to_tray`, `keep_awake`, `TurnPermissionCeiling`, and external workspace path grants.
- **Main Workbench Polish**
  - **Live Voice Mic Button & Narrow Composer Layout**: added a dedicated monochrome microphone button (`StartVoiceRecording` / `StopVoiceRecording` with recording pulse state) next to Send/Stop and refined compact toolbar breakpoints so narrow drawer-open viewports stay clean with zero clipped icons.
  - **Right Work Drawer**: fixed 5-tab bar overflow at 360px drawer width and added a **Preview / Source** toggle for `.md` files in the Files tab using `TextView::markdown`.
  - **Compact Sidebar Footer**: aligned with a sleek single-row bottom utility bar (`Settings`, direct `Plugins` marketplace shortcut, `Import`, and version label).

## [0.3.0] - 2026-12-15

Major feature parity and desktop platform release aligning Quench's agent capabilities, tooling, sync, automation, and native desktop polish with modern multi-agent workspaces.

### Added

- **Agent Tools, Multi-Agent Orchestration & Browser Control**
  - **Built-in `web_search` tool** (`crates/quench-tools/src/builtin/web_search.rs`): supports DuckDuckGo HTML (zero-key default), SearXNG, Tavily, and Brave Search providers with domain scoping.
  - **Lazy per-turn tool activation & tool budget** (`crates/quench-core/src/tool_budget.rs`): keeps core built-in tools directly available while deferring overflow MCP/plugin tools behind an on-demand `activate_tools` meta-tool.
  - **Session Orchestrator** (`crates/quench-core/src/orchestrator.rs`): `spawn_worker_session`, `list_worker_sessions`, `send_worker_message`, and `collect_worker_result` tools for running parallel, persistent, directly inspectable child Worker Sessions linked by `parent_session_id`.
  - **Agent Browser Automation via CDP** (`crates/quench-core/src/browser_cdp.rs`): pure-Rust HTTP + RFC 6455 WebSocket CDP client exposing `browser_navigate`, `browser_read_page`, `browser_click`, `browser_type`, `browser_console`, and `browser_screenshot`.
  - **Upgraded Computer Use** (`crates/quench-tools/src/computer.rs`): adds `list_windows`, `focus_window`, `ComputerUsePolicy` (app allow/block guardrails blocking password managers by default), and DPI coordinate scaling helpers.
- **Message-Owned Snapshots, File Manager & Fine-Grained Permissions**
  - **Per-turn file snapshots & arbitrary-turn rollback** (`crates/quench-core/src/snapshots.rs`): automatically records pre/post file states on every `edit_file` / `write_file` call (works in both Git and non-Git workspaces) with unified diff inspection and one-click per-file or full-turn rollback in the right Review drawer.
  - **Project File Manager** (`crates/quench-core/src/workspace_fs.rs` + `views/worktree_drawer.rs`): create files/folders, 2-click safe delete, insert `@path` references into the composer, reveal in OS Explorer/Finder, and line-numbered preview with target line highlighting.
  - **Permission Ceiling & External Path Grants**: `TurnPermissionCeiling` (`ReadOnly` / `AllowEdits` / `Full`), live `UserCommand::SetToolPermission`, and explicit user-approved external directory grants (`WorkspaceRoot::with_external_roots`).
- **Remote SSH Workspaces, Cron Automations & Mobile LAN WebUI**
  - **Real Remote SSH Workspace Tools** (`crates/quench-core/src/remote.rs`): `remote_list_dir`, `remote_read_file`, `remote_write_file`, and `remote_run_command` over non-interactive SSH with strict path-traversal rejection and cancellation.
  - **Full 5-Field Cron Scheduler & Run History** (`crates/quench-core/src/scheduler.rs`): standard UTC Cron parser (`*`, `*/n`, ranges, lists, `@hourly`/`@daily`/`@weekly`), per-task model/mode/permission overrides, and persisted execution history (`scheduled_runs.json`).
  - **Upgraded LAN WebUI** (`crates/quench-core/src/webui.rs`): 6-digit one-time pairing codes, deterministic SVG pairing badge, paired device registry with per-device approval toggle & revoke, SSE (`/api/events`) real-time streaming, mobile file/image attachments (up to 5 files / 10 MiB), remote Stop, model switch, and Allow-Once/Deny tool approvals.
- **Live Voice, Configurable Image Generation & Rich Transcript UX**
  - **Real-time Live Voice** (`crates/quench-core/src/voice.rs`): native Windows WinMM MCI microphone capture (`/mic` toggle), RIFF WAV encoding, RMS metering, and local `whisper-cli` offline model manager alongside remote Whisper API.
  - **Dedicated Image Generation** (`crates/quench-core/src/media.rs`): configurable `ImageGenConfig` (model, size, quality, profile) and Agent-callable `generate_image` tool.
  - **Rich Transcript & Work Panel UX**: KaTeX LaTeX/math preview, Mermaid zoom/export-SVG controls, real decoded GPUI bitmap images, session-scoped right-drawer tab memory & tab reordering, per-turn USD cost estimation, and background `TaskDock` (`/bg`).
- **Marketplaces, Plugin Runtime Platform & Deep MCP**
  - **Built-in Marketplaces** (`crates/quench-core/src/marketplace.rs`): curated MCP Market, Skill Market, and Plugin Market catalogs with search/filter and one-click install/uninstall.
  - **Plugin Runtime Platform** (`crates/quench-core/src/plugin_runtime.rs`): plugin-contributed commands, custom themes, work-panel views, resident background services, `PluginConsentStore`, and in-process `PluginMessageBus`.
  - **MCP OAuth & Per-Tool Controls** (`crates/quench-tools/src/mcp.rs`): RFC 8414 OAuth metadata discovery, RFC 7636 PKCE `S256` challenge & authorize URL builder, and per-server `disabled_tools` filtering.
- **Projects, Cloud S3 Sync, OS Keychain, mTLS & External Importer**
  - **Projects Registry & Git Clone** (`crates/quench-core/src/projects.rs`): `ProjectStore` CRUD/archive and cancellable `clone_git_repository`.
  - **Auto-Scan External Session Importer** (`crates/quench-core/src/import.rs`): discovers local Claude Code, Codex, OpenCode, and Pi sessions automatically.
  - **Pure-Rust S3 Encrypted Sync & Data Relocation** (`crates/quench-core/src/config_sync.rs`): AWS Signature Version 4 (`AWS4-HMAC-SHA256`) encrypted push/pull compatible with AWS S3 / R2 / MinIO / OSS, conflict digest tracking, and atomic `relocate_data_directory`.
  - **OS Keychain, Crash Sentinel & Markdown Export** (`crates/quench-core/src/keychain.rs`): native Windows Credential Manager FFI (`CredWriteW`/`CredReadW`/`CredDeleteW`), unclean-shutdown `CrashSentinel`, and session Markdown exporter.
  - **Provider Studio Upgrades**: custom CA & mTLS client certificate PEM support (`build_http_client_with_tls`), multi-account `VendorAccount` metadata, and provider/model reordering.
- **Native Desktop Integration & Auto-Updater**
  - **Persistent System Tray & Desktop Host** (`crates/quench-ui/src/tray.rs`): native Windows `Shell_NotifyIconW` persistent tray icon, taskbar unread attention flash, `SetThreadExecutionState` keep-awake while agents run, and per-data-directory `SingleInstanceGuard`.
  - **Streaming SHA-256 Auto-Updater** (`crates/quench-core/src/updates.rs`): platform asset matching, streaming download into update cache with SHA-256 verification, and installer/archive launcher.

## [0.2.0] - 2026-12-12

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

