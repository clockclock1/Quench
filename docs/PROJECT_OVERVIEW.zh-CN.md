# Quench 项目全景说明（中文）

> 本文档面向想**快速吃透 Quench 内部实现**的读者：不重复 README 的安装步骤，而是逐个说明
> 系统提示词、工具契约、Agent 状态机、持久化格式、桌面端架构与多语言机制。
> 所有结论均以仓库当前代码为准（`v0.1.0` 之后的工作分支）。
>
> 配套文档：[README.zh-CN.md](../README.zh-CN.md)（功能与快速开始）、
> [AGENTS.md](../AGENTS.md)（架构红线）、[SPEC.md](../SPEC.md)（设计规格）、
> [CHANGELOG.md](../CHANGELOG.md)（版本变更）。

---

## 1. 这是什么

Quench 是一个用**原生 Rust** 从零构建的桌面编程 Agent（类似 Claude Code / Codex CLI 的形态），
由一个**与 GUI 完全解耦的 Agent 内核 + 路径沙箱工具集 + GPUI 原生桌面工作台**组成。
它不做"代码补全"，而是让模型**真的去读写文件、真的去跑命令、真的去看测试结果**，
并在每一次写盘与执行前把控制权交回给人类。

一句话概括架构立场：

> **内核里没有一行 GUI 代码，GUI 里没有一行业务逻辑。**

这条立场不是风格偏好，而是可测试性的前提：`WorkbenchState`（186 KB 的状态归约器）
是全纯 Rust，不依赖 GPUI，可以在普通 `cargo test` 里直接构造事件序列做断言。
桌面端目前有 **105 个单元测试**，其中绝大多数跑在这个归约器上，不需要开窗口。

---

## 2. 仓库结构与依赖拓扑

```
Quench/
├── Cargo.toml                     # workspace 根：统一版本 + [workspace.dependencies]
├── AGENTS.md                      # 架构红线（改动与本文件冲突时以 AGENTS.md 为准）
├── crates/
│   ├── quench-tools/              # 零 GUI、零 core：路径沙箱 + Tool trait + 内置工具 + worktree
│   ├── quench-core/               # 零 GUI：AgentRuntime + LLM 接入 + 会话持久化 + 设置 + 压缩
│   ├── quench-cli/                # 终端测试壳（二进制）
│   ├── quench-ui/                 # 桌面壳（唯一允许依赖 gpui-kit）
│   └── quench-eval/               # 无头端到端评测运行器
├── evals/tasks/                   # 10 道分级实战题 + 隐藏验收测试
└── docs/                          # 本文档
```

依赖必须严格单向无环，且 `quench-ui` **不允许**直接依赖 `quench-tools`：

```
quench-cli ──► quench-core ──► quench-tools
     └────────► quench-tools
quench-ui   ──► quench-core ──► quench-tools
quench-eval ──► quench-core ──► quench-tools
```

| Crate | 源码体量 | 定位 |
|---|---|---|
| `quench-tools` | ~76 KB | 安全边界。所有磁盘/进程操作**只能**从这里出去 |
| `quench-core` | ~170 KB | Agent 状态机、LLM 流式接入、持久化、压缩、设置 |
| `quench-ui` | ~600 KB | GPUI 工作台；体积大头是 `state.rs`(187 KB) 与 `i18n.rs`(95 KB) |
| `quench-cli` | ~22 KB | 最小可用终端壳，用于无头调试内核 |
| `quench-eval` | ~56 KB | 无头跑题、自动审批、打分、出报告 |

> 技术栈：Rust **edition 2024** / `resolver = "3"` / MSRV **1.85**。
> GUI 来自 `gpui-kit = "0.11.0"`（自带匹配版本的 `gpui`、`gpui-base`、`gpui-component` 与图标资源）。
> **严禁**单独引入 `gpui = "0.3.0"`，会造成同名类型冲突。

---

## 3. 系统提示词（核心）

系统提示词是整个 Agent 行为的"宪法"，定义在
[`crates/quench-core/src/config.rs`](../crates/quench-core/src/config.rs) 的 `DEFAULT_SYSTEM_PROMPT`。

### 3.1 默认提示词原文

```text
You are Quench, a careful terminal coding agent operating inside a sandboxed workspace.

Act, do not narrate. Use the built-in tools (`read_file`, `grep_search`, `edit_file`, `write_file`,
`run_command`) to inspect the repository, make the required changes and verify them.

Hard rules:
- Never end your turn right after announcing a plan (for example "I'll read the files first" or
"Next I will update the tests") without actually calling the tool you just announced.
- Every turn must either call tools or deliver the final answer. A message that only describes
future work is a failure.
- Keep calling tools until all requested edits are written to disk and the relevant tests or
commands have been run successfully.
- Read before you write, prefer small precise edits, and prefer `grep_search` over guessing paths.
- When the work is genuinely complete, reply with a short summary of what changed and how it was verified.
```

