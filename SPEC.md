# 任务宪法 (SPEC) — Quench Milestone 1

> 本文件由顶层架构师与终审督战官撰写，作为 PI-Desktop 执行层（DeepSeek）的唯一权威依据。请严格按契约实现，每完成一个 crate 执行 `cargo check`，所有编译与测试报错请在内部自愈完成后再输出 `<1000` 字的 `.swarm/REPORT.md`（不强制拉子代理，由主代理按需自主决策）。

## 1. 目标
从零构建原生 Rust 桌面编程 Agent **Quench** 的 Milestone 1 最小可运行闭环：
1. 初始化 Rust 2024 edition Cargo Workspace（`resolver = "3"`，根 `Cargo.toml` 统一使用 `[workspace.dependencies]` 管理依赖）。
2. 在项目根目录生成 `AGENTS.md`，固化本任务的全部架构红线与开发约定。
3. 完成 `quench-tools`、`quench-core`、`quench-cli` 实现与 `quench-ui` 占位 crate。
4. 补全路径沙箱、两阶段 `edit_file`/`write_file` Diff 与落盘、`grep_search`、`run_command` 取消/超时以及 `quench-core` 状态机闭环测试，确保 `cargo test --workspace` 全部通过。

## 2. 目录结构与依赖红线（严格遵守）
单向依赖拓扑（严禁循环依赖）：
- `crates/quench-tools`（零 GUI 依赖、零 `quench-core` 依赖）：路径沙箱、`Tool` trait、内置工具集（`read_file`、`edit_file`、`write_file`、`grep_search`、`run_command`）
- `crates/quench-core`（依赖 `quench-tools`，零 GUI 依赖）：Agent 状态机、对话上下文、`LlmProvider` trait + OpenAI-compatible SSE 流式客户端、非阻塞命令调度与审批闸门
- `crates/quench-cli`（二进制，依赖 `quench-core` + `quench-tools` + `anyhow`）：极简终端测试壳，支持流式打印、ANSI 彩色 Diff 展示、交互式 `[y/n]` 审批、`Ctrl+C` 取消当前任务
- `crates/quench-ui`（占位库，零重依赖，Milestone 2 计划接入 GPUI + `gpui-component`）

模块文件规划：
- `Cargo.toml`、`AGENTS.md`
- `crates/quench-tools/src/{lib.rs, error.rs, sandbox.rs, tool.rs, registry.rs}` 与 `crates/quench-tools/src/builtin/{mod.rs, read_file.rs, edit_file.rs, write_file.rs, grep_search.rs, run_command.rs}`
- `crates/quench-core/src/{lib.rs, error.rs, config.rs, event.rs, conversation.rs, runtime.rs}` 与 `crates/quench-core/src/llm/{mod.rs, openai.rs}`
- `crates/quench-cli/src/{main.rs, render.rs}`
- `crates/quench-ui/src/lib.rs`

错误处理约束：库层（`quench-tools` / `quench-core`）统一使用 `thiserror`；应用层（`quench-cli`）使用 `anyhow`；日志统一使用 `tracing`。

## 3. 核心接口契约（不可擅改）

