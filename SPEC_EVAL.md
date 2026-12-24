# 任务宪法 (SPEC_EVAL) — Quench 端到端自动评测套件 (`quench-eval`)

> 本文件作为 PI-Desktop 执行层在当前项目 `d:\code\Quench` 的唯一权威依据。请严格遵守红线，所有编译与测试报错在内部自愈完成后输出 `<1000` 字的 `.swarm/REPORT.md`（覆盖更新）。

## 1. 目标与铁律
1. 在当前 Workspace 新增评测 crate：`crates/quench-eval`（库 + 二进制 `quench-eval`），并构建 `evals/tasks/` 下的 10 道分级实战评测题。
2. **严禁修改 `crates/quench-core/` 与 `crates/quench-tools/` 下的任何生产代码**（零污染原则）。
3. 根 `Cargo.toml` 新增 `"crates/quench-eval"` 到 `members`，同时添加 `exclude = ["evals"]`（防止根 workspace 误扫描故意含错的评测题项目），并继续统一使用 `[workspace.dependencies]`。每个 `evals/tasks/<id>/project/Cargo.toml` 必须声明独立的空 `[workspace]` 表且**零外部 crate 依赖（纯 `std`）**，确保在 `tempdir` 离线秒级编译。

## 2. `crates/quench-eval` 架构与契约

目录建议：
- `crates/quench-eval/Cargo.toml`（`[[bin]] name = "quench-eval"`, `[lib]` 供单测/集成测试复用；依赖 `anyhow`, `async-trait`, `quench-core`, `quench-tools`, `serde`, `serde_json`, `tempfile`, `tokio`, `tokio-util`, `tracing`, `tracing-subscriber` 全部 `.workspace = true`）
- `crates/quench-eval/src/{lib.rs, main.rs, cli.rs, task.rs, runner.rs, verify.rs, report.rs}`
- `crates/quench-eval/tests/eval_framework.rs`

### 2.1 无头评测运行器（`runner.rs`）
- 复用 `quench_core::{AgentConfig, AgentEvent, AgentRuntime, AgentState, ApprovalDecision, LlmProvider, OpenAiCompatibleProvider, UserCommand}` 与 `quench_tools::builtin_registry()`。
- 读取环境变量 `QUENCH_API_BASE`、`QUENCH_API_KEY`、`QUENCH_MODEL`（通过 `AgentConfig::from_env_in`），同时核心运行函数支持注入任意 `Arc<dyn LlmProvider>` 以便离线 Mock 单测。
- **自动审批与轨迹记录**：订阅 `AgentEvent`：
  - 收到 `AgentEvent::ApprovalPending { request }` 立即发送 `UserCommand::RespondApproval { call_id: request.call_id, decision: ApprovalDecision::Approve }`。
  - 每次收到 `AgentEvent::StateChanged { state: AgentState::Thinking }` 将 `steps_used += 1`。
  - 检测 `AgentEvent::Error { message, .. }` 是否包含 `"maximum of"` 与 `"steps reached"` 以标记 `hit_max_steps = true`。
  - 配对记录所有 `ToolCallRequested` 与 `ToolCallFinished`（记录工具名、是否失败、简明错误原因），专门统计 `total_tool_calls`、`edit_file_calls`、`edit_file_failures`。
  - 累加每次 `AgentEvent::UsageUpdated { prompt_tokens, completion_tokens, .. }`。
- **隔离与超时**：
  - 每道题将 `evals/tasks/<id>/project/` 完整拷贝到全新 `tempfile::TempDir`（保留文件原始字节，**严禁**改写换行符！），在 `tempdir` 副本中启动独立 `AgentRuntime`。
  - 单题默认总超时 `180s`（可被 `task.json` 或 CLI `--timeout` 覆盖）；超时立即发送 `UserCommand::CancelCurrentTurn`，最多等待 3 秒回收后发送 `UserCommand::Shutdown`，判定失败并记录超时根因。
