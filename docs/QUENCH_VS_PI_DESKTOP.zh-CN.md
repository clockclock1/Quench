# Quench 与 PI-Desktop 功能差异对照（中文）

> 本文档回答一个问题：**Quench 目前的功能面，与 [vastsa/pi-desktop](https://github.com/vastsa/pi-desktop) 相比，究竟差在哪里、强在哪里。**
>
> 结论均以两侧仓库的实际源码与文档为准：Quench 取自本仓库 `v0.1.0` 工作分支；PI-Desktop 取自其 `main` 分支浅克隆（`0.25.0-beta.4`）。
>
> 配套文档：[PROJECT_OVERVIEW.zh-CN.md](./PROJECT_OVERVIEW.zh-CN.md)（内部实现全景）、[AGENTS.md](../AGENTS.md)（架构红线）、[README.zh-CN.md](../README.zh-CN.md)（功能与快速开始）。

---

## 0. 先说结论

| | Quench | PI-Desktop |
|---|---|---|
| 名称 / 版本 | Quench `v0.1.0` | PI-Desktop `0.25.0-beta.4` |
| 技术栈 | Rust 2024 + GPUI（`gpui-kit`）原生 | Electron / React / TypeScript + Rust `host-core` sidecar + pnpm monorepo |
| 代码规模 | 约 3.4 万行 Rust、5 个 crate | `agent-runtime` 302 文件 + `host-core` 294 个 `.rs` + `shared` 179 文件 + **348 篇 ADR** |
| 定位 | 严格解耦的沙箱化桌面编码 Agent | “桌面 Agent 工作台平台”（插件化 + 多智能体编排） |

一句话总结：

> **Quench 的架构质量和安全原语更硬**（Rust 全栈、两阶段写入 + TOCTOU、单向依赖、零 GUI 污染内核、自带无头评测）；
> **PI-Desktop 的功能广度是另一个量级**（约 3–5 倍功能面），它已经不是“应用”，而是“平台”。

两者的差距不在代码质量，而在**产品野心的边界**：PI-Desktop 选择用 Electron 换取迭代速度和插件生态，Quench 选择用原生 Rust 换取可审计性和可测试性。

---

## 1. 能力总览对照

| 功能域 | Quench | PI-Desktop | 差距 |
|---|---|---|---|
| 内置工具集 | 11 个（`ask` / `read_file` / `edit_file` / `write_file` / `grep_search` / `glob` / `run_command` / `todo` / `web_fetch` / `skill` / `task`）+ MCP 动态工具 `mcp_<server>_<tool>` | `Read` / `Glob` / `Grep` / `Write` / `Edit` / `Bash` / `Ask` / `Skill` / `Task` / `Todo` / `WebSearch` / `BrowserPreview` / `ComputerUse` + MCP + 插件工具 | 小（缺 `WebSearch` / `BrowserPreview` / `ComputerUse`） |
| 智能体模式 | Agent / Plan / Goal + `~/.quench/modes/*.md` 与 `<ws>/.quench/modes/*.md` 自定义模式（两级合并，`read-only` / `max-steps` front matter） | Agent / Plan / Goal（**用户可自定义 `~/.pi/modes/*.md` YAML 模式**，最多 32 个） | 小 |
| 多智能体 | ✅ Subagent（`task` 工具，独立上下文 / 有界步数 / 超时 / 进度上报；一次 `task` 可 fan-out 多个子任务，每个 job 落成独立 **worker 会话**，在侧栏缩进挂到父会话下并带 `task` 徽标） | ✅ Subagent（`Task` 工具）+ Session Orchestrator（Worker 会话）+ 子代理间消息 / 可恢复委托 | 小–中 |
| 插件系统 | ✅ **声明式插件**（`~/.quench/plugins` 与 `<ws>/.quench/plugins` 两级合并、`plugin.json` manifest、Skill 正文懒加载、目录注入预算 24 KiB、路径逃逸防护、坏 manifest 只跳过自身）；❌ 不执行 JS、无市场 / 主题 / 面板 / 后台服务 | ✅ 完整（Manifest / `.piplug` / 市场 / Skills / MCP / 主题 / 面板 / 后台服务 / 消息总线 / 权限矩阵） | 中（有意不做可执行插件：无 Electron 宿主，能跑的插件就是漏洞） |
| MCP | ✅ stdio MCP（JSON-RPC 2.0、`initialize` / `tools/list` / `tools/call`、按服务器隔离失败、每次调用强制审批、**JSON 配置编辑 UI + 配置变更热重连**） | ✅ 本地 + 远程 MCP、MCP Market、OAuth、非回环 HTTP | 中（缺远程 / OAuth / 市场） |
| 会话 | 多会话 + JSONL 持久化 + 并发 Turn + 归档 + Fork + 全文搜索 + 导入 Claude Code / Codex / OpenCode / Pi 历史 | SQLite（含 20+ 迁移）+ 项目分组 / 归档 / 置顶 / Fork / 分支归档 / 全文搜索 / 跨会话协作 | 中 |
| Worktree | 创建 + diff + Squash/Merge 合并 + 冲突 abort | Session worktree + 注册表 + 生命周期 + 历史 + include + 委托 + repo lock + 会话检出上下文 | 中 |
| Provider | OpenAI 兼容 SSE + 4 预设 + **自定义请求 Header + 能力元数据（vision / tools / reasoning）** | OpenAI / Anthropic OAuth / Responses / Gemini / **Ollama / LM Studio / 自定义网关 / models.dev 目录 / 客户端证书 / 自定义 Header / per-provider UA / 代理（SOCKS5、系统 CA）** | **大**（缺 Anthropic OAuth、Responses、目录、代理） |
| 权限 | 3 档（Ask / AcceptEdits / Auto），三类决策含**本会话内允许**（按工具名）+ `/revoke` 撤销 | Ask / AcceptEdits / Auto + `allow-once` / `allow-session`（按工具名）/ `deny` + Plan/Goal 审批边界 + 轮次权限上限 + 可信扩展 | 小 |
| 上下文压缩 | ✅ 自动 + 手动，保护 tool_call 配对，分块摘要（24 条/块），摘要失败回退硬裁剪，JSONL checkpoint | ✅ 更精细：turn-boundary checkpoint、chunked summary、失败回退最近窗口、Codex 对齐、不可察觉后台压缩 | 小 |
| 重试 | ✅ 8 次指数退避 + 抖动，408/409/425/429/529/5xx，`Retry-After`（秒 + HTTP-date），120s 流空闲看门狗 | ✅ 10 次重试 + 同轮限流重试 + 传输层重建 + 进度状态 + idle watchdog | 小 |
| i18n | 5 语言（EN / 简中 / 繁中 / 日 / 韩），230 键，**跟随系统自动检测**，`t()` 编译期穷尽 | 8+ 语言（含 pt-BR、韩、繁体、**可用语言注册表与选择器**） | 小（缺 pt-BR / es / fr 等） |
| 桌面端平台 | Windows + Linux 发布；macOS 仅在 CI / README 声称；**便携模式**（exe 旁 `portable.txt` 让 settings 与 sessions 共用可搬迁数据根）+ release 统一 `SHA256SUMS.txt`；无签名 / 无更新器 | macOS（ARM / Intel）+ Windows（含 **portable exe**）+ Linux（x64 / arm64）、**签名 + 公证 DMG、自动更新器、托盘常驻、单实例、窗口 snap、保留原生宽度** | 大 |
| 远程 / 移动 | ❌ 无 | ✅ LAN WebUI（二维码配对 + 6 位码、权限对齐、附件）、Remote Host（SSH bootstrap / 密码认证 / 版本对齐）、RACP WS 传输 | **缺失** |
| 语音 | ❌ 无 | ✅ Live Voice（实时语音、语音回答 AskTool、停靠小部件、Web Speech） | **缺失** |
| 计算机使用 | ✅ **可选 4 工具**（`screenshot` / `click` / `type_text` / `press_key`，PowerShell 包装 + 单点转义，`AgentConfig::computer_use` 默认关闭、设置页 **Tools** 标签页开启、继承给子代理；无 UIA 语义树） | ✅ OS Computer Use（整桌面授权、Windows 模式 + 物理回退、UIA） | 中 |
| 图像 | ✅ **图像输入**（Ctrl+V 粘贴 / Ctrl+Shift+A 选文件，`data:` URL 保真、6 张上限、5 MiB/张、能力门控）；❌ 图像生成 | ✅ 图像生成、模型感知图像附件、无损图像存储、SVG 输入、剪贴板图片 | 中（缺生成 / 无损存储 / SVG） |
| 浏览器 / 工作面板 | ✅ 右侧抽屉内的**只读文件预览**（文本 / 图片 / 二进制，文本 192 KiB、图片 8 MiB 上限，走 `resolve_existing` 防逃逸，迟到响应按路径丢弃）；❌ 无内嵌浏览器 / 插件面板 / gen-UI / Mermaid | ✅ 右侧 Work Panel（浏览器 / 文件管理器 / 插件视图 / 标签页拖拽）、gen-UI 内联可视化、Mermaid、LaTeX / Shiki | 大（缺浏览器面板） |
| 快捷键 / 搜索 | ✅ 命令面板（8 命令 + 会话搜索）+ **F1 快捷键速查表**（`shortcuts.rs` 用 `include_str!("app.rs")` 双向校验绑定）+ 搜索命中带 `archived` / `task` 徽标 | ✅ 全局搜索融合（34 条 ADR 涉及）、可自定义快捷键、径向菜单、插件启动器 | 中 |
| 计划模式产物 | ✅ Plan 模式只读 + 计划产物持久化到 `<ws>/.quench/plans/*.md`（`PlanArtifactSaved` 事件 + 空计划硬错误） | ✅ Plan 草稿**持久化为产物**、Plan 历史、执行 epoch、重新打开、审批偏好记忆 | 小 |
| 会话导入 | ✅ 导入 Claude Code / Codex / OpenCode / Pi transcript（`/import`，格式嗅探 + 重放校验） | ✅ 导入 Claude Code / Codex / OpenCode / Pi 的历史会话 | 持平 |
| 定时任务 | ❌ 无 | ✅ Scheduled automations（日历意图、每小时、退出取消、路径级） | **缺失** |
| 配置同步 | ❌ 无 | ✅ 加密便携配置同步（S3 / WebDAV 追加模式 / 多设备） | **缺失** |
| 评测基准 | ✅ 10 任务端到端评测 + Markdown / JSON 评分卡 | ❌ 无同类（只有海量 e2e 脚本） | **Quench 领先** |

---

## 2. Quench 相对 PI-Desktop 明确的领先项

这九条不是“我们也还行”，而是**架构上真实存在的、PI-Desktop 目前无法低成本追上**的优势：

1. **纯原生 Rust 全栈**，无 Node / Electron 运行时。
   PI-Desktop 是 Electron + 独立 Rust sidecar（进程模型更复杂，`host-core` 19.5 MB → 12.8 MB 还需 LTO / strip 优化才能进安装包）。

2. **架构强制约束**。
   `AGENTS.md` 以契约形式规定单向依赖拓扑、`quench-tools` / `quench-core` 零 GUI 依赖、`quench-ui` 不得碰 `quench-tools`。
   PI-Desktop 只有 ADR 文档层面的一致性检查脚本，依赖方向靠自觉。

3. **两阶段写入 + SHA-256 TOCTOU 防护**。
   `prepare` 只产出 `DiffPreview` + `StagedWrite`，绝不写盘；`execute` 落盘前复核 `base_sha256`，发现外部篡改立即拒绝。
   PI-Desktop 走 line-anchored edit contract（ADR 0087），但**没有同等的 hash 复核语义**。

4. **纯 Rust 零依赖 JSONL 会话持久化**。
   `<id>.jsonl` + 原子 `index.json`，无需数据库、无需迁移。
   PI-Desktop 用 SQLite + 20+ 迁移 + schema rebuild。

5. **自动化评测基准 `quench-eval`**。
   10 道分级任务、隐藏验收测试、隔离 tempdir、0–100 评分卡。
   PI-Desktop **完全没有对应物**——它的 e2e 是脚本回归，不是能力评分。

6. **审批契约极简且可验证**。
   `AgentEvent` 中**不存在**独立的 `DiffPreview` 变体，Diff 只能走 `ApprovalPending`；审批只有一条 `UserCommand::RespondApproval`，并有 round-trip 黑盒测试。
   PI-Desktop 的 pending-permissions / pending-asks 分散在多个 renderer 文件。

7. **i18n 编译期穷尽性**。
   `t()` 是 `match` 表达式，缺翻译即编译错误；200 键 × 5 语言有死键守卫测试。
   PI-Desktop 是运行时 locale 文件。

8. **`edit_file` 的 CRLF / LF 双向保真**。
   匹配时归一化为 LF，落盘时恢复原文件换行风格；Windows 侧走 UTF-8 PowerShell 并附退出码 epilogue。
   两侧都处理 Windows，但 Quench 有 `.gitattributes` 夹具保护与专门的评测题 `09_win_crlf_preserve`。

9. **取消语义可测**。
   每个 Turn 持有独立 `CancellationToken`，收到 `CancelCurrentTurn` 后 2 秒内发出 `TurnCancelled` 并回到 `Idle`，进程树 `taskkill /T /F`（Windows）/ `killpg`（Unix）回收。

---

## 3. Quench 相对 PI-Desktop 的具体功能缺口

按优先级排列，P0 直接影响日常可用性。

### P0 — 影响日常可用性

1. **无 MCP 支持**
   不能接任何 Model Context Protocol server，工具生态被锁死在自研 5 个工具里。
   PI-Desktop 有本地 MCP 控制面 + MCP Market + 远程 MCP OAuth（ADR 0203 / 0283 / 0142）。

2. **无多智能体**
   不能派生子代理并行探索 / 实施 / 审查；无 Worker 会话编排。
   PI-Desktop 有 `Task` 工具 + Session Orchestrator 插件 + 可恢复委托 + 子代理模型降级与上下文预算。

3. **工具集仅 5 个**
   缺 `Glob`（按文件名 / 目录结构发现文件）、`Todo`（会话级待办清单）、`Ask`（向用户反问的表单卡片）、`WebSearch` / `fetch`、`Skill`、`BrowserPreview`、`ComputerUse`。
   其中最要命的是 **`grep_search` 只能搜内容，无法按文件名或目录结构发现文件**——这是实际编码流程中的高频动作。

4. **无图像输入**
   composer 不支持粘贴 / 拖入图片，模型无法看图。
   PI-Desktop 有模型感知的图像附件、SVG 输入、剪贴板图片，以及显示时的体积约束。

5. **无 Todo 进度可视**
   长任务的步骤追踪只能靠模型自己复述一遍，用户无法看到“第 3/8 步”。

### P1 — 显著体验差距

6. **Provider 覆盖窄**
   仅 OpenAI 兼容 Chat Completions SSE。
   缺 Anthropic 原生 Messages、OpenAI Responses wire、Gemini、OAuth 登录。
   PI-Desktop 还有 vendor-account OAuth、多账号、客户端证书、自定义 Header、per-provider User-Agent、系统证书池、SOCKS5 / 系统代理。

7. **无模型能力元数据**
   不区分模型是否支持视觉 / thinking / tool-calling，不读 `models.dev` 目录，无模型别名、无 temperature / 输出上限配置、无 reasoning effort 分级。
   对应 PI-Desktop ADR 0114 / 0133 / 0144 / 0192 / 0221。

8. **无工作面板（Work Panel）**
   右侧没有并行的浏览器 / 文件管理器 / 插件视图。
   Quench 只有左侧边栏 + 右侧 worktree 抽屉。

9. **无文件管理器视图**
   现有的 `FilesTab` 只是 worktree 内的**变更**文件列表，不是可浏览的目录树 / 文件预览。
   PI-Desktop 有 vendored file-manager 插件、行级引用、上下文卡片、Open with OS app、Reveal in file manager。

10. **无 LAN WebUI / 移动端**
    不能从手机继续同一会话。
    PI-Desktop 有二维码配对、6 位码、附件上传、设备撤销、权限对齐。

11. **无自动更新器**
    Quench 靠 GitHub Release 手动下载。PI-Desktop 有 updater + release channels + 官方插件通道 + 备份通道。

12. **无会话 Fork / 分支归档 / 项目分组 / 归档**
    Quench 只支持重命名、删除、置顶。
    PI-Desktop 有 fork、branch archive、project groups、logical project groups、archive list inspector、跨会话搜索。

13. **无“轮内插话”（steering）**
    Quench 的新提示词只能排队等本轮结束。
    PI-Desktop 有 active-turn steering / queued prompts priority-block / send-now（ADR active-turn-steering、0265）。

14. **无 Plan 产物持久化**
    Plan 结果只存在于对话里。PI-Desktop 存为 artifact，可重新打开，有 Plan 历史与执行 epoch。

15. **无自定义模式**
    模式写死在 `AgentMode` 枚举里。
    PI-Desktop 支持 `~/.pi/modes/<dir>/mode.yaml` 用户模式（含 promptFile、私有 subagents、模板变量、严格 YAML 解析）。

16. **压缩粒度粗**
    Quench 是整段摘要 + 保护 tool 配对边界。
    PI-Desktop 有 turn-boundary checkpoint、chunked summary（ADR 0302）、失败回退最近窗口（ADR 0049）、后台不可察觉压缩（ADR 0061）、思考链跨压缩保留（ADR 0256）。

### P2 — 平台化能力（Quench 完全没有）

17. **插件系统全栈**
    Manifest schema、`.piplug` 打包、插件市场、插件 SDK / devkit、命令 / 面板 / 浮动小部件 / 工作面板视图 / 主题 / 工具 / Skill / MCP / 常驻服务 / 消息总线、权限矩阵、trusted extensions、开发态热重载、UI 槽位、OAuth 回调、实时能力、资源限制。

18. **Skills**
    用户 / 插件提供的可复用能力包，composer 里用 `/skill:<id>` 调用（ADR 0219 / 0230 / 0303）。

19. **定时任务 / 自动化**
    Scheduled automations + 日历意图解析 + 项目级 + 退出取消 + 保持唤醒。

20. **远程主机**
    SSH 远程 workspace bootstrap、已验证主机安装、远程项目目录、远程文件管理器、跨设备续接。

21. **语音**
    Live Voice 实时语音会话、语音回答 AskTool、停靠语音小部件、宿主语音能力。

22. **计算机使用**
    整桌面授权、Windows 模式匹配 + 物理回退、UIA 元素寻址。

23. **图像生成**
    内建图像生成能力 + 无损存储 + 下载命名。

24. **配置同步**
    加密便携配置（S3 / WebDAV），设备本地项目列表分离，冲突合并。

25. **会话导入**
    Claude Code / Codex / OpenCode / Pi 历史导入与分组。

26. **协作**
    Session Collaboration 的消息 / 批次 / 权限 / 投影 / 结算。

27. **操作系统集成**
    托盘常驻 + 托盘会话快捷方式、关闭到托盘、单实例锁、窗口 snap / 无边框缩放 / 原生最小化控件、保持唤醒、原生通知 + 聚焦感知、自定义字体 / 字号、主题包与背景资源。

28. **发布矩阵**
    macOS（ARM + Intel）签名公证 DMG、Windows portable exe、Linux arm64。

---

## 4. Quench 有但 PI-Desktop 没有（或明显更弱）

对照也要双向，以下是 PI-Desktop 侧的真实短板：

1. **无头评测基准 `quench-eval`**（10 任务 + 隐藏测试 + 评分卡），PI-Desktop 无对应物。
2. **纯 Rust 无 NPM / pnpm 依赖链**。PI-Desktop 的 `pnpm-lock.yaml` + patches + `check-pi-patches` 说明它还在打上游补丁。
3. **CLI 壳 `quench-cli`**，PI-Desktop 无终端前端。
4. **编译期 i18n 穷尽性检查**，PI-Desktop 是运行时 locale 文件。
5. **两阶段写入 + `base_sha256` TOCTOU**，PI-Desktop 以 line-anchored 契约为准，无 hash 复核。
6. **零 GUI 依赖的内核 crate 由构建契约强制**。PI-Desktop 的 runtime 是 TypeScript，与 UI 同进程边界靠 IPC 纪律维持。
7. PI-Desktop 明确**移除**了内建交互式终端（ADR 0108），而 Quench 的 `run_command` 反而是核心工具。
8. PI-Desktop 撤回了 A2A 点对点栈（ADR 0165）、移除引用 / 批注 / 侧边聊天（ADR 0268）、移除 Pull Requests 目的地（ADR 0308）。Quench 从未引入，因此也没有这些技术债。

---

## 5. 从本对照得出的优先级建议

按**投入产出比**排序，而非按“对手有我们也要有”。

| 优先 | 事项 | 理由 |
|---|---|---|
| 1 | **加 `glob` 工具** | 投入极小，补上文件发现这一高频缺口 |
| 2 | **项目指令链（`AGENTS.md` / `CLAUDE.md` 自动读入 system prompt）** | 仓库已有 `AGENTS.md`，但 Agent 自己不读；改动可集中在 `config.rs` |
| 3 | **`todo` 工具 + 会话级待办可视** | 长任务可观测性，两侧对手都有 |
| 4 | **图像输入（composer 粘贴 + content parts）** | 多模态模型已普及，缺失代价越来越高 |
| 5 | **MCP client（stdio 起步）** | 一次投入换整个工具生态 |
| 6 | **子代理（`task` 工具）** | 架构上独立 Turn + `CancellationToken` 已具备基础 |
| 7 | **Anthropic Messages 原生适配** | 承接非 OpenAI wire |
| 8 | **压缩增强**（turn checkpoint / 失败回退 / reasoning 保留） | 长会话稳定性 |
| 9 | **会话 fork / 项目分组 / 归档** | 数据层改动 |
| 10 | **自动更新器 + macOS 正式产物** | 分发门槛 |

**不建议追的部分**：插件市场、LAN WebUI、远程主机、语音、配置同步。（**计算机使用**已改为“可选 4 工具 + 默认关闭”，见 §7。）

这些是 PI-Desktop 用来做“平台”的护城河；而 Quench 的差异化优势恰恰是**极简、可审计、架构可验证**。盲目追平台化会稀释 `AGENTS.md` 那套依赖红线的价值——那套红线正是本项目唯一无法被对手低成本复制的东西。

---

## 6. 验证口径与未覆盖项

**已实际验证**（非凭记忆）：

- **本项目**：`D:\code\Quench` —— `Cargo.toml`、`AGENTS.md`、`README.md`、`CHANGELOG.md`、`crates/*/src/**`（含 `bridge.rs` 的 `BridgeCommand` / `BridgeEvent` 变体、`i18n.rs` 键表、`views/*.rs` 的能力面）。
- **对照仓库**：`https://github.com/vastsa/pi-desktop` 浅克隆 —— `package.json`（`0.25.0-beta.4`）、`README.md`、`docs/adr/`（348 篇）、`docs/spec/`（全量）、`crates/host-core/src/`（模块树与 294 个 `.rs`）、`packages/agent-runtime/src/`（302 文件）、`scripts/`（约 180 个 e2e）。

**未覆盖 / 需注意**：

- 本文档**只覆盖 Quench vs PI-Desktop**。与 Claude Code Desktop、DeepSeek 的对比见会话记录，未收录于此。
- PI-Desktop 仍在快速迭代（`0.25.0-beta.4`），其 ADR 数量会持续增长；重新核对时建议先看 `docs/adr/` 的新增条目。
- 本文档是**功能面对照**，不含代码质量、性能基准与安全审计结论。

---

## 7. 本轮已补齐的缺口（`v0.2.x` 工作分支）

| 缺口（原编号） | 本轮做法 | 验证 |
|---|---|---|
| 计算机使用（§1 表） | `quench-tools/src/computer.rs`：`screenshot` / `click` / `type_text` / `press_key`，复用 `run_command` 的 PowerShell 包装与单一转义器，截图落在应用数据目录；`AgentConfig::computer_use` 默认 `false`，且在 `subagent_tools = tools.clone()` 之前注册，故子代理继承 | `cargo test -p quench-tools`（转义、非法按钮、超长文本、截图路径等 15 组断言） |
| 工作面板 / 文件预览（P1 #8、#9） | `sandbox.rs` 新增 `WorkspacePreview` + `read_workspace_preview`；抽屉 Files 页点击行即预览，尾随图标仍交系统编辑器；`PreviewState` 三态，迟到事件按路径丢弃 | 3 个 sandbox 测试（文本 / 图片 / 二进制分类、`../` 逃逸拒绝、超长 CJK 按字符边界截断）+ 3 个 state 测试 |
| 多智能体编排（P0 #2） | worker 会话不再隐藏：`filtered_ordered_sessions` 按父位置稳定嵌套，行首缩进 24 px 并带 `task` 徽标 | `worker_sessions_are_listed_under_their_parent` |
| 快捷键 / 搜索（§1 表） | `shortcuts.rs`（`include_str!("app.rs")` 双向校验绑定 + `pretty_keystroke`）+ `views/shortcuts_overlay.rs` + `F1` 触发；搜索面板命中追加 `archived` / `task` 徽标 | 6 个 `shortcuts` 测试 + `every_text_key_is_localized_in_every_locale` |
| 桌面端平台（§1 表） | 便携模式：`paths::data_root()` + exe 旁 `portable.txt` marker（settings 与 sessions 钉在同一数据根）+ `release.yml` 统一生成 `SHA256SUMS.txt` | `both_default_stores_agree_on_one_data_root` 在内 5 个 `paths` 测试 |

**仍然保留的缺口**（有意不做，或与当前架构冲突）：

- **内嵌浏览器面板**：GPUI 无法内嵌 Chromium WebView，引入 CDP 依赖会破坏“零 GUI 污染内核”的依赖红线。
- **整桌面 UIA 授权、远程主机、LAN WebUI、语音**：属平台化能力，与 `AGENTS.md` 的极简取向冲突。
- **自动更新器、代码签名 / 公证**：需要密钥与发布基建，不在功能面对齐范围内。