### 3.2 为什么这样写

提示词刻意**只解决一类失败模式：模型"只说不做"**。多数 Agent 的死循环不是能力不足，而是
模型用自然语言描述计划后就把回合交还给了用户。因此规则全部是**行为约束**而非任务说明：

| 条目 | 针对性失败模式 |
|---|---|
| `Act, do not narrate.` | 模型输出"I'll read the files first"然后结束回合 |
| `Never end your turn right after announcing a plan` | 计划与执行脱节（最致命的一条） |
| `Every turn must either call tools or deliver the final answer` | 给出了一个可判定的终止条件：工具调用 **或** 最终答复，二选一 |
| `Keep calling tools until … tests … have been run successfully` | 改完代码不验证就宣布完成 |
| `Read before you write` / `prefer grep_search over guessing paths` | 幻觉路径、误改错文件 |
| `reply with a short summary … how it was verified` | 交付物缺少可复核的验证证据 |

注意提示词里**刻意不写**工具参数格式、不写语言偏好、不写输出长度限制——
这些交给 API 层的 `tools` schema 与用户提问的语言自然处理。
实测模型（DeepSeek 系）会用提问语言作答，所以中文提问得到中文答复不依赖提示词。

### 3.3 模式增量：`effective_system_prompt()`

提示词不是静态的。`AgentConfig::effective_system_prompt()` 会按当前 `AgentMode`
在基线之后追加一段模式说明，然后再发往 LLM：

| `AgentMode` | 追加内容 | 副作用 |
|---|---|---|
| `Agent`（默认） | 无，直接用基线 | `effective_max_steps()` = `max_steps` |
| `Plan` | `[Plan Mode — Read-Only]` 段落：只允许 `read_file` / `grep_search`，禁止写盘与执行，产出分步实施计划 | 步数同上 |
| `Goal` | `[Goal Mode — Autonomous Execution]` 段落：端到端自主执行到目标完成并验证 | 步数**下限抬到 40** |

`Plan` 模式是**软约束**（靠提示词），真正的硬约束在工具层：计划模式下写盘与执行请求根本不会被下发。

### 3.4 提示词的生命周期

1. `Conversation::new(system_prompt)` 把提示词作为 `messages[0]`（`Role::System`）种入会话。
2. 切换模式或修改配置后，`runtime` 调用 `conversation.set_system_prompt(effective_system_prompt())`
   原地替换 `messages[0]`，**不重建历史**。
3. 重建会话（重启后从 JSONL 恢复）时，`bridge.rs` 用 `rebuild_conversation(base.system_prompt, records)`
   重新拼装——也就是说**系统提示词永远取当前配置，不取历史快照**，
   这样升级提示词对老会话即时生效。
4. `compaction` 永远不会丢弃或改写 `messages[0]`（`if messages.len() < 2 || messages[0].role != Role::System { return }`）。

这两段模式说明的原文（`\` 续行已展开）：


```text
[Plan Mode — Read-Only]
You are operating in read-only Plan mode. Use `read_file` and `grep_search` to inspect the
workspace and deliver a concrete, step-by-step implementation plan. Do not call `edit_file`,
`write_file`, or `run_command`.

[Goal Mode — Autonomous Execution]
Work autonomously end-to-end until the requested goal is implemented and verified with real
tests or checks.
```

### 3.5 如何覆盖

```rust
let config = AgentConfig::new("/path/to/repo")
    .with_system_prompt("你是一个严格的 Rust 代码审查员……")
    .with_agent_mode(AgentMode::Plan)
    .with_permission_mode(PermissionMode::AcceptEdits);
```

环境变量只覆盖连接信息，**不覆盖提示词**：

| 环境变量 | 作用 | 默认值 |
|---|---|---|
| `QUENCH_API_BASE` | Chat Completions 基地址 | `https://api.openai.com/v1` |
| `QUENCH_API_KEY` | API Key（空则请求前报错） | *(未设置)* |
| `QUENCH_MODEL` | 模型名 | `gpt-4o-mini` |

其余参数（`max_steps` 20 / `context_window_tokens` 128000 / `auto_compact_ratio` 0.80）
在 `settings.json` 里配置，桌面端可在设置面板可视化调整。

---

## 4. 内置工具与安全边界

全部工具在 [`crates/quench-tools/src/builtin/`](../crates/quench-tools/src/builtin/) 下，
由 `builtin_tools()` 注册进 `ToolRegistry`，共 5 个。

### 4.1 两阶段契约

