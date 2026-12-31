# AGENTS.md — Quench 开发与架构红线

Quench 是一个用原生 Rust 构建的桌面端（GPUI）与终端 TUI（Ratatui）编程 Agent。当前版本以根目录 `Cargo.toml` 的 `[workspace.package].version` 为准。
本文件是仓库内所有人类与 AI 贡献者必须遵守的契约；面向外部 PR 贡献者的简化版指南见 [CONTRIBUTING.md](CONTRIBUTING.md)。
任何改动若与本文件冲突，以本文件为准；需要变更红线时，必须在新里程碑的 SPEC 中显式修订。

## 1. 工作区布局

```
Cargo.toml                  # workspace 根，统一 [workspace.dependencies]
AGENTS.md                   # 本文件（架构与开发红线）
CONTRIBUTING.md             # 外部 PR 贡献指南
.github/workflows/          # ci.yml（多平台校验）与 release.yml（v* 标签自动发布二进制）
.github/pull_request_template.md # PR 检查清单
crates/quench-tools/        # 路径沙箱 + Tool trait + 内置工具 + git worktree 隔离（零 GUI、零 quench-core）
crates/quench-core/         # Agent 状态机 + LLM 接入(含弹性重试) + SQLite WAL/JSONL 混合 SessionStore + SettingsStore + compaction/ACP + worktree facade（依赖 quench-tools，零 GUI）
crates/quench-cli/          # 终端 REPL 与全屏 Ratatui TUI（二进制，依赖 core + tools + anyhow）
crates/quench-ui/           # 桌面壳（唯一允许依赖 gpui-kit；经 TokioAgentBridge 与 quench-core 通信）
crates/quench-eval/         # 无头端到端评测运行器（二进制 + 库，依赖 core + tools）
evals/tasks/                # 分级实战评测题与隐藏验收测试
```

## 2. 依赖红线（单向拓扑，严禁循环）

```
quench-cli ──► quench-core ──► quench-tools
     └────────► quench-tools
quench-ui   ──► quench-core ──► quench-tools
```

- 依赖版本一律在根 `Cargo.toml` 的 `[workspace.dependencies]` 中声明，成员 crate 只写 `x.workspace = true`。
- `crates/quench-tools/Cargo.toml` 与 `crates/quench-core/Cargo.toml` **严禁**出现任何 GUI crate
  （`gpui`、`gpui-component`、`winit`、`tao`、`egui`、`iced` 等）。
- `quench-tools` **严禁**依赖 `quench-core`；`quench-core` 严禁依赖 `quench-cli`。
- `quench-ui` 是**唯一**允许依赖 `gpui-kit` 的 crate（它自带匹配版本的 `gpui`、`gpui-base`、`gpui-component` 与图标资源；当前锁定 `gpui-kit = "0.11.0"`）；严禁单独引入 `gpui = "0.3.0"` 等会造成类型冲突的独立版本。
- `quench-ui` 只通过 `TokioAgentBridge` 封装的 `quench_core::AgentHandle` / `SessionStore` / `quench_core::worktree` 与后台内核交互：**严禁**在 GPUI 主线程直接调用 LLM、读写工作区或持久化文件、启动外部编辑器或执行 Shell/`git` 命令，也严禁依赖 `quench-tools`。
- 后台 Tokio Runtime 必须跑在独立 OS 线程（`quench-tokio-runtime`），统一托管多个并发活跃会话的 `AgentRuntime` 实例、`FileSessionStore` 持久化与 `worktree` 操作，经异步通道将事件桥接到 GPUI 前台；严禁阻塞 GPUI 主渲染线程。
- Rust edition 2024，workspace `resolver = "3"`。

## 3. 错误处理与日志