### 3.1 `quench-tools` 契约
1. **工作区路径沙箱 `WorkspaceRoot`**（`sandbox.rs`）：
   - 构造时规范化根目录（使用 `dunce::canonicalize` 消除 Windows `\\?\` 前缀差异）。
   - `resolve_existing(&self, path)`：拒绝 NUL/越界路径，canonicalize 后必须 `starts_with(canonical_root)`，严格防止 `../`、绝对越界路径和符号链接逃逸。
   - `resolve_for_write(&self, path)`：支持尚不存在的新文件/子目录；向上查找最近已存在祖先目录并 canonicalize 校验在根目录内，同时禁止剩余路径段包含 `..` / `RootDir` / `Prefix`。
2. **两阶段 `Tool` Trait**（`tool.rs`）：
   - `ToolSpec { name, description, parameters_schema: serde_json::Value }`
   - `OutputStream { Stdout, Stderr }`、`CommandOutputChunk { call_id, stream, text }`
   - `DiffPreview { display_path: String, unified_diff: String, additions: usize, deletions: usize, base_sha256: Option<String> }`（新建文件时 `base_sha256` 为 `None`，修改已有文件时为原内容 SHA-256）
   - `StagedWrite { target_path: PathBuf, new_content: String, base_sha256: Option<String>, create_parents: bool }`
   - `ToolPreparation`：
     - `Ready`（只读工具如 `read_file`、`grep_search`）
     - `NeedsExecutionApproval { summary: String, detail: Value }`（如 `run_command`）
     - `NeedsDiffApproval { preview: DiffPreview, staged: StagedWrite }`（`edit_file`、`write_file`，先预览再审批落盘）
   - `ToolContext { call_id: String, workspace: WorkspaceRoot, cancel: CancellationToken, output_tx: Option<mpsc::UnboundedSender<CommandOutputChunk>> }`
   - `ToolOutput { content: String, is_error: bool, metadata: Option<Value> }`
   - `#[async_trait] pub trait Tool: Send + Sync`：`fn spec(&self) -> ToolSpec;`、`async fn prepare(&self, input: &Value, ctx: &ToolContext) -> Result<ToolPreparation, ToolError>;`、`async fn execute(&self, input: Value, preparation: ToolPreparation, ctx: &ToolContext) -> Result<ToolOutput, ToolError>;`
3. **内置工具细则与 Windows 适配、截断保护**：
   - `read_file`：支持 `path` 及可选 `start_line` / `end_line`（1-based）；对返回给 LLM 的 `ToolOutput.content` 做最大字节数/行数保护（如默认上限 64 KiB / 500 行，超限时截断并明确附注 `[truncated ...]`）。
   - `edit_file`：精确搜索替换（`path`, `old_string`, `new_string`, 可选 `replace_all: bool` 默认 `false` 要求唯一匹配）；**Windows CRLF/LF 兼容**：匹配时统一按 LF 归一化匹配（避免模型传 `\n` 导致在 Windows `\r\n` 文件上失败），`similar` 生成 unified diff，**落盘时保留原文件原有换行符风格（CRLF 或 LF）**；`prepare` 严禁写盘，`execute` 落盘前必须二次校验 `base_sha256`（防审批期间文件被外部修改）。
   - `write_file`：支持新建文件或覆写已有文件（`path`, `content`）；经 `WorkspaceRoot::resolve_for_write` 校验；`prepare` 生成 unified diff（新建文件与空串对比）并返回 `NeedsDiffApproval`，严禁写盘；`execute` 校验冲突后必要时创建父目录并落盘。
   - `grep_search`：基于 `ignore::WalkBuilder` 遵守 `.gitignore` 过滤（`follow_links(false)`），所有搜索根路径经 `WorkspaceRoot` 校验；对命中条数与总字节数做上限截断保护（如默认 200 条 / 64 KiB）并附注截断说明。
   - `run_command`：
     - 工作目录经 `WorkspaceRoot::resolve_existing` 校验；默认超时（如 60s，可通过参数覆盖）。
     - **Windows 适配**：`#[cfg(windows)]` 显式通过 PowerShell（如 `powershell.exe -NoProfile -NonInteractive -Command` 且前置设置 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding;`）执行；`#[cfg(not(windows))]` 使用 `sh -c`；读取原始字节流并用 `String::from_utf8_lossy` 解码，保证中文与非 UTF-8 字节不崩溃。
     - **流式输出合并与截断**：通过 `ctx.output_tx` 按行或短时间窗（如 ~50ms / 4 KiB）合并发送 `CommandOutputChunk`；最终返回给 LLM 的 `ToolOutput.content` 做最大字节保护（如 64 KiB）并标明已截断。
     - **取消与防僵尸进程**：`kill_on_drop(true)`；超时或 `ctx.cancel.cancelled()` 时立即终止整个子进程树（Windows 使用 `taskkill /PID <pid> /T /F` + `child.kill()` + `child.wait().await`；Unix 使用进程组 `killpg` + `child.wait().await`），不留僵尸/孤儿进程。