`Tool` trait 的核心设计是**`prepare` 与 `execute` 彻底分离**：

```rust
async fn prepare(&self, ctx: &ToolContext, input: Value) -> Result<Prepared, ToolError>;
async fn execute(&self, ctx: &ToolContext, staged: StagedWrite) -> Result<ToolOutput, ToolError>;
```

- **`prepare` 只做校验 + 生成预览**：算好 `DiffPreview`（Unified Diff、增删行数）、
  把待写入内容放进 `StagedWrite`（含 `base_sha256`）。**这一阶段绝对不碰磁盘。**
- **`execute` 在人类批准后才落盘**，且落盘前**再算一次 SHA-256 与 `base_sha256` 比对**，
  不一致就整笔拒绝。

这层 `base_sha256` 复核是明确针对 **TOCTOU（time-of-check to time-of-use）**：
从模型生成 diff 到用户点"允许"之间可能隔了几十秒，
期间用户自己或外部工具可能改过同一个文件。此时静默覆盖是最危险的，
Quench 选择**拒绝并让模型重新读取**。

### 4.2 五个工具

| 工具 | 审批策略 | 限制与特性 |
|---|---|---|
| `read_file` | 直接执行（只读） | 1-based 行号区间 `start_line`/`end_line`；上限 **500 行 / 64 KiB**，超限截断并附注 |
| `grep_search` | 直接执行（只读） | `ignore::WalkBuilder` 遵守 `.gitignore`、`follow_links(false)`；上限 **200 条 / 64 KiB** |
| `edit_file` | `NeedsDiffApproval` | 精确搜索替换（可 `replace_all`）；匹配前 **CRLF→LF 归一化**，落盘恢复原文件换行风格；SHA-256 TOCTOU 防护 |
| `write_file` | `NeedsDiffApproval` | 新建（自动建父目录）或整体覆写；审批前展示 Unified Diff |
| `run_command` | `NeedsExecutionApproval` | Windows 走 UTF-8 PowerShell，Unix 走 `sh -c`；**50 ms / 4 KiB** 合并流式输出；默认 60 s 超时；超时/取消**杀掉整棵进程树** |

### 4.3 路径沙箱

一切文件访问必须先过 `WorkspaceRoot::resolve_existing`（读）或
`WorkspaceRoot::resolve_for_write`（写），**不允许裸 `Path` 直接读写磁盘**。
校验在 `dunce::canonicalize` 之后做前缀比较，拒绝：

- `..` 目录穿越
- 绝对路径越界（指向工作区之外）
- **符号链接逃逸**（canonicalize 后的真实路径也在工作区内才放行）
- 含 NUL 字节的路径
- 新建文件的路径：向上找到**最近的已存在祖先**再 canonicalize 校验，防止"父目录是软链"绕过

### 4.4 子进程纪律

- 子进程一律 `kill_on_drop(true)`。
- 超时或取消：Windows `taskkill /T /F`，Unix `killpg`（杀**整个进程组**），随后 `wait()` 回收。
- **绝不留下僵尸/孤儿进程**——这条在 `cargo test` 这类会自己 fork 的命令上尤其关键。

### 4.5 Windows 退出码陷阱（已修复的真实缺陷）

这是开发期实测踩出来的坑，值得单独记录：
PowerShell 的 `-Command` 包装层会把自己的 `ErrorRecord` 状态映射成进程退出码。
后果是**测试全部通过、但在 stderr 打印了 warning 的命令（如 `cargo test 2>&1`）会被报告为失败**。

修复方式是在包装命令末尾追加：

```rust
const EXIT_CODE_EPILOGUE: &str =
    "; if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE } elseif ($?) { exit 0 } else { exit 1 }";
```

即**优先透传原生命令的 `$LASTEXITCODE`**，只在没有原生命令时才用 PowerShell 自己的成败状态。
配套加了 3 个回归测试（`epilogue_reports_the_native_exit_code`、
`a_passing_command_that_writes_stderr_is_not_a_failure`、`a_failing_command_still_reports_its_own_exit_code`），
防止以后又被改回去。

---

## 5. Agent 运行时

代码在 [`crates/quench-core/src/runtime.rs`](../crates/quench-core/src/runtime.rs)（47 KB）。

### 5.1 状态机

```rust
pub enum AgentState { Idle, Thinking, AwaitingApproval, ExecutingTool, Cancelling }
```

任何时刻 `AgentEvent::StateChanged` 都会把新状态广播给前端，侧边栏的状态指示点、
顶栏指示灯、输入框的忙碌态全部订阅这一个事件。

### 5.2 命令 / 事件双通道