- 库层（`quench-tools`、`quench-core`）统一 `thiserror` 定义错误枚举，不使用 `anyhow`。
- 应用层（`quench-cli`）使用 `anyhow` 做上下文包装与最终上报。
- 日志统一 `tracing`；库内用 `tracing::debug!/warn!`，CLI 负责 subscriber 初始化（默认 `warn`）。全屏 TUI 模式下**严禁**向 `stderr` 写任何日志或 `eprintln!`，必须无 ANSI 写入 `<data_root>/logs/quench-tui.log`（失败降级 `io::sink()`），防止冲毁备用屏缓冲区。
- 禁止 `unwrap()`/`expect()` 处理可恢复的用户输入或 IO；测试代码例外。

## 4. 桌面 UI 性能与体验红线

- **顶满显示器刷新率**：面向低配机、会话数量多与长会话历史场景，UI 必须保持原生显示器刷新率流畅运行。
  - 保留根 `Cargo.toml` 的 `[profile.dev.package."*"] opt-level = 2`（保证 dev 构建下 GPUI/taffy/syntect/image 跑满高刷）。
  - 严禁在 `render()` 热路径每帧做全量克隆、小写化、哈希、排序或重建 `HashMap`；派生索引/分组必须用 `window.use_keyed_state(...)`、`Arc<[T]>` 与零分配签名缓存，缓存查找与淘汰必须为 `O(1)`（`HashMap` + `VecDeque`）。
  - 主题切换与弹层动画走 VSync 驱动的 `crate::motion`；涉及缓存/分组改动需补充大规模回归测试（如 `20 项目 × 500 会话`）。
- **多风格与防穿透**：`Claude Code`、`淬钢 (Tempered Steel)` 与 `雾白 (Mist)` 三套风格独立切换且互不影响；已彻底移除 IDE 模式，不得重新引入。所有弹窗、下拉栏、右键菜单与 popover 必须 `.occlude()` 防鼠标穿透。
- **侧栏、引用与设置同步**：左侧栏项目会话默认折叠显示最新 5 条并支持删除整项目会话及已删除目录兜底；右侧栏全部关闭时自动收起且不得无故自展开；文件管理器打开文件不得布局漂移；会话引用在 UI 显示为圆角卡片、在 TUI 显示为 `[引用: 标题]`；`AppSettings` 与模型元数据需同步至 TUI（含 `/settings [reload]`）。
- **多语言**：面向用户的 UI/TUI 文案需同时维护 `En` / `ZhCn` / `ZhTw`。

## 5. 安全与沙箱

- 一切文件系统访问都必须先经 `WorkspaceRoot::resolve_existing`（读）或
  `WorkspaceRoot::resolve_for_write`（写）校验；不得直接用裸 `Path` 读写磁盘。
- 沙箱校验基于 `dunce::canonicalize` 后的前缀比较：拒绝 `..` 逃逸、绝对越界路径、符号链接逃逸、
  含 NUL 的路径。新建路径必须向上找到最近的已存在祖先并 canonicalize 校验。
- `edit_file` / `write_file` 是两阶段协议：`prepare` 只生成 `DiffPreview` + `StagedWrite`，**绝不写盘**；
  `execute` 落盘前必须复核 `base_sha256`，发现外部篡改即拒绝（TOCTOU 防护）。
- API Key 严禁以明文写入任何 `tracing` 日志或错误信息；`ProviderProfile`、`AgentConfig` 的 `Debug` 实现及连接错误均必须经过 `mask_api_key` 脱敏，`FileSettingsStore` 在 Unix 下强制设置 `0o600` 权限。
- Git Worktree 合并（`merge_worktree_to_base`）仅允许合并 `quench/` 分支且必须在主工作区无未提交变更时执行；冲突时必须立刻执行 `git merge --abort` 恢复主工作区洁净状态。
- 会话存储采用 `SQLite (WAL)` 索引（`index.sqlite`）+ `sessions/<id>.jsonl` 正文混合架构；禁止绕过 `SessionStore` 直接修改索引或破坏跨进程并发安全。
- 上下文压缩（`compaction`）严禁切断 `assistant(tool_calls)` 与对应 `tool` 结果之间的配对边界，硬压缩必须持久化 `SessionRecord::Compacted` 检查点。
- ACP（`crates/quench-core/src/acp/`）严格对齐上游 `ranxianglei/billion-context` 默认机制（含 `require_usage_sample_for_pressure: true`、`max_estimate_hold_rounds: 2` 与基线回落）；不得伪造 `SessionRecord::Compacted` 破坏 ACP 无损回放；预检保留真实 `usage_anchor`（压缩后清零），上下文显示对异常骤降使用 `RequestContext::display_tokens()` 防抖而不篡改原始计费与日志。
- 子进程必须 `kill_on_drop(true)`；超时或取消时终止整个进程树（Windows `taskkill /T /F`，
  Unix 进程组 `killpg`），并 `wait()` 回收，禁止留下僵尸/孤儿进程。

