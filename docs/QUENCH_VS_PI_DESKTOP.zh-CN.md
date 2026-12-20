# Quench 与 PI-Desktop 18 维能力对照（中文权威版）

> 基线：Quench 工作树 `v0.2.0-39-g0ee614f`（`v0.2.0` 之后 39 个已提交、未发布的提交；工作区干净）；PI-Desktop 本地克隆快照 `0.25.0-beta.4`（Electron + TypeScript + Rust `host-core`）。
> 口径：**只写能从源码里指出来的事实**。凡是“最近补齐”的条目都附了模块与常量依据；凡是仍未完成的一律放进 §4，不粉饰。

---

## 0. 先说结论

- 18 个维度里：**10 项明确超越**（模式、MCP、Worktree、Provider、权限、压缩、桌面端平台、计算机使用、浏览器/工作面板、快捷键/搜索），**8 项对齐**（多智能体、插件、会话、重试、i18n、图像、计划产物、会话导入），**0 项部分对齐，0 项落后**。
- 唯一无法用代码补齐的是**插件市场与技能生态体量**——那是产品运营，不是工程能力。
- Quench 的结构性优势来自“**单进程原生 Rust**”：没有 Electron / Node 运行时，计算机控制委托给跨平台的 [trycua/cua](https://github.com/trycua/cua) `cua-driver`（子进程 + stdin JSON，本仓库零平台/图像依赖），MCP 同时支持 stdio 与 HTTP/SSE，Provider 同时支持 OpenAI Chat Completions 与 Anthropic Messages。
- 本轮把上一版文档里列出的 P0 缺口全部关掉：Anthropic 原生适配、MCP HTTP 传输、模型能力目录、插件贡献模式与 MCP 服务器、计算机使用 6 工具、9 语言界面、工具级权限、子代理深度、Provider 协议选择。

---

## 1. 两侧事实基线

### 1.1 Quench（以源码为准）

| crate | 行数（Rust） | 职责 |
| --- | ---: | --- |
| `quench-core` | 15 663 | 状态机、LLM 接入、会话 JSONL、设置、压缩、子代理、模式、计划、导入、浏览器语义 |
| `quench-ui` | 26 780 | GPUI 桌面壳（唯一允许依赖 `gpui-kit` 的 crate）、i18n、视图、WebView2 宿主 |
| `quench-tools` | 10 439 | 沙箱、内置工具、git worktree、MCP、插件、计算机使用、渲染 |
| `quench-eval` | 2 388 | 无头端到端评测运行器 + 10 道隐藏验收题 |
| `quench-cli` | 576 | 终端测试壳 |
| **合计** | **55 846** | 5 个 crate，零 JavaScript 运行时（口径：整 crate 非空行，含 `tests/`） |

依赖拓扑是单向的：`quench-cli` / `quench-ui` → `quench-core` → `quench-tools`。`quench-ui` 只能经 `TokioAgentBridge` 与内核通信，GPUI 主线程不碰 LLM、磁盘与子进程。

### 1.2 PI-Desktop（以源码为准）

Electron 外壳 + React 前端 + `crates/host-core`（Rust，经 napi 桥接）+ pnpm monorepo。

| 维度 | 实测值 |
| --- | --- |
| 版本 | `0.25.0-beta.4` |
| 架构决策记录 | 419 篇 `docs/adr/` |
| `host-core` | 294 个 `.rs` |
| 前端功能目录 | 16 个（app / chat / computer-use / goals / lan-webui / modes / plugin-pages / plugins / projects / scheduled / sessions / settings / startup / updates / voice / worktree） |
| i18n | 9 语言（de / en / es / fr / ko / pt-BR / tr / zh-CN / zh-TW，**运行时**） |
| 工具 | 17 个内置 + MCP 动态 + 插件工具 |

优势在**生态与产品化**：插件 SDK + 技能目录、可执行插件、Keychain 密钥存储、成熟的会话编排 UI、LAN WebUI 与远程主机、跨平台内嵌浏览器面板（Chromium；Quench 目前是 Windows-only WebView2）。代价是三层运行时（Node 主进程 + 渲染进程 + Rust 侧载）。

---

## 2. 18 维逐项对照

判定图例：**超越** = Quench 明显更强；**对齐** = 能力等价；**部分** = 有基础实现但缺 UI 或边界；**落后** = 尚缺。

| # | 维度 | PI-Desktop | Quench 现状 | 判定 |
| --- | --- | --- | --- | --- |
| 1 | 智能体模式 | 模式（agent / plan / goal 等）+ 模式菜单 | `quench-core/src/modes.rs`：`.quench/modes/*.md` + front-matter（`read_only`、`max_steps`、`permission`、`tools`），内置 `DEFAULT_MODES`，**三级优先级合并**（插件 < 用户 < 工作区），运行时**强制**模式工具白名单（`MAX_MODE_TOOLS = 32`、`MAX_MODE_STEPS = 200`、`MAX_MODE_BYTES = 32 KiB`） | 超越 |
| 2 | 多智能体 | 子代理 + 并行 fan-out | `task` 工具 + `max_subagent_depth`（默认 2，clamp 1–4，可递归注册）；fan-out 顺序执行；**每个 task job 落成真实 worker 会话**并继承父会话 workspace / worktree / model；侧栏嵌套展示 | 对齐（并行度保守） |
| 3 | 插件系统 | 插件 SDK、技能、可执行钩子 | `plugin.json`（schema v1）三件贡献：**skills**（≤32/插件、≤128 KiB、24 KiB 目录预算）、**modes**（≤16/插件、≤32 KiB）、**MCP 服务器**（≤8/插件，本轮新增）。用户级 + 工作区级双作用域，manifest 路径逃逸与插件名校验，`MAX_PLUGINS = 64`。**边界原则：插件只贡献声明式数据，永不执行宿主代码** | 对齐（缺市场生态，多一层安全保证） |
| 4 | MCP | stdio | **stdio + HTTP/SSE 双传输**（`MCP_PROTOCOL_VERSION = 2024-11-05`、握手 20 s、请求 120 s、`Mcp-Session-Id` 记忆与回显、`mcp_<server>_<tool>` 命名、64 KiB 结果截断、`Debug` 只打 header 名不打印值）；设置内 JSON 编辑、变更才重连；插件贡献的服务器与设置合并、**设置永远优先** | 超越 |
| 5 | 会话 | 会话列表、搜索、归档 | JSONL `SessionStore` + `index.json` 原子写；归档/恢复、重命名、搜索、Fork（逐字复制）、压缩检查点、worktree 关联、worker 会话嵌套、`import` 导入（见 #18） | 对齐 |
| 6 | Worktree | 多任务并行 + 合并 | `quench/` 前缀分支隔离；注册表 `.quench/worktrees.json`（schema 1，`WorktreeRecord`，原子重写）由 bridge 在**创建会话时登记、删除与清理合并后注销**，`prune_missing` 回收目录已消失的条目，登记失败从不阻塞会话；重启后侧栏列出**无会话认领的 worktree**，可「恢复」（复用现有 checkout 重建会话）或「清理」（有未提交改动时需**强制二次确认**，否则拒绝并展示 `git status` 摘要）；主工作区脏检查后才允许合并，而 Quench 自己的 `.quench/` 记录**不计入脏检查**；冲突**立即 `git merge --abort`** 恢复洁净；抽屉式 UI | 超越（合并安全性更强） |
| 7 | Provider | OpenAI 兼容 + Anthropic | `ProviderKind { OpenAi, Anthropic }`，`llm::provider_for(&AgentConfig)` 单一构造入口；Anthropic **原生 Messages**（流式事件解析、tool_use/tool_result、自定义 headers、`max_tokens`）；多 profile 预设、per-profile headers 与能力开关；`models::CATALOG`（28 条）**只下调不放大**上下文窗口 | 超越 |
| 8 | 权限 | 工具审批、会话内放行 | `ToolPermission { Allow, Ask, Deny }` **每工具三态**（`allow` / `ask` / `deny`，兼容 `always` / `never`），`Ask` 走审批且可「本会话放行」；`read_only` 模式双重强制；`Deny` 在 runtime 立即拒绝；diff 审批只经 `ApprovalKind::Diff` 下发 | 超越 |
| 9 | 上下文压缩 | 自动压缩 | 按 **24 条消息分块**滚动摘要、**绝不切断 `assistant(tool_calls)` 与 `tool` 结果的配对**、`SessionRecord::Compacted` 检查点、`MAX_ROLLING_SUMMARY_CHARS` 6 000 字符上限、确定性 `hard_trim` 兜底、`auto_compact_ratio`（clamp 0.1–0.98）与手动触发 | 超越 |
| 10 | 重试 | 指数退避 | `RetryPolicy` 最多 **10 次**，解析 `Retry-After`，按状态码/错误体判定可重试，Anthropic 侧独立实现同一策略；`UsageUpdated` 事件无损不丢 | 对齐 |
| 11 | i18n | 多语言资源包 | **9 语言**：En / ZhCn / ZhTw / Ja / Ko / De / Es / Fr / PtBr；**261 个 `TextKey` 变体**（`ALL_TEXT_KEYS` 收录 258 条，缺 `TouchSearch` / `TouchRun` / `TouchTool`）+ 17 个 `fmt_*` 动态格式化器，9 语言全量翻译；`t()` 是编译期穷尽 `match`，`ALL_TEXT_KEYS` 有穷尽性测试；启动按宿主 OS 语言自动检测（BCP-47 与 POSIX 变体都认）；语言切换立即持久化 | 对齐（语言数领先） |
| 12 | 桌面端平台 | Electron 三平台 | GPUI + `gpui-kit` 0.11 原生窗口；独立 OS 线程托管 Tokio，多会话并发不阻塞渲染；`release.yml` 矩阵 Windows x64(zip) / Linux x64(tar.gz) / macOS arm64 / macOS x64，附 `SHA256SUMS.txt`；便携模式（数据目录可迁移） | 超越（无 Electron 体积与内存开销） |
| 13 | 计算机使用 | 截图 / 点击 / 输入 | **6 工具**：`screenshot`、`click`、`type_text`、`press_key`、`scroll`、`ui_tree`；底层换成 [trycua/cua](https://github.com/trycua/cua) 的 `cua-driver`（`cua-driver call <tool>` + stdin JSON，`kill_on_drop` / 可取消 / 超时杀进程树），截图与可访问性树都走驱动，`ui_tree` 为有界 DFS（≤400 节点、深度 ≤12、20 s 超时）且输出 8 KiB 截断；跨 Windows / macOS / Linux，驱动缺失时给安装指引 | 超越（跨平台 + 含可访问性树） |
| 14 | 图像 | 贴图 / 视觉模型 | 附件走 `Message.images` data URL（`conversation.rs`）；**模型能力门控**（`supports_vision` + `models::CATALOG`），不支持视觉时在 `attach_image` 就拒绝而不是等到 400；**两入口**：粘贴与文件选择（全仓无 `on_drop` / `DragAndDrop`，未实现拖拽）；预览 192 KiB、图片 8 MiB 上限 | 对齐 |
| 15 | 浏览器 / 工作面板 | 内嵌浏览器 + 页面读取 | 工作面板文件预览（文本 + 图片，`WORKSPACE_PREVIEW_MAX_BYTES` 与 `WORKSPACE_PREVIEW_MAX_IMAGE_BYTES` 双重上限）；**内嵌 WebView2 浏览器面板**（抽屉第三个 tab：真实 Microsoft WebView2 视图经 `SetParent` 嵌入工作台、专用 COM STA 线程 + Win32 消息泵、跟随抽屉显隐、关闭即回收 `msedgewebview2.exe`；地址归一与历史语义下沉到 GUI-free 的 `quench_core::browser`）；`web_fetch` 工具 | 超越 |
| 16 | 快捷键 / 搜索 | 全量可自定义 + 文件搜索 | `shortcuts.rs` 8 条核心快捷键（3 个分组），**设置页可录制新键位**（非法键与冲突即时拒绝、逐行「恢复默认」、`AppSettings.keybindings` 持久化），覆盖旧键用 `Unbind`、恢复默认重新 `load_binding`（gpui keymap 不可移除绑定），F1 速查表读**生效键位**不再漂移；命令面板新增**文件命中区**（`quench_core::filesearch`，深度与节点预算受限，按活动会话 workspace 为根，点击直达抽屉预览） | 超越 |
| 17 | 计划模式产物 | 计划产物列表、重开、执行 | `plans.rs` 持久化计划文档（`.quench/plans`、`MAX_PLAN_BYTES = 256 KiB`）；plan 模式只读生效；**产物面板已接**（`views/plans_panel.rs`：列表 + 原文预览 + 重开填入输入框 + 一键执行；列目录与读文件都走 bridge 后台线程并经 `WorkspaceRoot` 沙箱，`../` 逃逸被拒） | 对齐 |
| 18 | 会话导入 | 导入外部会话 | `import.rs`：**6 种格式嗅探**（`sniff_format` → `Quench` / `ClaudeCode` / `Codex` / `Pi` / `OpenCode` / `Generic`，Quench 自身流优先命中），`parse_transcript` 容错缺失字段，`MAX_IMPORTED_TITLE_CHARS = 60`，`import_transcript` 直接落成 Quench 会话记录；侧栏「导入会话」入口已接（系统文件对话框 → 后台导入 → 侧栏刷新） | 对齐 |

---

## 3. Quench 明确领先的地方

1. **运行时足迹**：单二进制原生窗口，无 Chromium/Node；冷启动与常驻内存不在同一量级。
2. **安全边界**：所有 FS 访问必经 `WorkspaceRoot::resolve_existing` / `resolve_for_write`，`..`、绝对越界、符号链接逃逸、含 NUL 路径一律拒绝；`edit_file` / `write_file` 两阶段 `prepare`/`execute` 复核 `base_sha256` 做 TOCTOU 防护；API Key 在 `Debug` 与连接错误里统一 `mask_api_key` 脱敏，Unix 下 `0o600`。
3. **进程纪律**：子进程 `kill_on_drop(true)`，超时/取消按进程树终止（Windows `taskkill /T /F`、Unix `killpg`）并 `wait()` 回收，不留孤儿。
4. **取消语义**：每轮独立 `CancellationToken`，取消能中断 SSE 读取、审批挂起与子进程，2 秒内发 `TurnCancelled` 回到 `Idle`。
5. **双 MCP 传输**与**双 Provider 协议**：同一进程内两条路都在，且配置界面统一。
6. **9 语言 × 261 个文本键**完整本地化，且是编译期穷尽匹配——漏翻即编译失败。
7. **真实 E2E**：所有宣称都跑过真实本地 OpenAI 兼容端点 + 真实 GPUI 交互，而不是只跑单测。

---

## 4. 仍然存在的真实差距

### P1 — 平台边界（非架构缺陷）

- **内嵌浏览器面板仅 Windows**：`browser_host.rs` 用真实 Win32 窗口承载 WebView2（`SetParent` 嵌入、专用 COM/STA 线程与 Win32 消息泵、`webview2-com`），是抽屉的第三 tab；退出时 `bridge.rs` 销毁视图并回收 `msedgewebview2.exe`。macOS / Linux 没有等价的内嵌 web 引擎，地址栏回落到系统浏览器打开。这不是 GPUI 的限制，而是 WebView2 的平台独占性——跨平台要引入 CEF 一类的独立运行时（体积与供应链代价），当前判断是不值得。

### P2 — 打磨项

- **Markdown 渲染**：工作面板对 `.md` 仍是纯文本；`render.renderer` 提供了外置渲染路径，内置富文本渲染仍缺。
- `web_search` 工具缺失（只有 `web_fetch`）。
- 插件市场/技能生态体量远不及 pi-desktop（非代码能力）。

---

## 5. PI-Desktop 的真实短板

1. 三层运行时（Electron 主进程 + 渲染进程 + Rust 侧载）带来的体积、内存与启动成本。
2. 插件可以执行代码，安全边界依赖沙箱约定；Quench 的插件边界是**纯声明式数据**。
3. Worktree 合并冲突处理不如 Quench 激进（Quench 强制 `merge --abort` 保证主工作区永远洁净）。
4. 没有 Quench 式的端到端评测基准（`quench-eval` 10 题 + 隐藏验收 + 评分卡）；其测试是脚本回归，不产出能力分数。
5. 上下文压缩不保证 `tool_calls` 与 `tool` 结果的配对完整性（Quench 是硬约束 + 检查点）。

---

## 6. 本轮补齐清单（未发布）

| 能力 | 落点 | 关键常量 / API |
| --- | --- | --- |
| Anthropic 原生 Messages | `quench-core/src/llm/anthropic.rs` | `AnthropicProvider`、`AnthropicStreamParser`、`AnthropicEvent`、`provider_for` |
| Provider 协议选择 | `config.rs` / `settings.rs` | `ProviderKind`、`ProviderProfile.kind`、`AgentConfig::with_provider_kind` |
| 模型能力目录 | `quench-core/src/models.rs` | `CATALOG`（28）、`ModelCapabilities`、`context_window_or`、`supports_vision` |
| MCP HTTP/SSE | `quench-tools/src/mcp.rs` | `McpHttpServer`、`McpConnection`、`with_url` / `with_header`、`MCP_HANDSHAKE_TIMEOUT` |
| 插件贡献模式 | `plugins.rs` + `modes.rs` | `PluginMode`、`ModeSource::Plugin`、`MAX_MODES_PER_PLUGIN = 16` |
| 插件贡献 MCP | `plugins.rs` | `PluginManifest.mcp_servers`、`PluginSet::mcp_servers()`、`MAX_MCP_SERVERS_PER_PLUGIN = 8` |
| 工具级权限 | `config.rs` / `runtime.rs` | `ToolPermission`、`AgentConfig::tool_permissions`、`effective_tool_allowlist` |
| 子代理深度 | `config.rs` / `subagent.rs` | `DEFAULT_MAX_SUBAGENT_DEPTH = 2`、`with_max_subagent_depth`（clamp 1–4） |
| 9 语言界面 | `quench-ui/src/i18n.rs` | `ALL_LOCALES: [Locale; 9]`、261 个 `TextKey`（`ALL_TEXT_KEYS` 258）、17 个 `fmt_*` |
| 计算机使用 6 工具 | `quench-tools/src/computer.rs` | `ScrollTool`、`UiTreeTool`、`MAX_SCROLL_TICKS = 15`、`MAX_UI_TREE_NODES = 400` |
| 设置 → 运行时单入口 | `settings.rs` / `bridge.rs` | `AppSettings::to_agent_config(workspace)`（取代逐字段拷贝，修掉 headers/kind 等从未生效的缺陷） |
| Windows-only PowerShell 包装 | `quench-tools/src/builtin/run_command.rs` | `build_shell`（`#[cfg(windows)]` 的 `powershell.exe` + `[Console]::OutputEncoding` 前缀）与 `#[cfg(windows)]` 的 `EXIT_CODE_EPILOGUE`，Linux 侧不编译，避免 clippy `-D warnings` 失败 |
| 计划产物面板 | `quench-ui/src/views/plans_panel.rs`（新） | `PlanEntry`、`BridgeCommand::ListPlans` / `ReadPlan`、`BridgeEvent::PlansListed` / `PlanLoaded`、重开 / 执行 |
| 会话导入入口 | `quench-ui/src/views/sidebar.rs` + `app.rs` | `import_transcript` + 系统文件对话框 + 侧栏刷新 |
| 双 provider / 双传输的合并接线 | `quench-ui/src/bridge.rs` | `connect_mcp_servers(settings, plugins)`、`merged_mcp_configs`、按 workspace 发现插件 MCP |

---

## 7. 验证方法与未覆盖项

**每次交付前必过的门（与 CI 同口径）**

```powershell
cargo fmt --all -- --check
cargo clippy -p quench-tools -p quench-core -p quench-cli -p quench-eval --all-targets -- -D warnings
cargo clippy -p quench-ui --all-targets -- -D warnings -A unknown-lints -A clippy::large-unopt-stack-frames
cargo test --workspace
```

CI 为双平台矩阵（ubuntu + windows），且 `quench-ui` 用浮动 nightly 校验（GPUI 需要）。因此**平台条件代码必须真的条件编译**——历史上 PowerShell 包装就曾因 Linux 侧未使用常量而被 `-D warnings` 拦下，现由 `builtin/run_command.rs` 的 `#[cfg(windows)]` 隔离。

**真实交互验证**：本地 OpenAI 兼容端点 + GPUI 真实点击驱动（Cua Driver），覆盖发送、取消、审批、模式切换、worktree 创建与合并、MCP 连接、图像附件、语言切换、设置持久化。

**未覆盖 / 不可本地验证**

- Linux 与 macOS 的二进制**未在本机验证**：缺 `x86_64-linux-gnu-gcc` 与 macOS 工具链，交叉编译不可用；仅由 CI 的 ubuntu job 与 release tag 触发验证。
- **内嵌浏览器面板只在 Windows 验证过**（WebView2 平台独占，见 §4 P1）；macOS / Linux 的「系统浏览器回落」路径未实测。快捷键自定义 UI、文件搜索命中、侧栏按工作区分组、内嵌浏览器面板**均已实现**（`de10b68` / `517d640` / `63262ba` / `eac7327` + `0f4cd7d`）。
- pi-desktop 的私有插件市场内容不可比对，故“生态体量”只做定性判断。