### 3.2 `quench-core` 契约（已按全部 5 项微调定稿）
1. **事件与指令（无损有序 `mpsc`，去重、统一审批、含 Usage）**（`event.rs`）：
   - `TurnId = u64`
   - `AgentState { Idle, Thinking, AwaitingApproval, ExecutingTool, Cancelling }`
   - `ApprovalKind`：
     - `ToolExecution { tool_name: String, summary: String, arguments: Value }`
     - `Diff { tool_name: String, preview: DiffPreview }`
   - `ApprovalRequest { turn_id: TurnId, call_id: String, kind: ApprovalKind }`
   - `ApprovalDecision { Approve, Reject { reason: Option<String> } }`
   - `AgentEvent`（**严禁**保留单独的 `DiffPreview` 变体，Diff 仅由 `ApprovalPending` 携带）：
     - `StateChanged { state: AgentState }`
     - `TextDelta { turn_id: TurnId, delta: String }`
     - `ToolCallRequested { turn_id: TurnId, call_id: String, tool_name: String, arguments: Value }`
     - `ApprovalPending { request: ApprovalRequest }`
     - `CommandOutput { turn_id: TurnId, call_id: String, stream: OutputStream, chunk: String }`
     - `ToolCallFinished { turn_id: TurnId, call_id: String, tool_name: String, output: String, is_error: bool }`
     - `UsageUpdated { turn_id: TurnId, prompt_tokens: u32, completion_tokens: u32 }`
     - `TurnCompleted { turn_id: TurnId, final_text: String }`
     - `TurnCancelled { turn_id: TurnId }`
     - `Error { turn_id: Option<TurnId>, message: String }`
   - `UserCommand`（**合并为单一审批指令**）：
     - `SendMessage { content: String }`
     - `RespondApproval { call_id: String, decision: ApprovalDecision }`
     - `CancelCurrentTurn`
     - `Shutdown`
2. **零阻塞取消架构**（`runtime.rs`）：
   - `AgentRuntime` 主循环严禁在 Turn 执行、LLM 流式读取、审批等待或工具执行期间阻塞 `cmd_rx.recv()`！
   - 必须将单轮 Turn 派发到后台 tokio 任务（持有独立 `turn_cancel: CancellationToken` 和审批结果通道），主循环全程 `tokio::select!` 持续消费 `cmd_rx`，一旦收到 `UserCommand::CancelCurrentTurn` 立即调用 `turn_cancel.cancel()`，立即中断 HTTP SSE、审批挂起与子进程。
   - **防死循环**：`AgentConfig` 包含 `max_steps: usize`（默认 `20`）；单轮 Turn 工具循环超过 `max_steps` 时优雅终止并发出 `AgentEvent::Error`，恢复 `Idle`。
3. **LLM 接入与环境变量**（`config.rs`、`llm/`）：
   - 从环境变量读取 `QUENCH_API_BASE`、`QUENCH_API_KEY`、`QUENCH_MODEL`（兼容 OpenAI / DeepSeek / OpenRouter Chat Completions 流式格式，请求 `stream: true` 与 `stream_options: {"include_usage": true}`）。
   - `OpenAiCompatibleProvider` 使用 `reqwest`（`rustls-tls`，避免 Windows OpenSSL 依赖），支持增量拼装流式 `delta.content`、`delta.tool_calls`、透传 `usage` 到 `LlmStreamEvent::Usage` -> `AgentEvent::UsageUpdated`，并在请求发送和每个 SSE chunk 读取处接入 `CancellationToken`。

