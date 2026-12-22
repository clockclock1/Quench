# AGENTS.md — Quench 开发与架构红线

Quench 是一个用原生 Rust 构建的桌面编程 Agent。当前版本以根目录 `Cargo.toml` 的 `[workspace.package].version` 为准。Milestone 1–4 于 `v0.1.0` 完成：安全核心与沙箱工具集、GPUI 桌面端、JSONL 会话持久化与 Git Worktree 多任务并行、应用内多 Provider 配置、Worktree 安全合并、LLM 弹性重试与上下文自动/手动压缩。
本文件是仓库内所有人类与 AI 贡献者必须遵守的契约。任何改动若与本文件冲突，以本文件为准；
需要变更红线时，必须在新里程碑的 SPEC 中显式修订。

## 1. 工作区布局

```
Cargo.toml                  # workspace 根，统一 [workspace.dependencies]
AGENTS.md                   # 本文件
.github/workflows/          # ci.yml（双平台校验）与 release.yml（v* 标签自动发布二进制）
crates/quench-tools/        # 路径沙箱 + Tool trait + 内置工具 + git worktree 隔离（零 GUI、零 quench-core）
crates/quench-core/         # Agent 状态机 + LLM 接入(含弹性重试) + JSONL SessionStore + SettingsStore + compaction + worktree facade（依赖 quench-tools，零 GUI）
crates/quench-cli/          # 终端测试壳（二进制，依赖 core + tools + anyhow）
crates/quench-ui/           # 桌面壳（唯一允许依赖 gpui-kit；经 TokioAgentBridge 与 quench-core 通信）
crates/quench-eval/         # 无头端到端评测运行器（二进制 + 库，依赖 core + tools）
evals/tasks/                # 10 道分级实战评测题与隐藏验收测试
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
- 日志统一 `tracing`；库内用 `tracing::debug!/warn!`，CLI 负责 subscriber 初始化（默认 `warn`）。
- 禁止 `unwrap()`/`expect()` 处理可恢复的用户输入或 IO；测试代码例外。

## 4. 安全与沙箱

- 一切文件系统访问都必须先经 `WorkspaceRoot::resolve_existing`（读）或
  `WorkspaceRoot::resolve_for_write`（写）校验；不得直接用裸 `Path` 读写磁盘。
- 沙箱校验基于 `dunce::canonicalize` 后的前缀比较：拒绝 `..` 逃逸、绝对越界路径、符号链接逃逸、
  含 NUL 的路径。新建路径必须向上找到最近的已存在祖先并 canonicalize 校验。
- `edit_file` / `write_file` 是两阶段协议：`prepare` 只生成 `DiffPreview` + `StagedWrite`，**绝不写盘**；
  `execute` 落盘前必须复核 `base_sha256`，发现外部篡改即拒绝（TOCTOU 防护）。
- API Key 严禁以明文写入任何 `tracing` 日志或错误信息；`ProviderProfile`、`AgentConfig` 的 `Debug` 实现及连接错误均必须经过 `mask_api_key` 脱敏，`FileSettingsStore` 在 Unix 下强制设置 `0o600` 权限。
- Git Worktree 合并（`merge_worktree_to_base`）仅允许合并 `quench/` 分支且必须在主工作区无未提交变更时执行；冲突时必须立刻执行 `git merge --abort` 恢复主工作区洁净状态。
- 上下文压缩（`compaction`）严禁切断 `assistant(tool_calls)` 与对应 `tool` 结果之间的配对边界，并持久化 `SessionRecord::Compacted` 检查点。
- 子进程必须 `kill_on_drop(true)`；超时或取消时终止整个进程树（Windows `taskkill /T /F`，
  Unix 进程组 `killpg`），并 `wait()` 回收，禁止留下僵尸/孤儿进程。

## 5. 平台适配

- Windows 命令统一走 PowerShell：`powershell.exe -NoProfile -NonInteractive -Command`，
  前置 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding;`
  以 UTF-8 输出；非 Windows 使用 `sh -c`。
- 子进程输出一律按字节读取后用 `String::from_utf8_lossy` 解码，禁止 `from_utf8().unwrap()`。
- `edit_file` 匹配时把 CRLF 归一化为 LF，落盘时恢复原文件的换行风格。

## 6. 并发与取消

- `AgentRuntime::run` 主循环必须持续消费 `UserCommand`；单轮 Turn 派发到后台任务，
  主循环用 `tokio::select!` 同时监听命令通道与 Turn 完成信号，绝不阻塞在 LLM 流、审批或工具执行上。
- 每个 Turn 持有独立 `CancellationToken`；收到 `CancelCurrentTurn` 后必须能中断 SSE 读取、
  审批挂起与子进程，并在 2 秒内发出 `TurnCancelled` 且状态回到 `Idle`。
- `AgentConfig::max_steps`（默认 20）限制单轮工具循环，超限优雅报错并回 `Idle`。

## 7. 事件与审批契约

- `AgentEvent` 中不存在独立的 `DiffPreview` 变体：Diff 只能通过 `ApprovalPending` 里的
  `ApprovalKind::Diff { preview }` 下发。
- 审批只有一条用户指令：`UserCommand::RespondApproval { call_id, decision }`。
- 事件通道 `mpsc::unbounded_channel` 保持无损有序；不要丢弃 `UsageUpdated`。

## 8. 测试纪律

- 每个 crate 完成后必须 `cargo check -p <crate>` 通过；最终 `cargo test --workspace` 全绿。
- 禁止通过删减断言、放宽边界或 mock 掉被测逻辑来“通过”测试；新增行为必须附带真实黑盒测试。
- 测试用临时目录（`tempfile`），不污染仓库；不得依赖网络。

## 9. 代码风格

- `cargo fmt` 格式化；`cargo clippy --workspace --all-targets` 无 error（warning 尽量清零）。
- 公开 API 必须有 doc comment；模块内聚，跨 crate 只暴露契约类型。

## 10. 版本管理规范

- 远程仓库：`https://github.com/clockclock1/Quench`（默认分支 `main`）。
- 每个里程碑或内聚改动在通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 与 `cargo test --workspace` 后及时提交。
- 提交信息遵循 Conventional Commits（`feat:`、`fix:`、`refactor:`、`test:`、`docs:`、`chore:`）。
- 严禁提交 API Key/密钥、`target/`、`.swarm/` 与临时 `evals/results/` 评测产物；保留 `.gitattributes` 对 CRLF 测试夹具的保护。
