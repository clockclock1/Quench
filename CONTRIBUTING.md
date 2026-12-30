# Quench 开发与 PR 贡献准则

欢迎向 Quench 提交 PR！Quench 是一个原生 Rust 构建的桌面端（GPUI）与终端 TUI（Ratatui）编程 Agent。
本准则基于当前 `v0.23.2` 架构、安全红线、性能规范与 CI 流程整理。提交 PR 前请逐项核对；完整内部契约见 [AGENTS.md](AGENTS.md)。

## 1. 工作区结构与依赖红线

```text
quench-cli  ──► quench-core ──► quench-tools
     └────────► quench-tools
quench-ui   ──► quench-core ──► quench-tools
quench-eval ──► quench-core ──► quench-tools
```

- **工具链**：Rust Edition `2024`，workspace `resolver = "3"`，`rust-version = "1.85"`（CI 中 `core/tools/cli/eval` 使用 `stable`，`quench-ui` 使用 `nightly`）。
- **依赖集中管理**：所有第三方依赖版本统一在根 `Cargo.toml` 的 `[workspace.dependencies]` 中声明，成员 crate 只写 `x.workspace = true`。
- **单向依赖，严禁循环与跨层污染**：
  - `quench-tools` 与 `quench-core` **严禁**引入任何 GUI crate（`gpui`、`gpui-component`、`winit`、`tao`、`egui`、`iced` 等）。
  - `quench-tools` 不得依赖 `quench-core`；`quench-core` 不得依赖 `quench-cli` 或 `quench-ui`。
  - `quench-ui` 是**唯一**允许依赖 `gpui-kit`（当前锁定 `0.11.0`）的 crate，严禁单独引入不同版本的 `gpui`。
  - `quench-ui` 不得直接依赖 `quench-tools`。所有内核交互、文件 IO、LLM 请求、持久化、外部编辑器与 Shell/`git` 操作必须经 `TokioAgentBridge` 在独立后台 OS 线程（`quench-tokio-runtime`）执行。

## 2. 桌面 UI 性能与体验红线（顶满显示器帧率）

### 2.1 原生刷新率性能规范
- 目标是在**低配机、会话数量多、单会话历史长**的场景下，UI 依然**顶满显示器原生刷新率**运行，不卡顿、不掉帧。
- **主线程零阻塞**：严禁在 GPUI 主渲染线程做磁盘 IO、网络/LLM 请求、SQLite 读写或子进程调用。
- **保持依赖优化**：不要移除根 `Cargo.toml` 中的 `[profile.dev.package."*"] opt-level = 2`（保证 dev 构建下 GPUI/taffy/syntect/image 也能跑满高刷）。
- **消除每帧热路径开销**：
  - 严禁在 `render()` 内每帧对全量会话、文件树或时间线做字符串克隆、小写化、哈希、排序或重建 `HashMap`。
  - 派生索引和分组必须缓存（如 `window.use_keyed_state(...)`、`Arc<[T]>`、零分配数据签名守卫）；缓存查找与淘汰必须为 `O(1)`（`HashMap` + `VecDeque`，禁止热路径线性 `Vec::find` + `remove(0)`）。
  - 主题切换、弹层与折叠动画必须走 VSync 驱动的 `crate::motion`，禁止主线程忙等或频繁整树重绘。
- **规模回归测试**：改动侧边栏分组、时间线渲染或缓存逻辑时，应补充大规模数据测试（例如 `20 项目 × 500 会话` 级别的缓存命中与失效测试）。

### 2.2 交互、布局与视觉规范
- **双套界面风格严格隔离**：`Claude Code` 风格与 `淬钢 (Tempered Steel)` 风格为独立切换，改动一套样式不得破坏另一套；主题切换保持平滑动画过渡。
- **已移除 IDE 模式**：多窗口 IDE 模式已在 `v0.21.21` 彻底移除，**不得重新引入**。
- **防鼠标穿透**：所有弹窗、下拉菜单、右键菜单、浮层与 popover 必须调用 `.occlude()` 并正确拦截鼠标点击与滚轮事件，严禁穿透影响后方视图。
- **左右侧边栏行为**：
  - 左侧栏单个项目会话过多时默认折叠为最新 5 条，支持展开/收起；项目右键菜单保留「删除整个工作区的会话」；已删除工作区目录展示 `已删除` / `Missing` 标识，禁用打开/新建操作但允许查看、导出和删除会话。
  - 右侧栏在所有子窗口/标签全部关闭时自动收起；在设置页或空闲态**不得**未经用户操作自动展开。
  - 右侧文件管理器保持 VS Code 式交互，打开文件时主界面不得发生布局漂移。
- **复制、右键与引用美观**：消息复制支持完整 Markdown；右键菜单完整可用；会话引用（`@"chat:... [id]"`）在桌面端渲染为圆角引用卡片、在 TUI 渲染为 `[引用: 标题]`，不得裸露原始语法。
- **回合脚注与媒体/语音/搜索**：
  - 每轮回答左下角脚注显示**当前回合**统计（而非全局累计）与完成时间。
  - 自动识别模型生图/生视频能力并在设置中允许分别指定模型。
  - 本地语音默认部署到软件安装目录；语音未配置或未开启时输入框隐藏语音按钮。
  - 联网搜索自动优选当前可达引擎，跳过不可用引擎。
  - 更新下载动态自适应并发（最高 32 线程），同时兼顾桌面端与 TUI；TUI 更新重启后恢复原工作区与会话。

## 3. 安全、沙箱与存储规范