### 3.3 `quench-cli` 与 `quench-ui`
- `quench-cli`：提供最小可用交互式 CLI（支持 `--workspace` 或默认当前目录），读取上述 3 个环境变量，订阅 `AgentEvent` 实时输出流式文本、用 ANSI 色彩渲染 `ApprovalPending` 里的 `DiffPreview`、`[y/n]` 交互审批并发送 `UserCommand::RespondApproval`、展示 `CommandOutput` 与 `UsageUpdated`，支持 `Ctrl+C` 发送 `CancelCurrentTurn`。
- `quench-ui`：保留最小占位 crate，标注 Milestone 2 计划使用 GPUI + `gpui-component`，不引入 GUI 依赖。

## 4. 不可妥协的验收红线（严禁通过改松断言或伪造测试规避）
1. **分步与全量验证命令（均须退出码为 0）**：
   - 每完成一个 crate 运行 `cargo check -p <crate>`
   - 最终执行 `cargo test --workspace` 全部通过（0 failed）
   - `quench-core` 与 `quench-tools` 的 `Cargo.toml` 严禁出现任何 GUI crate 依赖
2. **必须包含并真实通过的黑盒单元/集成测试**：
   - **路径沙箱（`quench-tools`）**：合法相对/嵌套路径放行；`../` 逃逸拒绝；绝对越界路径拒绝；待新建文件越界路径拒绝；若系统允许创建符号链接则验证指向工作区外的符号链接被拒绝（无权限环境可优雅跳过符号链接创建并用非 symlink 用例保证强校验）。
   - **`edit_file`（`quench-tools`）**：
     - `prepare` 生成 `similar` unified diff 且磁盘原文件未被改动 → `execute` 后落盘成功；
     - **CRLF 兼容测试**：原文件为 `\r\n`，模型输入 `\n` 的 `old_string`/`new_string`，能够精确匹配并生成 diff，落盘后原文件仍保持 `\r\n`；
     - 0 处匹配与多处匹配（`replace_all=false`）返回明确错误；
     - TOCTOU 保护：在 `prepare` 与 `execute` 之间外部篡改文件，`execute` 必须拒绝覆盖并返回错误。
   - **`write_file`（`quench-tools`）**：新建嵌套目录文件经过 `prepare`（生成 diff 且不写盘）→ `execute` 后成功创建；越界路径被沙箱拒绝。
   - **`grep_search`（`quench-tools`）**：遵守 `.gitignore` 忽略指定文件/目录，并验证结果截断标记。
   - **`run_command`（`quench-tools`）**：正常输出与中文/非 UTF-8 容错；超时强制终止；取消令牌（`CancellationToken`）立即中止长耗时命令（如 sleep）并回收子进程。
   - **`quench-core` 状态机与 SSE 解析测试**（使用 Mock `LlmProvider`）：
     - 流式 `TextDelta` + `UsageUpdated` + `TurnCompleted` 闭环；
     - 工具调用 → `ApprovalPending`（含 `Diff`）→ 发送 `RespondApproval(Approve)` 成功落盘并完成二轮回复；发送 `RespondApproval(Reject)` 不落盘并将拒绝原因回传 LLM；
     - **零阻塞取消测试**：在审批挂起中以及在长耗时工具执行/阻塞 LLM 流中发送 `UserCommand::CancelCurrentTurn`，必须在短时间内（如 `< 2s`）收到 `TurnCancelled` 且状态回归 `Idle`；
     - **`max_steps` 防死循环测试**：Mock LLM 持续返回工具调用，超过 `max_steps` 后优雅报错终止并回归 `Idle`；
     - OpenAI SSE 解析器单元测试：验证分片 `tool_calls` 增量拼装、`usage` 提取与 `[DONE]` 处理。
   - **`quench-cli`**：至少包含 ANSI Diff 渲染单元测试且二进制 `cargo check -p quench-cli` 编译通过。
3. **交付物要求**：
   - 完成后将 `<1000` 字的精简交付报告写入 `d:\code\Quench\.swarm\REPORT.md`（列出创建的文件、验证命令及结果摘要、已知注意事项）。
