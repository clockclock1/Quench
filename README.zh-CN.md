<div align="center">

# Quench

**基于原生 Rust 构建的桌面编程 Agent —— 彻底解耦、路径沙箱、人工审批、会话持久化与 Git Worktree 并发隔离。**

[![Release](https://img.shields.io/github/v/release/clockclock1/Quench?include_prereleases)](https://github.com/clockclock1/Quench/releases)
[![CI](https://github.com/clockclock1/Quench/actions/workflows/ci.yml/badge.svg)](https://github.com/clockclock1/Quench/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20%7C%201.85%2B-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-lightgrey.svg)](#快速开始)

[English](README.md) · 简体中文

[核心特性](#核心特性) · [架构设计](#架构设计) · [快速开始](#快速开始) · [内置工具](#内置工具) · [端到端评测套件](#端到端评测套件) · [路线图](#路线图)

</div>

---

Quench 是一个采用原生 Rust 打造的桌面编程 Agent，在架构上严格隔离内核状态机、沙箱工具集与前端界面。**Milestone 1–4（`v0.1.0`）** 已完整交付异步非阻塞内核与 JSONL 会话持久化、应用内多 Provider 设置与 Key 脱敏、SSE 请求弹性重试与上下文自动/手动压缩、五类安全加固工具与 Git Worktree 并发隔离/安全合并、交互式终端测试壳（`quench-cli`）、基于 **GPUI + `gpui-component`** 的多会话并发原生桌面工作台（`quench-ui`）、10 题自动评测套件（`quench-eval`）以及标签触发的双平台发布流水线。

---

## 核心特性

- **零 GUI 彻底解耦**：`quench-core` 与 `quench-tools` 严禁引入任何 GUI 依赖，与前端（`quench-cli`、`quench-ui`）完全通过无损有序的异步通道通信，全量状态归约逻辑收口在无 GPUI 依赖的纯 Rust `WorkbenchState` / `AppState` 中可独立单测。
- **原生 GPUI 多会话桌面工作台（`quench-ui`）**：支持可折叠左侧会话栏（`Running` / `AwaitingApproval` / `Idle` / `Error` 状态指示点、Worktree 分支徽章、内联重命名、删前防误丢确认）、基于 `MessageScroller` 的虚拟化对话流与可划选复制 Markdown、红绿高亮 Diff 审批区、**Open in Editor** 一键跳转（优先 `code -g`，回退系统默认编辑器）、流式智能吸底与「回到底部」按钮，以及中文输入法（IME）组合态 `Enter` 防误发保护。
- **应用内多 Provider 设置与密钥脱敏（`quench-core::settings` + `quench-ui`）**：纯 Rust 原子写入 `settings.json`（Unix 下强制 `0o600` 权限），所有 `Debug` 与错误信息对密钥做 `mask_api_key` 脱敏；内置 **OpenAI、DeepSeek、OpenRouter、Ollama** 预设模板、原生掩码输入框与显隐切换、自定义外部编辑器命令、热切换立即生效与可取消「Test Connection」探活；桌面端首次无环境变量启动时自动进入引导面板。
- **多会话并发、Git Worktree 隔离与安全合并回主分支**：`TokioAgentBridge` 在独立 `quench-tokio-runtime` OS 线程上同时托管多个 `AgentRuntime`，切换会话不中断后台任务。Git 仓库可一键创建 `quench/<id>` 隔离分支与旁路 worktree，并在桌面端查看文件差异、选择 **Squash** / **Merge Commit**、输入提交说明后安全合并回基线分支（强制检查主工作区洁净、冲突时立即执行 `git merge --abort` 回滚并返回冲突文件列表，支持复制手动 Git 合并命令兜底）。
- **LLM 弹性重试与长对话上下文压缩**：`OpenAiCompatibleProvider` 在连接/响应头阶段对 `408`/`429`/`5xx` 与网络瞬断执行指数退避 + 随机抖动重试（优先尊重 `Retry-After`，支持点击 Stop / `Esc` 零延迟中断）并在输入框上方展示重试提示；`compaction` 实时估算上下文占用（顶栏 `ctx XX%`），支持超阈值自动压缩或手动点击 **Compact**，严禁切断 `assistant(tool_calls)` ↔ `tool` 配对并将 `SessionRecord::Compacted` 检查点增量写入 JSONL。
- **纯 Rust JSONL 会话持久化（`FileSessionStore`）**：采用单会话 `.jsonl` 追加日志 + 原子写入的 `index.json`（零 SQLite C 编译依赖），增量记录消息、工具调用、审批结论、Token 用量与错误；重启后完整恢复历史会话列表、LLM `Conversation` 上下文与 UI 时间线。
- **两阶段人工审批与全链路取消**：`edit_file` / `write_file` 遵循 `prepare` → `execute` 两阶段契约并做 `base_sha256` TOCTOU 防护；每轮 Turn 持有独立 `CancellationToken`，取消时立即中断 SSE 流、审批挂起并清理整棵子进程树（Windows `taskkill /T /F`，Unix `killpg`）。
- **Windows 原生适配与思考模型兼容**：`edit_file` 匹配自动兼容 LF/CRLF 并保留原文件换行风格；`run_command` 在 Windows 显式走 UTF-8 PowerShell 并使用 `from_utf8_lossy` 解码；SSE 客户端兼容增量 `tool_calls`、`delta.reasoning_content` 与空响应自动重试。
- **可选计算机使用与只读文件预览**：`quench-tools` 新增 `computer.rs`（`screenshot` / `click` / `type_text` / `press_key` / `scroll` / `ui_tree`，后端为 [trycua/cua](https://github.com/trycua/cua) 的 `cua-driver`，`computer_use` 默认关闭）与 `WorkspacePreview`（`read_workspace_preview` 走 `resolve_existing` 防逃逸，文本上限 192 KiB、图片 8 MiB）；桌面端右侧抽屉的 **Files** 页点击文件即就地预览（文本 / 图片 / 二进制），尾随图标仍交系统编辑器，迟到的预览响应按路径丢弃。
- **worker 会话嵌套与 `F1` 快捷键速查表**：`task` fan-out 派生的子会话不再隐藏，而是缩进挂在父会话下并带 `task` 徽标；搜索面板命中同时标注 `archived` / `task`。`shortcuts.rs` 用 `include_str!("app.rs")` 对快捷键表与真实绑定做双向校验，`F1` 打开速查表浮层。
- **便携模式与发布校验和**：在可执行文件旁放置 `portable.txt` 即让 `settings` 与 `sessions` 共用同一可搬迁数据根（单测钉死两者同源）；`release.yml` 在 `release` job 统一生成 `SHA256SUMS.txt`。
- **内置无头实战评测与自动发布 CI**：`quench-eval` 提供 10 道纯 `std` Rust 实战评测题与评分报告；推送 `v*` 标签自动触发 [`.github/workflows/release.yml`](.github/workflows/release.yml) 构建并发布 Windows / Linux 二进制产物。

---

## 架构设计

```mermaid
flowchart LR
    UI["quench-ui (GPUI 桌面工作台) / quench-cli (终端壳)"]
    Bridge["TokioAgentBridge (quench-tokio-runtime 独立线程)"]
    Core["quench-core<br/>AgentRuntime · FileSessionStore · Worktree 门面 · LlmProvider"]
    Tools["quench-tools<br/>WorkspaceRoot · ToolRegistry · 内置工具 · Git Worktree"]
    LLM["OpenAI 兼容 SSE 接口<br/>OpenAI · DeepSeek · OpenRouter · 本地模型"]
    Eval["quench-eval<br/>无头运行器 · 10 道分级题 · 成绩单"]

    UI -- "BridgeCommand" --> Bridge
    Bridge -- "BridgeEvent" --> UI
    Bridge -- "UserCommand ⇄ AgentEvent" --> Core
    Core --> Tools
    Core <-- "SSE 流式通信" --> LLM
    Eval --> Core
    Eval --> Tools
```

### Workspace 目录结构

| Crate | 定位 | 核心职责 |
|---|---|---|
| [`crates/quench-tools`](crates/quench-tools) | 沙箱、工具与 Worktree | `WorkspaceRoot` 路径沙箱、两阶段 `Tool` trait、`read_file`、`edit_file`、`write_file`、`grep_search`、`run_command`、`worktree` |
| [`crates/quench-core`](crates/quench-core) | Agent 内核与持久化 | 非阻塞 `AgentRuntime`、`FileSessionStore`（JSONL）、`FileSettingsStore`、`compaction`、`worktree` 门面、`OpenAiCompatibleProvider`（SSE + 弹性重试） |
| [`crates/quench-cli`](crates/quench-cli) | 极简终端测试壳 | 流式输出、ANSI 彩色 Diff 展示、`[y/n]` 交互审批、`/compact`、`Ctrl+C` 即时取消 |
| [`crates/quench-ui`](crates/quench-ui) | GPUI 原生桌面壳 | 多会话 `TokioAgentBridge`、纯 Rust `WorkbenchState`、`sidebar`、`top_bar`（ctx 指示器与设置入口）、`timeline`、`approval`、`composer`（重试条）、`settings` 与 `worktree_panel` |
| [`crates/quench-eval`](crates/quench-eval) | 端到端评测运行器 | 独立 `tempdir` 隔离、自动审批、隐藏测试注入、0~100 打分、JSON & Markdown 报告 |

依赖拓扑保持严格单向无环：
- `quench-cli` / `quench-eval` → `quench-core` → `quench-tools`
- `quench-ui` → `quench-core` → `quench-tools`（`quench-ui` 严禁直接依赖 `quench-tools`）。完整架构红线请参阅 [AGENTS.md](AGENTS.md)。

---

## 快速开始

### 环境要求

- **Rust 1.85+**（Rust 2024 edition，`cargo` resolver v3）
- **Git**（可选；仅 Git Worktree 隔离功能需要，非 Git 目录自动优雅禁用 Worktree 选项）
- **Linux 构建桌面端额外系统库**：`pkg-config`、`libxkbcommon-dev`、`libxkbcommon-x11-dev`、`libxcb1-dev`、`libxcb-shape0-dev`、`libxcb-xfixes0-dev`、`libxcb-render0-dev`、`libfontconfig1-dev`、`libwayland-dev`、`libvulkan-dev`、`libasound2-dev`、`libssl-dev`、`libclang-dev`

### 方式一：下载 `v0.1.0` 预编译二进制

前往 [GitHub Releases](https://github.com/clockclock1/Quench/releases) 直接下载对应平台压缩包（同时包含 `quench` 终端壳与 `quench-ui` 桌面端）：

- 解压 `quench-v0.1.0-windows-x86_64.zip` 或 `quench-v0.1.0-linux-x86_64.tar.gz`；
- 直接启动 `quench-ui`：若未预先设置 `QUENCH_API_*` 环境变量，桌面端会自动弹出 **Settings** 首次引导面板，选择内置模板（OpenAI、DeepSeek、OpenRouter、Ollama）、填入 API Key 并点击 **Test Connection** 验证后即可使用。

### 方式二：源码克隆与离线验证

```bash
git clone https://github.com/clockclock1/Quench.git
cd Quench
cargo test --workspace
```

### 配置环境变量

Quench 默认兼容 OpenAI、DeepSeek、OpenRouter 及本地 OpenAI-compatible Chat Completions 流式接口：

| 环境变量 | 说明 | 默认值 |
|---|---|---|
| `QUENCH_API_BASE` | Chat Completions 接口基地址 | `https://api.openai.com/v1` |
| `QUENCH_API_KEY` | API 密钥（发起请求前必须设置） | *(未设置)* |
| `QUENCH_MODEL` | 模型名称 | `gpt-4o-mini` |
| `RUST_LOG` | `tracing` 日志过滤级别 | `warn` |

### 启动桌面工作台（`quench-ui`）或终端壳（`quench-cli`）

**Windows (PowerShell)：**

```powershell
$env:QUENCH_API_BASE = "https://api.deepseek.com/v1"
$env:QUENCH_API_KEY  = "<your-api-key>"
$env:QUENCH_MODEL    = "deepseek-chat"

# 启动 GPUI 原生桌面工作台
cargo run -p quench-ui

# 或启动终端测试壳
cargo run -p quench-cli -- --workspace . --max-steps 20
```

**macOS / Linux (Bash/Zsh)：**

```bash
export QUENCH_API_BASE="https://api.deepseek.com/v1"
export QUENCH_API_KEY="<your-api-key>"
export QUENCH_MODEL="deepseek-chat"

# 启动 GPUI 原生桌面工作台
cargo run -p quench-ui

# 或启动终端测试壳
cargo run -p quench-cli -- --workspace . --max-steps 20
```

**交互说明：**
- **桌面端（`quench-ui`）**：`Enter` 发送消息、`Shift+Enter` 换行（中文输入法组词选词按 `Enter` 绝不误发）；任务进行或重试退避期间按 `Esc` 或点击 **Stop** 即时取消；右上角 **⚙ Settings** 管理多 Provider 配置与外部编辑器命令；点击顶栏 `⎇ <branch>` 徽章可预览 Worktree 变更并安全合并回基线分支；点击 **Compact** 可手动压缩长对话上下文；Diff 审批区与工具卡片支持 **Open in Editor**。
- **终端壳（`quench-cli`）**：输入需求按 `Enter` 开始，输入 `/compact` 手动压缩上下文，审批时输入 `y` 或 `n [原因]`，`Ctrl+C` 取消当前轮次，`/quit` 退出。

---

## 内置工具

| 工具 | 审批策略 | 安全边界与实现特性 |
|---|---|---|
| `read_file` | 直接执行 | 支持 1-based 行号范围（`start_line` / `end_line`）；默认上限 500 行 / 64 KiB，超限自动截断并附注提示 |
| `edit_file` | `NeedsDiffApproval` | 精确搜索替换（可选 `replace_all`）；LF 归一化匹配并保留原文件 CRLF/LF 换行风格；落盘前二次校验 SHA-256 |
| `write_file` | `NeedsDiffApproval` | 支持新建文件（自动创建父目录）或覆写文本文件；审批前展示 Unified Diff 预览 |
| `grep_search` | 直接执行 | 基于 `ignore::WalkBuilder` 遵守 `.gitignore` 过滤（`follow_links(false)`）；上限 200 条 / 64 KiB 截断保护 |
| `run_command` | `NeedsExecutionApproval` | Windows 走 UTF-8 PowerShell，Unix 走 `sh -c`；原始字节 `from_utf8_lossy` 解码；50ms/4 KiB 流式合并输出；60s 默认超时并清理整棵进程树 |

> **可选计算机使用工具**（`AgentConfig::computer_use`，默认**关闭**，在 **Settings → Tools** 标签页开启并对新会话生效、子代理继承）：`screenshot` / `click` / `type_text` / `press_key` / `scroll` / `ui_tree` 六个工具名与输入 schema 保持不变，底层改为以子进程方式调用 [trycua/cua](https://github.com/trycua/cua) 的 `cua-driver`（`cua-driver call <tool>` + stdin JSON，`kill_on_drop`、可取消、超时即终止进程树），因此 Windows / macOS / Linux 都可用且本 crate 不再包含任何 Win32 或图像代码；截图写入工作区 `.quench/screenshots/` 并先经 `resolve_for_write` 校验，审批策略为 `NeedsExecutionApproval`。驱动缺失时返回可操作的安装提示，不静默降级。

---

## 端到端评测套件

`quench-eval` 内置 **10 道独立纯 `std` Rust 分级实战题**（位于 [`evals/tasks/`](evals/tasks)，每题 10 分，总分 100 分）：

| 类别 | 题目 | 考察能力 |
|---|---|---|
| `bugfix` | `01_bugfix_range_merge`、`02_bugfix_semver_parse` | 单文件逻辑缺陷定位与 `edit_file` 精准修复 |
| `refactor` | `03_refactor_multi_file_sig`、`04_refactor_config_struct` | 跨文件检索调用点与多文件联动签名重构 |
| `new_module` | `05_newmod_ttl_cache`、`06_newmod_ini_parser` | `write_file` 从零新建模块、导出接口与编写单测 |
| `self_heal` | `07_selfheal_compile_errors`、`08_selfheal_failing_suite` | 运行 `cargo test` 读懂编译报错/测试失败 stderr 并多轮自愈 |
| `edge_cases` | `09_win_crlf_preserve`、`10_win_noisy_logs_truncation` | Windows 纯 CRLF 字节保真校验；绕过 `.gitignore` 干扰与 `>64 KiB` 超限截断日志定位规则 |

### 运行评测

```powershell
# 仅列出全部 10 道题（不请求 API）
cargo run -p quench-eval -- --list

# 单题冒烟测试
cargo run -p quench-eval -- --filter 01_bugfix_range_merge --max-steps 20 --out evals/results/smoke

# 全量 10 题打分并导出 JSON + Markdown 成绩单
cargo run -p quench-eval -- --max-steps 20 --timeout 180 --out evals/results/full-run
```

---

## 开发、CI 与发布流程

提交改动前请确保以下全部门禁检查通过：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p quench-ui
```

推送版本标签（如 `git tag v0.1.0 && git push origin v0.1.0`）会自动触发 [`.github/workflows/release.yml`](.github/workflows/release.yml)，在 `windows-latest` 与 `ubuntu-latest` 上构建 `--release` 产物并打包发布至 GitHub Release。

更多架构边界、依赖规范与提交约定请参阅 [AGENTS.md](AGENTS.md)。

---

## 路线图

- [x] **Milestone 1（已完成）** — Cargo Workspace 架构搭建、两阶段沙箱工具集、非阻塞 `AgentRuntime`、OpenAI 兼容 SSE 流式客户端（含思考模型 `reasoning_content` 与空响应重试）、`quench-cli` 及 10 题 `quench-eval` 评测套件。
- [x] **Milestone 2（已完成）** — 基于 **GPUI + `gpui-component`** 在 `crates/quench-ui` 实现原生桌面 GUI（顶部工作栏、虚拟化可复制流式对话视图、可折叠工具卡片、红绿高亮 Diff 审批区、多行输入框与 `Esc`/Stop 即时取消）。
- [x] **Milestone 3（已完成）** — 纯 Rust JSONL `FileSessionStore` 会话持久化与重启恢复、`git worktree` 任务隔离、多会话并发 `TokioAgentBridge`、可折叠会话侧边栏、外部编辑器联动、智能吸底滚动、IME 防误发保护与标签触发自动发布流水线。
- [x] **Milestone 4（已完成 — `v0.1.0`）** — 应用内多 Provider 配置 `FileSettingsStore`（脱敏、热切换、预设模板、连接测试）、Worktree 安全合并回主分支（Squash/Merge Commit 与冲突自动 `git merge --abort`）、LLM 弹性重试（`Retry-After` + 可取消退避）、上下文预算与自动/手动压缩检查点，以及 `CHANGELOG.md`。

完整版本变更说明请参阅 [CHANGELOG.md](CHANGELOG.md)。

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