```
      UserCommand  ──►  AgentRuntime::run  ──►  AgentEvent
  (前端 → 内核，mpsc)      (tokio::select!)     (内核 → 前端，mpsc::unbounded)
```

`UserCommand` 共 6 种：`SendMessage`、`RespondApproval`、`CancelCurrentTurn`、
`CompactConversation`、`UpdateConfig`、`Shutdown`。

`AgentEvent` 共 11 种：`StateChanged`、`TextDelta`、`ToolCallRequested`、`ApprovalPending`、
`CommandOutput`、`ToolCallFinished`、`UsageUpdated`、`TurnCompleted`、`TurnCancelled`、
`Error`、`Retrying`、`ContextCompacted`。

两条通道都是**无损有序**的：事件用 `mpsc::unbounded_channel`，
连 `UsageUpdated` 这种"高频低价值"事件也不丢弃（丢它会让顶栏 token 计数漂移）。

### 5.3 单轮循环（非阻塞的关键）

`AgentRuntime::run` 的主循环**绝不阻塞**在任何一次 LLM 调用、审批等待或工具执行上：

1. 主循环 `tokio::select!` 同时等待**命令通道**和**当前 Turn 的完成信号**。
2. 收到 `SendMessage` 后，把整轮 Turn 派发到后台任务，主循环立刻回到 select 等待。
3. 因此 Turn 运行期间用户依然可以：发 `CancelCurrentTurn`、改配置、压缩上下文。

### 5.4 取消语义

- 每轮 Turn 持有一个独立的 `CancellationToken`。
- 收到 `CancelCurrentTurn` 后必须能在 **2 秒内**发出 `TurnCancelled` 且状态回到 `Idle`。
- 取消要同时打断三处：**SSE 读取**、**审批挂起**、**正在跑的子进程**（连带整棵进程树）。

### 5.5 步数预算

`AgentConfig::max_steps`（默认 20）限制单轮内的工具循环次数。超限时**优雅报错并回 `Idle`**，
不是 panic 也不是死循环。`Goal` 模式把下限抬到 40。

### 5.6 LLM 接入：`OpenAiCompatibleProvider`

- 走标准 Chat Completions + SSE 流。
- 支持增量 `tool_calls`（分片到达的 JSON 参数会拼接后解析）。
- 支持 `delta.reasoning_content`（思考模型，如 DeepSeek-R1 系）——
  只做展示，不进对话历史。
- **空响应自动重试**：思考模型在小 `max_tokens` 下常见 `content` 为空但 `reasoning_content` 有值，
  直接当失败处理会误报。
- **弹性重试**：连接/响应头阶段对 `408` / `429` / `5xx` 与网络瞬断做
  **指数退避 + 随机抖动**，优先尊重服务端的 `Retry-After`；
  退避期间前端显示可点击中断的提示条。

### 5.7 上下文压缩

`compaction.rs` 做两件事：

1. **实时估算占用**，顶栏显示 `ctx XX%`。超过 `auto_compact_ratio`（默认 80%）自动触发，
   也可手动点 **Compact** 或输入 `/compact`。
2. 把较早的历史摘要成一条消息，并把 `SessionRecord::Compacted` 检查点**增量追加**进 JSONL。

一条硬红线：**严禁切断 `assistant(tool_calls)` 与对应 `tool` 结果的配对边界**。
OpenAI 兼容接口要求这两者严格成对出现，切断了整个请求会 400。

---

## 6. 人工审批模型

### 6.1 两级策略正交

`AgentMode`（做什么）× `PermissionMode`（谁能放行）：

| `PermissionMode` | `edit_file` / `write_file` | `run_command` |
|---|---|---|
| `Ask`（默认） | 弹 Diff 审批 | 弹命令审批 |
| `AcceptEdits` | 自动放行 | 弹审批 |
| `Auto` | 自动放行 | 自动放行 |

`AgentMode::Plan` 覆盖一切：写与执行根本不会派发。

### 6.2 审批只有一条用户指令

`UserCommand::RespondApproval { call_id, decision }`。
`ApprovalDecision` 只有 `Approve` 和 `Reject { reason }` 两种。
拒绝时可以填理由，理由会作为 `tool` 结果回灌给模型——这是让模型"自己纠错"的关键，
比单纯拒绝有效得多。

### 6.3 事件契约的一条硬规定

> **`AgentEvent` 中不存在独立的 `DiffPreview` 变体。**

Diff 只能通过 `ApprovalPending` 里的 `ApprovalKind::Diff { preview }` 下发。
这样"看到 diff"与"需要你决定"在契约上就是同一件事，不可能出现
"显示了 diff 但没等人批准就写盘"的时序漏洞。

### 6.4 密钥脱敏

