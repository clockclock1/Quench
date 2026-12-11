<div align="center">

# Quench

**基于原生 Rust 构建的桌面编程 Agent —— 彻底解耦、路径沙箱、人工审批、会话持久化与 Git Worktree 并发隔离。**

[![CI](https://github.com/clockclock1/Quench/actions/workflows/ci.yml/badge.svg)](https://github.com/clockclock1/Quench/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20%7C%201.85%2B-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-lightgrey.svg)](#快速开始)

[English](README.md) · 简体中文

[核心特性](#核心特性) · [架构设计](#架构设计) · [快速开始](#快速开始) · [内置工具](#内置工具) · [端到端评测套件](#端到端评测套件) · [路线图](#路线图)

</div>

---

Quench 是一个采用原生 Rust 打造的桌面编程 Agent，在架构上严格隔离内核状态机、沙箱工具集与前端界面。**Milestone 1–3** 已完整交付异步非阻塞内核与 JSONL 会话持久化、五类安全加固工具与 Git Worktree 任务隔离、交互式终端测试壳（`quench-cli`）、基于 **GPUI + `gpui-component`** 的多会话并发原生桌面工作台（`quench-ui`）、10 题自动评测套件（`quench-eval`）以及标签触发的双平台发布流水线。

---

## 核心特性

- **零 GUI 彻底解耦**：`quench-core` 与 `quench-tools` 严禁引入任何 GUI 依赖，与前端（`quench-cli`、`quench-ui`）完全通过无损有序的异步通道通信，全量状态归约逻辑收口在无 GPUI 依赖的纯 Rust `WorkbenchState` / `AppState` 中可独立单测。
- **原生 GPUI 多会话桌面工作台（`quench-ui`）**：支持可折叠左侧会话栏（`Running` / `AwaitingApproval` / `Idle` / `Error` 状态指示点、Worktree 分支徽章、内联重命名、删前防误丢确认）、基于 `MessageScroller` 的虚拟化对话流与可划选复制 Markdown、红绿高亮 Diff 审批区、**Open in Editor** 一键跳转（优先 `code -g`，回退系统默认编辑器）、流式智能吸底与「回到底部」按钮，以及中文输入法（IME）组合态 `Enter` 防误发保护。
- **多会话并发运行与 Git Worktree 隔离**：`TokioAgentBridge` 在独立 `quench-tokio-runtime` OS 线程上同时托管多个会话的 `AgentRuntime`；前端切换会话时，后台正在思考或等待审批的任务持续运行互不中断。在 Git 仓库下可一键创建独立 `quench/<id>` 分支与旁路 worktree 工作区（含变更统计与脏工作区确认保护），非 Git 目录自动优雅降级。
- **纯 Rust JSONL 会话持久化（`FileSessionStore`）**：采用单会话 `.jsonl` 追加日志 + 原子写入的 `index.json`（零 SQLite C 编译依赖），增量记录消息、工具调用、审批结论、Token 用量与错误；重启后完整恢复历史会话列表、LLM `Conversation` 上下文与 UI 时间线。
- **两阶段人工审批与全链路取消**：`edit_file` / `write_file` 遵循 `prepare` → `execute` 两阶段契约并做 `base_sha256` TOCTOU 防护；每轮 Turn 持有独立 `CancellationToken`，取消时立即中断 SSE 流、审批挂起并清理整棵子进程树（Windows `taskkill /T /F`，Unix `killpg`）。
- **Windows 原生适配与思考模型兼容**：`edit_file` 匹配自动兼容 LF/CRLF 并保留原文件换行风格；`run_command` 在 Windows 显式走 UTF-8 PowerShell 并使用 `from_utf8_lossy` 解码；SSE 客户端兼容增量 `tool_calls`、`delta.reasoning_content` 与空响应自动重试。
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
| [`crates/quench-core`](crates/quench-core) | Agent 内核与持久化 | 非阻塞 `AgentRuntime`、`FileSessionStore`（JSONL）、`rebuild_conversation`、`worktree` 门面、`OpenAiCompatibleProvider` SSE |
| [`crates/quench-cli`](crates/quench-cli) | 极简终端测试壳 | 流式输出、ANSI 彩色 Diff 展示、`[y/n]` 交互审批、`Ctrl+C` 即时取消 |
| [`crates/quench-ui`](crates/quench-ui) | GPUI 原生桌面壳 | 多会话并发 `TokioAgentBridge`、纯 Rust `WorkbenchState`、可折叠 `sidebar`、`top_bar`、虚拟化 `timeline`、`approval`、IME 安全 `composer` |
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

### 克隆并运行离线验证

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
- **桌面端（`quench-ui`）**：`Enter` 发送消息、`Shift+Enter` 换行（中文输入法组词选词按 `Enter` 绝不误发）；任务进行中可按 `Esc` 或点击 **Stop** 中止；Diff 审批区与工具卡片支持 **Open in Editor** 直接在外部编辑器打开；左侧会话栏支持新建普通/Worktree 会话、切换并发会话、重命名与删除确认。
- **终端壳（`quench-cli`）**：输入需求按 `Enter` 开始，审批时输入 `y` 或 `n [原因]`，`Ctrl+C` 取消当前轮次，`/quit` 退出。

---

## 内置工具

| 工具 | 审批策略 | 安全边界与实现特性 |
|---|---|---|
| `read_file` | 直接执行 | 支持 1-based 行号范围（`start_line` / `end_line`）；默认上限 500 行 / 64 KiB，超限自动截断并附注提示 |
| `edit_file` | `NeedsDiffApproval` | 精确搜索替换（可选 `replace_all`）；LF 归一化匹配并保留原文件 CRLF/LF 换行风格；落盘前二次校验 SHA-256 |
| `write_file` | `NeedsDiffApproval` | 支持新建文件（自动创建父目录）或覆写文本文件；审批前展示 Unified Diff 预览 |
| `grep_search` | 直接执行 | 基于 `ignore::WalkBuilder` 遵守 `.gitignore` 过滤（`follow_links(false)`）；上限 200 条 / 64 KiB 截断保护 |
| `run_command` | `NeedsExecutionApproval` | Windows 走 UTF-8 PowerShell，Unix 走 `sh -c`；原始字节 `from_utf8_lossy` 解码；50ms/4 KiB 流式合并输出；60s 默认超时并清理整棵进程树 |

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

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
