# Quench

[English](README.md) · [简体中文](README.zh-CN.md) | [下载安装](https://github.com/clockclock1/Quench/releases/latest) · [评测数据](docs/BENCHMARKS.zh-CN.md) · [更新日志](CHANGELOG.md) · [操作手册](docs/AGENT_OPERATIONS.md)

Quench 是一款用 Rust 编写的原生编程智能体，提供桌面工作台（`quench-ui`）和终端客户端（`quench`）。打开代码库、选好模型，就可以让它排查一个报错：它读了哪些文件、准备改哪几行、想跑什么测试、结果如何，都能在同一段对话里核对。想把一次任务的修改与主分支分开，可以先在独立的 Git 工作树中完成，审查后再合并。

**v0.21.28 更新：** ACP 持久化防丢与 `.bak` 自动恢复、出站请求自动剥离历史轮次 `reasoning_content`、`grep_search`/`run_command` 单次输出上限收紧至 `24 KiB`，并统一每轮结束总结左下角统计（单轮上下文/耗时/token/费用 + 本地完成时刻）。[版本详情](CHANGELOG.md#02128---2026-12-29)

[快速开始](#快速开始) · [会话工作台](#会话工作台) · [工具与权限](#工具与权限) · [架构与项目来源](#架构与项目来源) · [编译与验证](#编译与验证)

## 快速开始

1. 在 [GitHub Releases](https://github.com/clockclock1/Quench/releases) 选择与系统和 CPU 对应的文件。下载后可对照同一发行页的 `SHA256SUMS.txt` 校验 SHA-256。

   | 系统 | CPU | 安装包 / 便携包 |
   |---|---|---|
   | Windows | x86_64、ARM64 | Setup `.exe`、`.msi` 或 `.zip` |
   | Linux | x86_64、ARM64 | `.deb`、`.rpm` 或 `.tar.gz` |
   | macOS | Apple Silicon（ARM64） | `.dmg` 或 `.tar.gz` |

   Windows/Linux 和 macOS 分开构建，下载以发行页当前列出的文件为准。[打包清单](packaging/prepare_release_assets.py)不含 Intel Mac。
2. 启动 **Quench**（便携版解压后运行 `quench-ui`），打开项目文件夹；Windows Setup `.exe` 也可在资源管理器文件夹右键菜单顶部添加**在 Quench 中打开**。在**设置 → 模型供应商**填写服务地址和模型；需要密钥的服务使用你自己的密钥，然后测试连接。Quench 不附带模型权重、服务账号或 API 额度。可在**设置 → 外观**随时切换**淬钢原型风格**（默认）与 **Claude Code 风格**。
3. 第一次用，建议保留**每次询问**，试着输入：“找到处理这个错误的代码，解释原因，给我一个最小修复方案。”如果只希望调查，不希望改文件或执行命令，可切换到**计划**模式。计划答复保留在对话里，不再自动另存 Markdown，已有文件不受影响。普通文件夹也能使用；只有创建工作树、合并分支等 Git 功能需要 Git。

**更新 Quench：** 通过官方 Windows Setup `.exe` 安装 v0.17.0 或更高版本后，设置中有新版时可点**下载、更新并自动重启**。Range 下载内置自适应并发控制器，可在 **2–32 线程**间动态调配（含 `HTTP 429` 退避冷却与顺序回退）。下载和校验不影响继续工作。完成任务、结束运行中的终端，并发送或清空草稿和队列后，应用才会自动重启。便携版、MSI、macOS 和 Linux 仍需手动安装已校验的软件包。

**习惯用终端？** 在交互终端直接运行 `quench`（或 `quench -w .`）即可进入全屏交互式 **TUI**——有桌面端配置时自动复用多服务商设置，若设置 `QUENCH_API_BASE`、`QUENCH_MODEL`、`QUENCH_API_KEY` 则优先覆盖。仅使用环境变量时默认对接 OpenAI Chat Completions（`https://api.openai.com/v1`），兼容服务可换成自己的地址与模型 ID。不要把密钥写进项目文件或准备分享的命令示例。

- 常用参数：`-w/--workspace <DIR>`、`-m/--model <MODEL>`、`-p/--print <PROMPT>`（非交互单次输出）、`-c/--continue`、`-r/--resume <ID>`、`--mode agent|plan|goal`、`--permission ask|accept-edits|auto`、`--max-steps <N>`，以及 `--repl` / `--no-tui`（纯 ANSI 流式回退）。`quench --guide`、`quench skills`、`quench prefs` 在本地执行，不请求模型。
- TUI 快捷键：`/` 斜杠命令、`@` 工作区文件补全、`Enter` 发送、`Alt+Enter` 换行、`Shift+Tab` 切换权限、`Ctrl+O` 展开工具输出、`Ctrl+T` 切换思考、`Ctrl+G` 清单/子代理侧栏、`Ctrl+C` 取消/退出；审批弹窗支持滚动查看统一 Diff，长命令自动折行显示。老版 Windows `cmd.exe` / `conhost.exe` 会自动启用严格单列宽 ASCII 边框并归一化东亚歧义宽度标点（保留中文双列宽），也可用 `QUENCH_ASCII=1` 或 `QUENCH_UNICODE=1` 手动覆盖。
- 与桌面端会话互通：交互式 TUI 与 `quench-ui` 共用同一个 `FileSessionStore` 存储目录，支持**顺序切换**（`quench -c`、`-r <ID>`、`/resume` 或重开桌面端继续聊）；两端当前不做实时跨进程自动刷新，`--print`/`--repl` 模式也不写入会话历史，请避免同时对同一个会话双端发消息。

## 会话工作台

**打开工具或网页：** 点标题栏右侧固定的面板开关，再点 **＋**。选择**终端**打开命令行，选择**文件管理器**使用 VS Code 风格的零漂移文件树与预览（常驻顶部操作栏、`32px` 预览标签栏、`25px` 紧凑行高、缩进参考线与悬浮操作按钮），选择**审阅**查看 Git 改动与按轮快照，以及**工作树**、**智能体**或**浏览器**。每个网页有独立的地址和历史，下面不再套第二层标签。拖动标签可排序，点 **×** 可关闭；点 **⌄** 可切换到当前看不到的标签，也能新建网页。关闭最后一个标签会自动收起右侧边栏，保存无关设置不会将其重新弹出。**放大工作面板**会借用对话区的空间，不改变系统窗口；**还原工作面板**回到原来的分栏。内嵌网页视图目前用于 Windows。

| 想做什么 | 在 Quench 中怎么做 |
|---|---|
| 切换界面风格或主题 | 在**设置 → 外观**切换**淬钢原型风格**（默认，含 12 套专属主题）与 **Claude Code 风格**（含 18 套经典主题），配有 VSync 驱动的平滑渐变过渡动画（遵循系统减少动态效果设置）。 |
| 运行中换权限、换模型 | 使用输入框下方的控件。权限在下一次工具审批时生效；已弹出的确认仍需你处理。供应商、模型和推理档位留到下一轮新消息才切换，不改变当前答复或工具调用。 |
| 发图或引用文件 | 支持直接粘贴剪贴板截图，或从任意明确选定的位置拖入/选择图片，无需保存到工作区。有效大图在本地自动编码，必要时缩放或压缩至发送上限（每条最多 6 张，每张 5 MiB、16,777,216 像素）。小的 PNG、JPEG、WebP 保留原数据，BMP 和静态 GIF 优先转为 PNG，不透明大图必要时转为 JPEG。不支持动画 GIF、无效或过大的源图。普通文件引用必须在工作区内，只发送相对路径引用，不直接上传文件内容。 |
| 生成图片或视频 | Quench 自动扫描已添加服务商下的兼容生图与视频生成模型，并在顶级会话自动挂载 `generate_image` / `generate_video`。也可在**设置 → 行为**独立指定模型、分辨率、质量与时长。 |
| 用语音输入 | 在**设置 → 语音**启用麦克风后，点输入框的麦克风开始录音，停止后转录，也可取消（未开启或未配置时自动隐藏麦克风按钮）。听写文字追加到原会话草稿，不自动发送。可选 OpenAI 兼容远端语音服务与独立转录模型，或使用本地 Whisper。Windows x64 CPU 支持一键部署（默认部署到软件安装目录）与确认删除本地受管模型及运行时。 |
| 复制文本或打开文件链接 | 在消息中框选文本后按 `Ctrl+C`（或右键点击）即可复制完整 **Markdown** 源码；未框选时不弹出文本复制菜单，避免抢占文件超链接自身的跟随光标右键菜单。 |
| 运行途中再交代一句 | **Ctrl+Enter**（macOS 用 **Cmd+Enter**）把输入直接补充到当前轮；队列里的**直接发送**效果相同。正在进行的模型请求和工具不会被取消，到下一次模型请求时才读到补充。未能送达的内容会保留，供你处理。**Shift+Enter** 换行。 |
| 分清“计划做什么”和“实际做完了什么” | **模型任务清单**记录当前会话明确保存的有序计划，不从最后一段答复推测完成度。一次工具成功或子代理交回报告，不会自动勾掉父任务；取消项不计入分母。工作面板的**智能体**展示实际派出的排队、运行、受阻和已结束任务。选中一项可查看角色、实际使用的模型、记录到的活动和报告。重开时没有结束记录的任务显示为“未确认”，不会假装还在运行。[进度判定依据](docs/DELEGATED_WORK_AND_COMPUTER.md) |
| 切换项目，再回到刚才的位置 | 会话可以在后台继续运行。单个项目会话超过 **5** 条时，左侧栏自动折叠较早会话，支持一键展开全部与再次收起。侧栏只标记运行中和已完成未读的会话；点开已完成的会话即清除标记，空闲会话不占图标位置。左右侧栏各自记住该会话的开合状态。往上滚可以读历史；回到底部或点向下箭头，重新跟随输出。 |
| 看懂上下文占用 | 首次安装默认显示**已占用**上下文，并默认开启**实时自动展开当前思考**。上下文详情只在对话列内展开，供应商上报的本次输入量（若有）与分类**估算**分开：系统文本、对话、工具定义、工具调用/结果、推理内容；图片单独计数。切换或重开会话，仍能看到最近一次已保存的记录。这不是整场会话的累计计费用量。 |
| 模型答到一半中断 | 默认**无响应超时**为五分钟，不是整轮任务只能跑五分钟。在**设置 → 行为**可以修改秒数或不限时。遇到可恢复的中断，**当前模型步骤最多自动重试 10 次**（含首次共 11 次尝试），不重跑前面已执行的工具。如果已经显示部分内容，只有正文和推理前缀都能对齐才追加后续内容；不一致的新输出会丢弃。恢复停止后，**从此处继续**沿用已有会话和工具结果；**重新运行整轮**则从原指令开始，可能重复操作。凭据无效等永久错误不会反复重试。 |
| 先审改动，再合回分支 | 在工作树面板查看差异，选择压缩合并或生成合并提交，目标工作区须干净。遇到冲突先审查，而不是静默覆盖目标分支。新建普通会话分支时，任务清单从空开始；重试或编辑历史轮次时，恢复到被替换轮次之前的清单。 |

## 工具与权限

**每次询问**在改文件、执行命令前请求批准；**允许编辑**可以直接改文件，但执行命令仍需询问；**全自动**可以批准两者，但不会绕过明确禁用的工具，也不代表允许一切网络访问或桌面控制。**设置 → 行为**只改**新会话**的默认值，已有会话保留原选择。获准执行的 shell 命令使用你的操作系统账号权限；工作区路径检查和 Git 工作树都不是运行不可信代码的容器。

- **本地代码：** `read_file`、`glob`、`grep_search` 用于找文件和读代码；`edit_file`、`write_file` 先准备差异，落盘前再核对文件是否仍为获批的版本。`run_command` 执行命令并流式返回输出。同批工具中，符合条件、互不依赖的读取最多并发四个；审批和写操作保持顺序。
- **任务委派：** Quench 自己调度内置及自定义角色，不依赖供应商托管代理服务。设置中可为每个根会话设定 1–32 个活动子代理名额与 0–4 层委派深度（默认 8 个、2 层，0 层禁止委派）。驻留但空闲的 worker 占用名额，释放后回收；子代理可独立选择当前供应商下的模型及受支持的推理档位。工作面板的**智能体**显示状态、实际模型和近似输出 token 速率。任务和历史报告归发起会话所有，未完成的历史记录不等于还在运行。[任务委派说明](docs/DELEGATED_WORK_AND_COMPUTER.md)
- **原生联网：** `web_search` 和 `web_fetch` 是原生 Rust 工具。免密钥模式覆盖国内外主流引擎（`Bing CN`、`Bing`、`360 搜索`、`百度`、`搜狗`、`Yahoo`、`Mojeek`、`DuckDuckGo HTML/Lite` 与 `Wiby`）以及六个专用来源（Wikipedia、Crossref、GitHub 公开仓库、Hacker News、crates.io、Stack Overflow）。进程内共享健康与延迟账本会自动优先调用最快可用引擎，并自动跳过不可用、冷却、验证码或 `3xx`/`4xx` 引擎（绝不绕过验证码）。最多三条不同的免费查询可并发，各自独立按顺序尝试备用来源，并显示实际来源、相关度及部分/失败状态，而非推断目标不存在。明确选择自托管 SearXNG、Brave Search 或 Tavily 后，**只访问所选后端**；后两者需自行提供密钥。搜索遵循配置的网络路线，不转发模型凭据；全自动只对与当前要求相关、范围明确的合规网络读取免去额外确认。公开网页读取不执行脚本；可安全验证的 HTTP/HTTPS CONNECT 或 SOCKS5 路线固定已验证的公开数值地址，同时 TLS 校验原始站点名。拒绝不能安全确认的 PAC/WPAD、SOCKS5h 等代理路线，不静默绕过；改用浏览器需另行授权。[来源、代理行为和限制](docs/NATIVE_WEB_SEARCH.md)
- **多模态生成：** 在已添加服务商下自动识别（或在**设置 → 行为**手动指定）兼容模型后，顶级会话会自动挂载 `generate_image` 与 `generate_video`（兼容 OpenAI `/videos/generations`，支持直链/Base64 下载及异步任务轮询）。
- **设置 → 技能：** 选择**全局技能**或**项目技能**，项目页内可切换当前项目与指定 Agent。各范围按 Quench 原生与公共兼容分类；项目技能只供该项目使用，Agent 技能随角色跨项目生效。Quench 管理的技能可搜索、查看、新建、编辑、停用或删除；外部发现的源文件只读，可以查看和启停，不会改写来源文件。
- **设置 → MCP：** 可以搜索服务器、展开详情，或添加 stdio / Streamable HTTP 连接。每个连接都可编辑、启停、删除，可按需测试已启用的服务器。停用或删除会阻止已有会话再发起调用；要使用新启用或编辑后的工具，点**新建会话**。编辑同一连接时，凭据字段留空即可保留已存值，不会回显 HTTP 请求头或环境变量的值。[MCP 登录](docs/MCP_OAUTH.md)
- **外部工具：** 受支持的 MCP OAuth 授权只保存在本次运行的内存中。远程工作区通过已配置的主机和系统 `ssh` 客户端操作。桌面控制另需外部驱动、显式启用和操作系统授权。检测驱动不会截图，也不会授权输入。适用且已获授权时优先使用原生浏览器/桌面工具；兼容的视觉模型可接收实际截图像素，其他模型使用路径或结构化检查结果。[桌面驱动](docs/DELEGATED_WORK_AND_COMPUTER.md)

## 架构与项目来源

桌面调用链：`quench-ui → TokioAgentBridge → AgentRuntime → 模型接口 / 工具`。CLI 和评测程序直接调用不依赖 GUI 的内核。运行时用带类型的事件传回进展；会话的 JSONL 日志与元数据索引负责恢复对话、工具结果及已记录的进度。

| 工作区 crate | 负责什么 |
|---|---|
| [quench-ui](crates/quench-ui) | 原生桌面界面、虚拟化对话列表、审批、设置和多会话桥接。UI 调用 core，不直接依赖工具 crate。 |
| [quench-core](crates/quench-core) | 智能体循环、委派、会话、压缩、凭据及配置。包含四种[模型协议适配器](crates/quench-core/src/llm)：OpenAI Chat Completions、OpenAI Responses、Anthropic Messages 和 Gemini。具体能力取决于服务端和模型 ID。 |
| [quench-tools](crates/quench-tools) | 工作区路径检查、工具注册、文件与命令工具、Git 工作树、原生联网客户端及可选集成。 |
| [quench-cli](crates/quench-cli) | 基于 `ratatui` 的全屏交互式 TUI（复用桌面端多服务商配置）、`--print` 单次输出模式、纯 ANSI REPL 回退、审批、取消及本地 `skills`/`prefs` 命令。 |
| [quench-eval](crates/quench-eval) | 隔离的代码任务、测试执行和 JSON/Markdown 评分报告。 |

**Quench 用到了哪些项目？** 下面区分编译依赖、算法移植、随包数据、外部程序和设计参考。仅参考某个项目的交互，不代表安装或运行了那个项目。

| 关系 | 技术或项目 | 在 Quench 中的用途 |
|---|---|---|
| 桌面编译依赖 | [GPUI Kit](https://docs.rs/gpui-kit/0.11.0/gpui_kit/)、GPUI、gpui-component、[Lucide](https://lucide.dev/) | GPUI 绘制工作台，GPUI Kit 提供组件和图标资源。Lucide 图标经[统一的 Rust 封装](crates/quench-ui/src/icons.rs)使用。桌面外壳不是 Electron，也不是 Tauri。 |
| 内嵌浏览器 | [Wry](https://github.com/tauri-apps/wry) 与 Microsoft WebView2 | [Windows 的浏览器面板](crates/quench-ui/src/browser_host.rs)嵌入原生 WebView 子窗口。它不负责渲染对话或实现网页搜索；这里也不表示 Linux/macOS 有相同的内嵌浏览器能力。 |
| 终端界面 | [ratatui](https://ratatui.rs/)（`0.30.2`）、[crossterm](https://github.com/crossterm-rs/crossterm)（`0.29`）、`unicode-width`（`0.2`） | 驱动 `quench-cli` 的全屏终端界面、异步输入事件流（`event-stream`）与 CJK 双宽字符排版计算。 |
| 运行时与数据处理依赖 | [Tokio](https://tokio.rs/)、reqwest 配合 rustls、Serde/serde_json、`ignore`、`similar`、html5ever | 分别用于异步任务与取消、HTTP 和模型流响应、JSON 配置与日志、遵循忽略规则的搜索、差异生成及 HTML 解析。直接依赖见[工作区清单](Cargo.toml)，锁定版本及传递依赖见[锁文件](Cargo.lock)。 |
| 算法移植 | [billion-context](https://github.com/ranxianglei/billion-context) 和 [acp-kernel](https://github.com/ranxianglei/acp-kernel) | Quench 使用 billion-context 的 ACP 内核，通过 [Rust 移植](crates/quench-core/src/acp)实现分层上下文压缩、解压及归档检索，不需额外启动内核进程。见[上游许可及署名条款](https://github.com/ranxianglei/billion-context/blob/master/LICENSE)。 |
| 随包参考数据 | [models.dev](https://github.com/anomalyco/models.dev) | 从 PI-Desktop 分发的快照中选取部分模型上限、能力字段作为离线默认值，不含模型权重、密钥或价格。[来源及取值顺序](docs/MODEL_CATALOG.md) · [MIT 许可证声明](crates/quench-core/src/model_catalog/LICENSE.models.dev.txt) |
| 可选外部程序 | [Cua Driver](https://github.com/trycua/cua) | Quench 在 Rust 客户端中用 JSON 调用 `cua-driver`。上游驱动本身是独立的 Rust 程序，**不随包分发，也不会自动安装**。检测到可执行文件不等于验证了协议兼容性或系统权限。 |
| 设计参考，非运行依赖 | [PI-Desktop](https://github.com/vastsa/PI-Desktop)、[Dawn UI](https://github.com/csuyincs-creator/dawnui)、[dsh-free-search](https://github.com/DDDMUC/dsh-free-search) | 工作面板标签栏、会话清单和子任务详情参考 PI-Desktop，设置控件参考 Dawn UI 的视觉设计；桌面交互均用 Rust/GPUI 实现。dsh-free-search 是原生搜索的功能参考，各来源适配器由 Quench 自行实现。 |

## 编译与验证

无界面的 crate 使用当前稳定版 Rust；**GPUI 桌面使用 nightly**，与 [CI 配置](.github/workflows/ci.yml)一致。工作区采用 Rust 2024。Linux 桌面还需 X11/Wayland、图形、字体、音频和编译依赖，具体包名见同一工作流。

```sh
git clone https://github.com/clockclock1/Quench.git
cd Quench
cargo test --locked -p quench-tools -p quench-core -p quench-cli -p quench-eval
rustup toolchain install nightly
cargo +nightly run --locked -p quench-ui
```

| 验证项 | 命令 |
|---|---|
| 格式 | `cargo fmt --all -- --check` |
| 原生 UI 交互测试 | `cargo +nightly test --locked -p quench-ui --features ui-test-support --lib` |
| 列出评测任务（不请求模型） | `cargo run --locked -p quench-eval -- --list` |
| 运行一个评测（需要配置模型服务） | `cargo run --locked -p quench-eval -- --filter 01_bugfix_range_merge --max-steps 20 --out evals/results/smoke` |

[十个评测任务](evals/tasks)涵盖修复缺陷、跨文件重构、新增模块、修复失败测试及 Windows 换行处理；另有[扩展题库](evals/extended)与已归档的[实测评测数据](docs/BENCHMARKS.zh-CN.md)。离线测试使用本地测试数据，不能代表每个线上模型、搜索服务或外部驱动都已实测通过。Cargo 离线运行前需备好工具链和依赖缓存。另见[开发约定](AGENTS.md)和[由标签触发的发布流程](.github/workflows/release.yml)。

Quench 按 [Apache-2.0](LICENSE) 许可提供。第三方项目及随包数据保留各自的许可证，见[第三方声明](THIRD_PARTY_NOTICES.txt)。