- `AgentConfig` / `ProviderProfile` 的 `Debug` 实现走 `mask_api_key`，日志里永远看不到明文 Key。
- 连接错误信息同样脱敏。
- `FileSettingsStore` 在 Unix 下强制 `0o600`。

---

## 7. 持久化

### 7.1 目录布局

```
%LOCALAPPDATA%\quench\Quench\data\          (Windows)
~/.local/share/quench/Quench/data/          (Linux)
    ├── settings.json          # 多 Provider 配置 + 语言 + 主题 + 编辑器命令
    ├── index.json             # 会话索引（标题、时间、token 累计、worktree 路径）
    └── sessions\
        ├── s-mxkcbunn0.jsonl
        └── s-mxkdju9r2.jsonl
```

### 7.2 为什么是 JSONL 而不是 SQLite

- 单会话一个 `.jsonl`**追加日志**，天然抗"写到一半断电"。
- `index.json` 用**原子写**（写临时文件 + rename）保证索引不会半截损坏。
- 零 C 编译依赖——SQLite 会拖进 `libsqlite3-sys`，破坏"纯 Rust 一键 `cargo build`"。

### 7.3 记录类型

| `SessionRecord` | 内容 |
|---|---|
| `Message` | 用户 / 助手消息 |
| `ToolCall` | 工具调用请求 |
| `ToolCallFinished` | 工具结果（**含完整 stdout/stderr**） |
| `ApprovalResolved` | 审批结论（批准 / 拒绝 + 理由） |
| `UsageUpdated` | token 用量累计 |
| `Compacted` | 压缩检查点 |

> ⚠️ **`CommandOutput` 不落盘**。命令的流式输出只在内存里给 UI 实时显示，
> 重启后由 `ToolCallFinished.output` 兜底。这个设计选择曾导致一个真实缺陷（见 §11.3）。

重启后可以完整恢复：会话列表、每个会话的 `Conversation` 上下文、UI 时间线、累计 token。

---

## 8. Git Worktree 并发隔离

这是 Quench 相对普通 Agent 最有意思的一层：**让每个任务在一个独立的工作目录里跑，
做完再由人类决定是否合回去**。

```
主工作区  D:\repo                    (main)
   ├── worktree  D:\.quench-worktrees\repo\s-mxkdju9r2   (branch: quench/s-mxkdju9r2)
   └── worktree  D:\.quench-worktrees\repo\s-mxkcbunn0   (branch: quench/s-mxkcbunn0)
```

### 8.1 创建

- 只对 Git 仓库启用；非 Git 目录优雅禁用该选项。
- 分支名固定 `quench/<session-id>`，worktree 路径 `D:\.quench-worktrees\<repo-dir>\<session-id>`。
- **必须基于 `active_workspace_path()`（当前会话的工作区）创建，而不是 `primary_workspace`（启动目录）。**
  （这是一条真实缺陷修复，见 §11.1。）

### 8.2 合并回主分支的硬条件

`merge_worktree_to_base` 有三道闸：

1. **只允许合并 `quench/` 前缀的分支**（防止误删/误改用户分支）。
2. **主工作区必须无未提交变更**——否则拒绝，并回报具体是哪个文件（`WorktreeMergeMainDirty`）。
   源 worktree 有未提交变更时同样拒绝（`WorktreeMergeSourceDirty`）。
3. 合并冲突时**立刻执行 `git merge --abort`**，把主工作区恢复到洁净状态，
   然后返回冲突文件列表。

第 3 条尤其重要：留下一个半冲突的 main 分支，用户下次打开编辑器就是灾难。
失败必须是**原子的**。

### 8.3 两种合并策略

| 策略 | 行为 |
|---|---|
| **Squash** | 把 worktree 上的所有提交压成一次提交，历史更干净 |
| **Merge Commit** | 保留完整提交历史，生成 `merge worktree quench/<id> into main` |

可选"合并前自动提交"（把 worktree 上的未提交变更先 checkpointer 掉）
和"合并成功后自动清理"（删 worktree + 删分支）。
自动提交的 commit message 与合并提交**必须不同**，否则历史里会出现两条一模一样的提交
（这也是个修过的真实缺陷，见 §11.2）。

### 8.4 桌面端呈现

右侧工作台抽屉两个页签：

- **`分支隔离`**：`quench/<id> → main`、`N 个文件 · +X −Y`、逐文件 diff、合并策略选择、
  提交说明输入框、`合并前自动提交` / `合并成功后自动清理` 开关、`复制 Git 命令` 兜底。
- **`文件`**：工作区文件列表，可一键 `Open in Editor`。

抽屉的 diff 需要有**显式失败态**（`WorktreeDiffFailed` + `fmt_diff_failed`），
否则请求失败会永远卡在"正在加载变更…"。

