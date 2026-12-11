<div align="center">

# Quench

**基于原生 Rust 构建的桌面编程 Agent —— 彻底解耦、路径沙箱、人工审批与全链路可取消。**

[![CI](https://github.com/clockclock1/Quench/actions/workflows/ci.yml/badge.svg)](https://github.com/clockclock1/Quench/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-2024%20%7C%201.85%2B-orange.svg?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-lightgrey.svg)](#快速开始)

[English](README.md) · 简体中文

[核心特性](#核心特性) · [架构设计](#架构设计) · [快速开始](#快速开始) · [内置工具](#内置工具) · [端到端评测套件](#端到端评测套件) · [路线图](#路线图)

</div>

---

Quench 是一个采用原生 Rust 打造的桌面编程 Agent，在架构上严格隔离内核状态机、沙箱工具集与前端界面。Milestone 1 已完整交付无头异步内核、五类安全加固工具、交互式终端测试壳（`quench-cli`）以及包含 10 道分级实战题的端到端自动评测套件（`quench-eval`），为 Milestone 2 接入 GPUI 原生桌面界面奠定坚实基础。

---

## 核心特性

- **零 GUI 彻底解耦**：`quench-core` 与 `quench-tools` 严禁引入任何 GUI 依赖，与前端（当前的 `quench-cli` 或 Milestone 2 的 GPUI 界面）完全通过无损有序的 `tokio::sync::mpsc` 通道（`UserCommand` ⇄ `AgentEvent`）通信。
- **两阶段人工审批（Human-in-the-Loop）**：所有写文件工具（`edit_file`、`write_file`）严格遵循 `prepare` → `execute` 两阶段契约：`prepare` 只在内存中生成 Unified Diff（`similar`）绝不落盘；审批通过后，`execute` 落盘前会二次校验文件 `base_sha256`，彻底杜绝 TOCTOU 竞态覆盖。
- **全链路零阻塞取消**：`AgentRuntime::run` 主循环绝不阻塞在 LLM 流式响应、审批挂起或命令执行上。每轮 Turn 均在独立后台任务中持有专用 `CancellationToken`，取消时立即中止 SSE 连接、挂起审批并递归清理整个子进程树（Windows 使用 `taskkill /T /F`，Unix 使用 `killpg`）。
- **规范化工作区沙箱**：一切文件读写、搜索与命令工作目录均须通过 `WorkspaceRoot`（基于 `dunce::canonicalize`）校验，严格拦截 `..` 逃逸、越界绝对路径、NUL 字节与符号链接逃逸。
- **Windows 原生适配与思考模型兼容**：`edit_file` 匹配时自动兼容 LF/CRLF 并在落盘时保留原文件换行风格；`run_command` 在 Windows 显式走 UTF-8 PowerShell 并使用 `from_utf8_lossy` 容错解码；OpenAI 兼容 SSE 客户端支持增量 `tool_calls`、`delta.reasoning_content` 透传、Token 用量统计与空响应自动重试保护。
- **内置无头实战评测套件（`quench-eval`）**：在独立 `tempdir` 副本中对真实 LLM 进行 10 道纯 `std` Rust 实战题自动化评测，支持后置隐藏测试注入、严格 CRLF 字节检查、`edit_file` 一次成功率诊断与 JSON + Markdown 成绩单导出。

---

## 架构设计

```mermaid
flowchart LR
    UI["quench-cli (M1) / quench-ui GPUI (M2)"]
    Core["quench-core<br/>AgentRuntime · Conversation · LlmProvider"]
    Tools["quench-tools<br/>WorkspaceRoot · ToolRegistry · 内置工具集"]
    LLM["OpenAI 兼容 SSE 接口<br/>OpenAI · DeepSeek · OpenRouter · 本地模型"]
    Eval["quench-eval<br/>无头运行器 · 10 道分级题 · 成绩单"]

    UI -- "UserCommand (SendMessage, RespondApproval, CancelCurrentTurn)" --> Core
    Core -- "AgentEvent (TextDelta, ApprovalPending, CommandOutput, UsageUpdated)" --> UI
    Core --> Tools
    Core <-- "SSE 流式通信" --> LLM
    Eval --> Core
    Eval --> Tools
```

### Workspace 目录结构

| Crate | 定位 | 核心职责 |
|---|---|---|
| [`crates/quench-tools`](crates/quench-tools) | 沙箱与工具集 | `WorkspaceRoot` 路径沙箱、两阶段 `Tool` trait、`read_file`、`edit_file`、`write_file`、`grep_search`、`run_command` |
| [`crates/quench-core`](crates/quench-core) | Agent 内核与 LLM 接入 | 非阻塞 `AgentRuntime`、会话投影、`OpenAiCompatibleProvider` SSE 解析、`max_steps` 与空响应重试保护 |
| [`crates/quench-cli`](crates/quench-cli) | 极简终端测试壳 | 流式输出、ANSI 彩色 Diff 展示、`[y/n]` 交互审批、`Ctrl+C` 即时取消 |
| [`crates/quench-ui`](crates/quench-ui) | 桌面端 UI 占位 | 预留给 Milestone 2 接入原生桌面界面（`GPUI` + `gpui-component`） |
| [`crates/quench-eval`](crates/quench-eval) | 端到端评测运行器 | 独立 `tempdir` 隔离、自动审批、隐藏测试注入、0~100 打分、JSON & Markdown 报告 |

依赖拓扑保持严格单向无环：`quench-cli` / `quench-eval` → `quench-core` → `quench-tools`。完整架构红线请参阅 [AGENTS.md](AGENTS.md)。

---

## 快速开始

### 环境要求

- **Rust 1.85+**（Rust 2024 edition，`cargo` resolver v3）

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

### 启动交互式终端测试壳

**Windows (PowerShell)：**

```powershell
$env:QUENCH_API_BASE = "https://api.deepseek.com/v1"
$env:QUENCH_API_KEY  = "<your-api-key>"
$env:QUENCH_MODEL    = "deepseek-chat"

cargo run -p quench-cli -- --workspace . --max-steps 20
```

**macOS / Linux (Bash/Zsh)：**

```bash
export QUENCH_API_BASE="https://api.deepseek.com/v1"
export QUENCH_API_KEY="<your-api-key>"
export QUENCH_MODEL="deepseek-chat"

cargo run -p quench-cli -- --workspace . --max-steps 20
```

**终端交互操作：**
- 输入需求后按 `Enter` 开启一轮对话；
- 当修改文件或执行命令触发人工审批时，输入 `y` 批准，输入 `n`（可附带原因，如 `n 先用 read_file 检查上下文`）拒绝；
- 按 `Ctrl+C` 立即取消当前运行中的任务（中断 SSE 流、审批挂起或子进程）；
- 输入 `/quit` 退出程序。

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

## 开发与贡献规范

提交改动前请确保以下全部检查项通过：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

更多架构边界、依赖规范与提交约定请参阅 [AGENTS.md](AGENTS.md)。

---

## 路线图

- **Milestone 1（已完成）** — Cargo Workspace 架构搭建、两阶段沙箱工具集、非阻塞 `AgentRuntime`、OpenAI 兼容 SSE 流式客户端（含思考模型 `reasoning_content` 与空响应重试）、`quench-cli` 及 10 题 `quench-eval` 评测套件。
- **Milestone 2（规划中）** — 基于 **GPUI + `gpui-component`** 在 `crates/quench-ui` 实现原生桌面 GUI（流式对话视图、并排 Diff 审批面板、实时命令输出终端与一键取消）。
- **Milestone 3（规划中）** — 会话持久化、可配置审批策略与 MCP 工具生态接入。

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 开源。