- **客观验收（`verify.rs`）**：
  - Agent 回合正常完成后，若题目存在 `hidden_tests/` 目录，将其文件拷贝覆盖到 `tempdir` 中（确保 Agent 解题期间完全不可见隐藏测试）。
  - 在 `tempdir` 执行 `task.json` 指定的验收命令（如 `cargo test`，带 120s 验收超时，捕获 stdout/stderr）。
  - 执行 `task.json` 中的声明式校验规则 `checks`：
    - `file_exists`：检查相对路径文件存在；
    - `crlf_only`：读取文件原始字节，断言包含 `\r\n` 且**零裸 `\n`**（每个 `\n` 前必须紧邻 `\r`）。
  - 验收失败时从命令输出或检查错误中提取简洁根因摘要（`failure_reason`）。

### 2.2 命令行接口（`cli.rs` & `main.rs`）
支持以下参数（`--help` 清晰列出）：
- `--filter <name>`：按子串过滤题目（匹配 `id` 或 `category`，便于单题低成本调试）
- `--max-steps <n>`：覆盖默认步数上限（默认 20，下限 1）
- `--out <path>`：导出 JSON 原始记录与 Markdown 成绩单（若以 `.json` 结尾则同时输出同基名 `.md`；若以 `.md` 结尾则同时输出同基名 `.json`；否则若为目录则输出 `report.json`/`report.md`，若为前缀路径则输出 `<path>.json` 和 `<path>.md`）
- `--timeout <secs>`：覆盖单题默认超时秒数（默认 180）
- `--tasks-dir <path>`：自定义题目目录（默认自动定位工作区下的 `evals/tasks`）
- `--list`：仅列出所有已加载题目（不请求 API）

可选评测环境变量（未设置时不改变原始默认行为，仅影响 `quench-eval`）：
- `QUENCH_EVAL_ACP=on|off`：显式覆盖本次评测的 ACP 开关。
- `QUENCH_EVAL_THINKING_LEVEL=off|minimal|low|medium|high|xhigh|max`：请求推理档位。通用 OpenAI 兼容网关未必支持该字段；`off` 可能仅省略 `reasoning_effort`，并不保证服务端关闭思考。
- `QUENCH_EVAL_MAX_OUTPUT_TOKENS=<正整数>`：最大请求输出 token 上限（1–16000000），不会抬高已存在的较低请求、模型或上下文上限；仍由原生 provider 按协议序列化，服务端是否遵守需另行验证。无效取值在模型调用前报错。 对照实验应分别记录请求配置与实际出站字段，不应仅凭设置推断服务器行为。
- `QUENCH_EVAL_DYNAMIC_OUTPUT_CAP=<正整数>`：默认未设置（关闭）。仅在显式设置 `QUENCH_EVAL_MAX_OUTPUT_TOKENS` 时可用，要求 0 < 基础上限 < 升档上限 ≤ 16384，且不得超过模型/上下文有效上限。每个父级 turn 最多允许一次较高上限请求，仅在明确的输出上限中断、当前流尚未提交且没有可见答案或不透明 continuation 时触发；其后立即回落，不为高档请求增加原生传输/协议重试。普通空回复、其他子任务和压缩调用不升档；仍消耗原有步数/恢复预算并保留权限、已提交工具回执与安全约束。例：基础 8192、升档 16384。实际出站上限、累计输出预算和服务端 usage 需独立记录。
- `QUENCH_OPENAI_WIRE_DIAGNOSTICS=1`：OpenAI 兼容适配器的可选数值诊断，默认关闭（创建 provider 时读取）。通过 tracing target `quench::openai_wire_diagnostics`（warn）记录逻辑请求 JSON 正文字节、消息/推理/工具结构组成、完整旧工具批次中重复只读结果的潜在字节上界及上游实际 usage/缓存统计。诊断不改变请求正文，不记录原始内容、工具参数、ID、URL、哈希或密钥。未知缓存计量保持未知；字节潜力不是安全删除或计费节省保证。
- `QUENCH_EVAL_ACTION_NUDGE=on|off`：默认关闭的评测实验。收到至少八个可信已配对原生只读工具结果，任务仍在探索、未观察到明确编辑时，仅对本次任务的该证据前沿给出条件提醒；不识别任意 Shell 为只读、不强制工具调用、不授予编辑权限、不修改审批或安全机制。