---

## 9. 桌面端（`quench-ui`）

### 9.1 线程模型

```
┌─────────────────────────────────────────────┐
│ GPUI 主线程（渲染）                          │
│   QuenchApp::render ──► 纯数据，绝不阻塞      │
└──────────────┬──────────────────────────────┘
               │ BridgeCommand (mpsc)
               │ BridgeEvent   (mpsc)
┌──────────────▼──────────────────────────────┐
│ quench-tokio-runtime 独立 OS 线程            │
│   多会话 AgentRuntime 实例并发存活            │
│   FileSessionStore 持久化 / worktree 操作     │
└─────────────────────────────────────────────┘
```

- 后台 Tokio Runtime 跑在**独立 OS 线程**，统一托管**多个并发活跃会话**的 `AgentRuntime`。
- 切换会话**不中断**后台任务。
- GPUI 主线程**严禁**：调 LLM、读写工作区、持久化、启动外部编辑器、执行 Shell/`git`。

> 额外一条实用注意：`main.rs` 把整个 `run_workbench()` 跑在一个
> **32 MB 栈的专用线程**（`quench-ui-main`）上。GPUI 的深层组合式渲染在默认栈上会栈溢出。

### 9.2 桥接契约

`BridgeCommand`（19 种）：`LoadSessions`、`CreateSession`、`OpenSession`、`SendAgentCommand`、
`RenameSession`、`DeleteSession`、`ProbeWorkspaceGit`、`QueryWorktreeDiff`、`LoadSettings`、
`SaveSettings`、`TestConnection`、`MergeWorktree`、`CompactSession`、`UpdateSessionModes`、
`ListWorkspaceFiles`、`OpenInEditor`、`Shutdown` 等。

`BridgeEvent`（20 种）：会话增删改、`WorkspaceGitStatus`、`WorktreeDiffLoaded`/`Failed`、
设置读写、`ConnectionTestFinished`、四种合并结果（`WorktreeMerged` / `MergeMainDirty` /
`MergeSourceDirty` / `MergeConflict`）、`Agent`（转发内核 `AgentEvent`）、`Error` 等。

### 9.3 视图清单

| 视图 | 职责 |
|---|---|
| `top_bar` | 工作区切换、模型名、运行状态灯、token 占用、worktree 分支徽章 |
| `sidebar` | 会话列表：状态指示点、worktree 徽章、内联重命名、删除确认、过滤框 |
| `timeline` | 虚拟化对话流（`MessageScroller`）、可划选 Markdown、可折叠工具卡片、流式吸底 |
| `approval` | 红绿高亮 Unified Diff 审批区、命令审批、拒绝理由输入 |
| `composer` | 多行输入、`/` 与 `@` 补全弹层、模式选择、附件、队列提示、重试提示条 |
| `settings` | 四个页签：模型接口 / 外观与语言 / 编辑器 / 快捷键 |
| `search_modal` | `Ctrl+K` 命令与搜索面板 |
| `context_popover` | 上下文占用详情、手动压缩入口 |
| `worktree_drawer` | 分支隔离 / 文件 两个页签 |

### 9.4 输入框（composer）的细节

输入框是交互复杂度最高的组件，几个值得记录的实现决定：

- **`Enter` 发送 / `Shift+Enter` 换行**，且对**中文输入法（IME）组合态**做了保护：
  组词选词时的 `Enter` 绝不触发发送。
- **`/` 补全**：8 个内置命令 `/compact` `/new` `/worktree` `/drawer` `/export` `/theme` `/settings` `/clear`，
  `↑`/`↓` 移动高亮、`Tab`/`Enter` 接受、`Esc` 关闭并保留草稿。
- **`@` 补全**：工作区文件提及，支持 `@"带 空格 的路径"` 引号语法。
- **占位符轮播**：3 条提示每 4000 ms 轮换，向用户持续暴露能力边界。
- **`Esc` 关闭一切浮层**：`on_escape_action` 必须覆盖所有可关闭的浮层——
  这是修过的真实缺陷（权限菜单当时不响应 `Esc`）。
- **忙碌时可排队**：不打断当前轮，把提示排进队列；轮次结束（busy→idle）自动排空。
  队列项支持"立即发送 / 上移 / 编辑 / 删除"。
- **响应式工具栏**：`gpui-component` 的 `Button` **不能收缩**，
  所以宽度不足时必须隐藏子元素而不是靠布局压缩。
  阈值 `COMPOSER_COMPACT_WIDTH = 900.0`，依据是**对话列宽**而非窗口宽；
  紧凑态下**保留模型名、丢掉工作区名**。

### 9.5 工具卡片