## 6. 平台适配

- Windows 命令统一走 PowerShell：`powershell.exe -NoProfile -NonInteractive -Command`，
  前置 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding;`
  以 UTF-8 输出；非 Windows 使用 `sh -c`。
- 子进程输出一律按字节读取后用 `String::from_utf8_lossy` 解码，禁止 `from_utf8().unwrap()`。
- `edit_file` 匹配时把 CRLF 归一化为 LF，落盘时恢复原文件的换行风格。
- TUI 在传统 Windows `conhost.exe`（`g.ascii`）下必须使用单列 ASCII 符号、宽字符边界保护、东亚歧义字符净化与逐行 `Clear(ClearType::CurrentLine)` 重绘。

## 7. 并发与取消

- `AgentRuntime::run` 主循环必须持续消费 `UserCommand`；单轮 Turn 派发到后台任务，
  主循环用 `tokio::select!` 同时监听命令通道与 Turn 完成信号，绝不阻塞在 LLM 流、审批或工具执行上。
- 每个 Turn 持有独立 `CancellationToken`；收到 `CancelCurrentTurn` 后必须能中断 SSE 读取、
  审批挂起与子进程，并在 2 秒内发出 `TurnCancelled` 且状态回到 `Idle`。
- 新会话默认不设单轮工具步数上限（`AgentConfig::unlimited_steps = true`）；显式传入 `--max-steps` 或自定义模式设定上限时生效，`AgentConfig::max_steps`（`DEFAULT_MAX_STEPS = 20`）作为有限回退值，超限优雅报错并回 `Idle`。

## 8. 事件与审批契约

- `AgentEvent` 中不存在独立的 `DiffPreview` 变体：Diff 只能通过 `ApprovalPending` 里的
  `ApprovalKind::Diff { preview }` 下发。
- 审批只有一条用户指令：`UserCommand::RespondApproval { call_id, decision }`。
- 事件通道 `mpsc::unbounded_channel` 保持无损有序；不要丢弃 `UsageUpdated`。

## 9. 测试纪律

- 每个 crate 完成后必须 `cargo check -p <crate>` 通过；最终 `cargo test --workspace` 全绿（CI 中 `quench-ui` 使用 `nightly`）。
- 禁止通过删减断言、放宽边界或 mock 掉被测逻辑来“通过”测试；新增行为必须附带真实黑盒测试。
- 测试用临时目录（`tempfile` 或 `portable.txt`），不污染仓库、不触碰真实 `%LOCALAPPDATA%\quench\Quench\data`；不得依赖网络。

## 10. 代码风格

- `cargo fmt` 格式化；`cargo clippy --workspace --all-targets`（`quench-ui` 加 `-A unknown-lints -A clippy::large-unopt-stack-frames`）无 error（warning 尽量清零）。
- 公开 API 必须有 doc comment；模块内聚，跨 crate 只暴露契约类型。

## 11. 版本管理规范

- 远程仓库：`https://github.com/clockclock1/Quench`（默认分支 `main`）。
- 每个里程碑或内聚改动在通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 与 `cargo test --workspace` 后及时提交。
- 提交信息遵循 Conventional Commits（`feat:`、`fix:`、`refactor:`、`test:`、`docs:`、`chore:`）。
- 严禁提交 API Key/密钥、`target/`、`.swarm/` 与临时 `evals/results/` 评测产物；保留 `.gitattributes` 对 CRLF 测试夹具的保护。