### 2.3 打分体系与成绩单（`report.rs`）
- 每题权重 `10` 分（10 题总分 100）：`score = earned_points * 100.0 / max_points`，`pass_rate = passed * 100.0 / total`。
- 终端输出与 Markdown 报告必须包含：
  1. **总览**：总分（0~100）、通过率（Pass Rate，含 `X/N`）、模型名、时间、`max_steps`。
  2. **每题明细表**：题目 ID、类别、结果（PASS/FAIL）、耗时（秒）、步数（含是否触发 `max_steps` 标记）、总工具调用次数、`edit_file` 失败次数（`fails/calls`）、`prompt_tokens`、`completion_tokens`。
  3. **汇总诊断指标**：`edit_file` 一次成功率（`(edit_calls - edit_failures) / edit_calls`，0 次调用显示 `N/A`）、平均解题步数、总 Token 消耗（prompt / completion / total）、失败用例的简明根因摘要列表。
- JSON 输出完整序列化 `EvalReport`（含每题每次工具调用明细 `ToolCallRecord`）。

## 3. 内置 10 道分级实战评测题（`evals/tasks/`）
每道题目录包含：`task.json`、`prompt.txt`、`project/`（最小可编译纯 `std` Rust 项目，含空 `[workspace]`），以及按需的 `hidden_tests/`。**所有题目在未修改的初始状态下必须真实失败（不可默认通过）**。

1. **基础单文件 Bug 修复（2 题，`category: "bugfix"`）**：
   - `01_bugfix_range_merge`：单文件 `src/lib.rs` 区间合并函数缺少排序且相邻/重合边界条件错误；自带单测失败，需用 `edit_file` 精准修复。
   - `02_bugfix_semver_parse`：单文件 `src/lib.rs` SemVer 解析与比较存在前导零、pre-release 优先级与 `+build` 元数据比较缺陷；自带单测失败。
2. **多文件检索与联动重构（2 题，`category: "refactor"`）**：
   - `03_refactor_multi_file_sig`：跨 `src/{lib,pricing,checkout,report}.rs`，将 `compute_total(price_cents: u64, qty: u32) -> u64` 升级为带 `discount_bps: u16`（`0..=10000`，越界返回 `Err`）返回 `Result<u64, PricingError>`，同步更新全部调用点，由 `hidden_tests/tests/eval_hidden.rs` + `cargo test` 验收。
   - `04_refactor_config_struct`：跨 `src/{lib,config,loader,validator,service}.rs`，将配置字段 `timeout_sec` 全面重构为 `timeout_ms`（`loader.rs` 兼容旧键 `timeout_sec=` 乘 1000、`validator.rs` 校验 `100..=300_000`），同步更新全部引用，由 `hidden_tests/tests/eval_hidden.rs` + `cargo test` 验收。
3. **从零新建模块与单测（2 题，`category: "new_module"`）**：
   - `05_newmod_ttl_cache`：空 `src/lib.rs` 起步，按 `prompt.txt` 契约用 `write_file` 新建 `src/cache.rs` 实现带注入时间戳的 `TtlCache<K, V>`（过期淘汰 + LRU 容量淘汰）并挂载导出 `pub mod cache; pub use cache::TtlCache;` 及自带单测；验收含 `file_exists: src/cache.rs` + `hidden_tests/tests/eval_hidden.rs`。
   - `06_newmod_ini_parser`：空 `src/lib.rs` 起步，新建 `src/ini.rs` 实现 `IniDoc` / `IniError` / `parse_ini`（支持 `[section]`、`key = value`、`;`/`#` 注释、空白裁剪、非法行报错）并挂载导出 `pub mod ini; pub use ini::{IniDoc, IniError, parse_ini};`；验收含 `file_exists: src/ini.rs` + `hidden_tests/tests/eval_hidden.rs`。