- **控制台输出块**不用 `TextView::markdown`，而是原生可滚动 `div`（`max_h = 260px`）：
  Markdown 渲染器在限高容器里会裁掉内容。
- 内容选择提取成纯函数 `console_text(command_output, output)`：
  **实时流优先，回放的会话回落到 `ToolCallFinished.output`**。这个纯函数可以脱离 GPUI 单测。
- 抽屉最大高度 `TOOL_DRAWER_MAX_HEIGHT = 420px`，让「参数」和「控制台输出」两块都能先读完再滚动。

---

## 10. 多语言（i18n）

### 10.1 支持范围

5 种语言：`English` / `简体中文` / `繁體中文` / `日本語` / `한국어`。
**默认 `Auto`，从宿主 OS 语言自动解析。**

### 10.2 自动检测

- **Windows**：直接 FFI 调 `kernel32!GetUserDefaultLocaleName`（UTF-16 缓冲，无第三方依赖）。
- **Unix**：依次读 `LC_ALL`、`LC_MESSAGES`、`LANG`，跳过 `C` / `POSIX`。
- 兜底 `English`。

`resolve_locale()` 能吃各种格式：`zh-CN`、`zh_TW.UTF-8`、`ja-JP`、`zh-Hant`…
其中 `zh-TW` / `zh-HK` / `zh-MO` / `zh-Hant` 归到繁体，其余 `zh-*` 归到简体。

### 10.3 编译期穷尽检查

语言目录是 `TextKey` 枚举 + `match`，**199 个 TextKey × 5 语言**。
因为是 `match`，漏翻一个 key 会**编译失败**——不存在"运行时回退到英文"的静默降级。
另有 `ALL_TEXT_KEYS` 常量 + 测试 `every_text_key_is_localized_in_every_locale` 守住死键。

### 10.4 约定

- 所有本地化视图的 `render` **第一个参数是 `locale: Locale`**。
- 带参数的字符串用 `fmt_*` 辅助函数（如 `fmt_run_command_summary(locale, command, cwd)`、
  `fmt_diff_summary`、`fmt_source_dirty`、`fmt_turn_cancelled`），**不拼接**。
- **提示性文案在事件发生的时刻本地化，而不是渲染时刻**——所以 `AppState` 自带一个 `locale` 字段。
- **持久化的占位标题在渲染时本地化**（`i18n::session_title`），
  否则一个英文系统创建的 `New Session` 会在中文界面里一直漏出来。
- **工具层的 `summary` 保持英文**（它是内核数据），UI 在渲染时用 `tool_verb_and_target()` 重建。
- 语言偏好**立刻持久化**（克隆 `settings` → `BridgeCommand::SaveSettings`），切换即时生效。

---

## 11. 开发期修复的真实缺陷（可作为设计注脚）

这些都是在**真实运行、真实模型、真实文件系统**上跑出来的，不是 code review 的推测结论。

### 11.1 worktree 建到了错误的目录

`create_worktree` 原先把 `primary_workspace`（启动目录）当基线，
导致 `/worktree` 命令在 Quench 自己的仓库里建 worktree。
改成 `active_workspace_path()`（当前打开会话的工作区），3 处调用点全改，
并加回归测试 `active_workspace_path_prefers_the_open_session_over_the_launch_dir`。

### 11.2 worktree 自动提交复用了合并提交的 message

"合并前自动提交"生成的 commit subject 与随后的合并 commit **完全相同**，历史里出现两条一样的提交。
改为 `{commit_message} (worktree checkpoint)`。

### 11.3 展开的命令卡片"控制台输出"永远空白

根因有两层：
(a) UI 只读**流式**的 `CommandOutput` 事件，而**回放的会话根本没有这类事件**（JSONL 不存它）；
(b) `TextView::markdown` 在限高抽屉里裁剪内容。
修复即 §9.5 的 `console_text()` 回落 + 原生滚动 `div`。

### 11.4 Windows 下 `cargo test 2>&1` 被误报为失败

见 §4.5。

### 11.5 一个不响应 `Esc` 的浮层

输入框的权限选择菜单当时不在 `on_escape_action` 的覆盖范围内。
现在约定：**任何 `Esc` 应可关闭的浮层都必须挂进 `on_escape_action`**。

### 11.6 侧边栏漏出英文 `New Session`

默认会话标题是持久化的字符串，一开始在渲染时直接原样显示。
改为渲染时过 `i18n::session_title(locale, title)`，搜索面板（`Ctrl+K`）同样处理。

### 11.7 抽屉永久卡在「正在加载变更…」

`QueryWorktreeDiff` 失败时没有终止态。新增 `BridgeEvent::WorktreeDiffFailed`
与 `worktree_diff_error` 状态字段，失败时显示可读错误而不是无限等待。