- **路径沙箱**：一切文件系统访问必须先经 `WorkspaceRoot::resolve_existing`（读）或 `WorkspaceRoot::resolve_for_write`（写）校验（基于 `dunce::canonicalize` 前缀比较，拒绝 `..` 逃逸、绝对越界、符号链接逃逸与含 NUL 路径）。
- **两阶段写入**：`edit_file` / `write_file` 的 `prepare` 只生成 `DiffPreview` + `StagedWrite`，绝不写盘；`execute` 落盘前必须复核 `base_sha256`（TOCTOU 防护）。
- **密钥脱敏**：API Key 严禁以明文写入任何日志、`Debug` 实现、错误信息或提交内容；统一经过 `mask_api_key` 脱敏，`FileSettingsStore` 在 Unix 下强制设置 `0o600` 权限。
- **子进程管理**：必须 `kill_on_drop(true)`；超时/取消时终止整个进程树（Windows `taskkill /T /F`，Unix `killpg`）并 `wait()` 回收；输出按字节读取后用 `String::from_utf8_lossy` 解码。
- **Git Worktree 合并**：仅允许合并 `quench/` 分支且主工作区洁净；冲突时立即执行 `git merge --abort` 恢复洁净状态。
- **混合会话存储**：当前使用 `SQLite (WAL)` 索引（`index.sqlite`）+ `sessions/<id>.jsonl` 正文，严禁绕过 `SessionStore` 直接修改索引或破坏跨进程并发安全。

## 4. 错误处理、并发、TUI 与上下文契约

- **错误与日志**：库层（`quench-tools`、`quench-core`）统一 `thiserror`；应用层（`quench-cli`）使用 `anyhow`；可恢复用户输入/IO 禁止 `unwrap()` / `expect()`（测试除外）；日志统一 `tracing`。
- **全屏 TUI 日志隔离**：TUI 模式下**严禁**向 `stderr` 输出任何日志或 `eprintln!`，必须写入 `<data_root>/logs/quench-tui.log`（打开失败降级 `io::sink()`），防止冲毁备用屏缓冲区导致整屏滚动错位。
- **平台与 `conhost.exe` 适配**：
  - Windows 命令统一走 PowerShell（`powershell.exe -NoProfile -NonInteractive -Command`）并前置 UTF-8 编码；非 Windows 使用 `sh -c`。
  - `edit_file` 匹配时 CRLF 归一化为 LF，落盘恢复原换行风格；保留 `.gitattributes` 对 CRLF 测试夹具的保护。
  - TUI 在传统 `conhost.exe`（`g.ascii`）下必须使用单列 ASCII 符号、宽字符边界保护、东亚歧义宽度字符净化与逐行 `Clear(ClearType::CurrentLine)` 重绘。
- **事件、审批与并发取消**：
  - `AgentEvent` 无独立 `DiffPreview` 变体，Diff 只能通过 `ApprovalPending` 的 `ApprovalKind::Diff { preview }` 下发；审批指令唯一入口为 `UserCommand::RespondApproval { call_id, decision }`。
  - 事件通道 `mpsc::unbounded_channel` 保持无损有序，不要丢弃 `UsageUpdated`。
  - `AgentRuntime::run` 不得阻塞在 LLM 流、审批或工具执行上；收到 `CancelCurrentTurn` 后 2 秒内中断 SSE、审批与子进程，发出 `TurnCancelled` 并回到 `Idle`。
- **UI ↔ TUI 设置与上下文一致**：
  - 新增/修改影响模型、权限、上下文、思考块、工具展示或输入行为的 `AppSettings` 选项时，需同步支持到 `quench-cli` TUI（含 `/settings [reload]`、`SessionModel::pick`/`project`，保留 `provider_model_metadata` 里的真实窗口大小与策略）。
  - ACP 压缩保持与上游 `ranxianglei/billion-context` 默认机制一致（含 `require_usage_sample_for_pressure: true`、`max_estimate_hold_rounds: 2` 与基线回落）；硬压缩严禁切断 `assistant(tool_calls)` 与对应 `tool` 结果边界，且不得伪造 `SessionRecord::Compacted` 破坏 ACP 无损回放。
  - 预检保持真实 `usage_anchor`（压缩后立即清零），上下文指示条对上游异常骤降做防抖（`RequestContext::display_tokens()`），不篡改原始计费与日志。
- **国际化**：面向用户的界面文案需同时维护 `En` / `ZhCn` / `ZhTw`。

## 5. 本地校验与 CI 清单

提 PR 前请确保与 `.github/workflows/ci.yml` 一致的检查全部通过：

```bash
# 1. 格式检查
cargo fmt --all -- --check

# 2. 核心、工具、CLI、评测（stable）
cargo clippy -p quench-tools -p quench-core -p quench-cli -p quench-eval --all-targets -- -D warnings
cargo test -p quench-tools -p quench-core -p quench-cli -p quench-eval

# 3. 桌面端（CI 使用 nightly）
cargo clippy -p quench-ui --all-targets -- -D warnings -A unknown-lints -A clippy::large-unopt-stack-frames
cargo test -p quench-ui --lib
```

- 测试必须使用 `tempfile` 或 `portable.txt` 隔离目录，不得依赖网络，**严禁触碰本地真实 `%LOCALAPPDATA%\quench\Quench\data`**。
- 禁止通过删断言、放宽边界或 mock 掉被测逻辑来“通过”测试。
- 涉及 UI 视觉、性能、主题切换或 TUI `conhost.exe` 渲染的改动，请在 PR 中附截图或可复现验证结果。

## 6. 分支、提交与 PR 规范

- 基于 `main` 开特性分支；Commit 遵循 Conventional Commits（`feat:`、`fix:`、`refactor:`、`test:`、`docs:`、`chore:`）。
- **严禁提交**：API Key/密钥、`target/`、`.swarm/`、临时 `evals/results/` 或本地实验素材/原型文件。