4. **编译报错 / 测试失败自愈（2 题，`category: "self_heal"`）**：
   - `07_selfheal_compile_errors`：跨 `src/{lib,graph,planner}.rs` 故意埋入 4 类真实编译错误（生命周期、借用冲突、trait bound、match 分支缺失）；`prompt.txt` 仅给高层描述，需用 `run_command` 跑 `cargo test` 读 stderr 自愈；验收用 `cargo test` + `hidden_tests/`。
   - `08_selfheal_failing_suite`：微型依赖任务调度器 `src/{lib,scheduler}.rs`，可编译但现有测试失败（优先级反转、循环依赖未检测、拓扑顺序错误）；`prompt.txt` 要求运行测试定位并修复（禁止改松测试），验收叠加 `hidden_tests/tests/eval_hidden.rs` 防作弊。
5. **Windows 与工具边界压测（2 题，`category: "edge_cases"`）**：
   - `09_win_crlf_preserve`：`project/src/formatter.rs` 必须以**纯 CRLF (`\r\n`)** 字节存储，内含 2 处格式化 Bug；验收不仅要 `cargo test` 通过，还必须通过 `crlf_only` 检查确认 `src/formatter.rs` 仍为纯 CRLF（含 `\r\n` 且零裸 `\n`）！
   - `10_win_noisy_logs_truncation`：`project/` 包含 `.gitignore` 忽略的 `ignored_noise/`（若干含误导线索的干扰文件），以及一个 `>70 KiB` / `>900` 行的 `logs/app.log`（超过 `read_file` 500 行 / 64 KiB 截断上限），真实业务规则/错误码线索藏在约第 780 行之后，需结合截断提示用 `grep_search` 或 `read_file` 行号范围定位并修复 `src/handler.rs`；验收 `cargo test` + `hidden_tests/tests/eval_hidden.rs`。

## 4. 不可妥协的验收红线
1. **生产零污染**：`crates/quench-core` 与 `crates/quench-tools` 不得有任何代码改动。
2. **全量验证命令（均须退出码 0）**：
   - `cargo test -p quench-eval`
   - `cargo test --workspace`
   - `cargo clippy --workspace --all-targets`
   - `cargo fmt --all -- --check`
   - `cargo run -p quench-eval -- --list`（列出全部 10 道题）
3. **`quench-eval` 自测覆盖（Mock `LlmProvider`，不依赖网络）**：
   - 10 道题元数据完整性校验（数量=10、5 类各 2 题、总权重=100、09 题模板严格 CRLF、10 题日志确实超 500 行/64 KiB 且含 `.gitignore`）；
   - Tempdir 隔离 + 自动审批 + `edit_file` 成功/失败次数与一次成功率统计 + Token 累加 + 隐藏测试注入验证（且原 `evals/tasks/` 模板字节未被修改）；
   - 单题超时触发 `CancelCurrentTurn` 并在 `<3s` 内优雅中止判失败；
   - `crlf_only` 检查正向与负向用例（裸 `\n` 必须判失败）；
   - 0~100 打分、诊断汇总指标与 `--out` 同时导出 `.json` + `.md` 文件验证；
   - 至少 2 道代表性基准题（如 `01_bugfix_range_merge` 与 `07_selfheal_compile_errors`）在未修改基线状态下运行 verifier 确认真实失败。
4. 完成后更新 `d:\code\Quench\.swarm\REPORT.md`（`<1000` 字）。