### 11.8 合并成功后抽屉不刷新

合并事件发出后 diff 没有被重新查询。抽出
`worktree_event_invalidates_diff` 判断，在 `SessionCreated` / `SessionOpened` /
一次成功后写文件工具 / 任何合并结果事件后重新下发查询。

### 11.9 新建对话继承了 worktree 目录

`新建对话` 用了当前会话（可能是 worktree）的路径。
改为 `active_base_workspace_path()`——新会话永远从**仓库根**开始。
同批还加了 `resolve_session_workspace`：工作区目录不存在时**替换**而不是原样塞给内核。

---

## 12. 测试与门禁

### 12.1 三道门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

当前状态（全绿）：

| 检查 | 结果 |
|---|---|
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets` | 0 error / 0 warning |
| `cargo test --workspace` | 全绿（`quench-ui` lib **105**，`quench-tools` lib **18**） |

### 12.2 测试纪律（AGENTS.md 硬规定）

- 每个 crate 完成后必须 `cargo check -p <crate>` 通过。
- **禁止**通过删断言、放宽边界或 mock 掉被测逻辑来"通过"测试。
- 新增行为**必须**附带真实黑盒测试。
- 测试用 `tempfile::tempdir()`，不污染仓库，**不依赖网络**。

### 12.3 端到端评测

`quench-eval` 提供 **10 道纯 `std` Rust 分级题**（每题 10 分，共 100 分），
覆盖 `bugfix` / `refactor` / `new_module` / `self_heal` / `edge_cases` 五类能力，
在独立 `tempdir` 中运行、自动审批、注入隐藏验收测试、输出 JSON + Markdown 成绩单。

```bash
cargo run -p quench-eval -- --list
cargo run -p quench-eval -- --max-steps 20 --timeout 180 --out evals/results/full-run
```

---

## 13. 关键常量速查

| 常量 | 值 | 位置 |
|---|---|---|
| `DEFAULT_MODEL` | `gpt-4o-mini` | `quench-core::config` |
| `DEFAULT_MAX_STEPS` | `20` | `quench-core::config` |
| `DEFAULT_CONTEXT_WINDOW_TOKENS` | `128_000` | `quench-core::config` |
| `DEFAULT_AUTO_COMPACT_RATIO` | `0.80` | `quench-core::config` |
| `MAX_RENDERED_OUTPUT_CHARS` | `16 * 1024` | `quench-ui::views::timeline` |
| `TOOL_DRAWER_MAX_HEIGHT` | `420.0` | `quench-ui::theme` |
| `TOOL_CONSOLE_MAX_HEIGHT` | `260.0` | `quench-ui::theme` |
| `SIDEBAR_WIDTH` / `DRAWER_WIDTH` | `248.0` / `360.0` | `quench-ui::theme` |
| `COMPOSER_COMPACT_WIDTH` | `900.0` | `quench-ui::app` |
| `PLACEHOLDER_ROTATE_INTERVAL` | `4000 ms` | `quench-ui::app` |
| `MENTION_ROWS` | `12` | `quench-ui::state` |
| 工作台线程栈 | `32 MB` | `quench-ui::main` |
| `run_command` 超时 | `60 s` | `quench-tools::builtin::run_command` |
| `read_file` 上限 | `500 行 / 64 KiB` | `quench-tools::builtin::read_file` |
| `grep_search` 上限 | `200 条 / 64 KiB` | `quench-tools::builtin::grep_search` |

---

## 14. 已知边界与后续方向

**当前边界**

- 工具集固定 5 个，**没有** `list_dir` / `web_fetch` / MCP 客户端。
- 只有 OpenAI 兼容的 Chat Completions 协议，无 Anthropic / Responses API 适配。
- i18n 覆盖 5 种语言；`de` / `es` / `fr` / `pt-BR` / `tr` 尚未补齐。
- 被拒绝的工具卡片显示的耗时包含审批等待时间（数据准确，但不是"执行耗时"）。
- worktree 会话的输入框工作区标签显示的是 worktree 目录名（`s-xxxx`）而非仓库名。

**后续方向**

- 补齐更多语言。
- 引入 MCP 客户端以扩展工具面。
- 把评测套件接进 CI，做真实的回归门禁。

---

## 15. 延伸阅读

- [README.zh-CN.md](../README.zh-CN.md) — 功能一览与快速开始
- [AGENTS.md](../AGENTS.md) — 架构红线（**改代码前必读**）
- [SPEC.md](../SPEC.md) — 逐里程碑设计规格
- [SPEC_EVAL.md](../SPEC_EVAL.md) — 评测套件规格
- [CHANGELOG.md](../CHANGELOG.md) — 版本变更
