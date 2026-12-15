# Quench × PI-Desktop 完整对齐规格书（SPEC_PARITY_V2）

> 本文档为 Quench UI/UX 与功能全面对齐 PI-Desktop 的架构契约，严格服从根目录 [`AGENTS.md`](../AGENTS.md)。
> 任何实现均不得破坏既有红线：`quench-core`/`quench-tools` 零 GUI 依赖且不使用 `anyhow`；`quench-ui` 严禁依赖 `quench-tools`；所有颜色收敛至 `crates/quench-ui/src/theme.rs`（禁止散落 `rgb(...)`）；全 UI 零彩色系统 Emoji；新增状态机与归约逻辑必须在无 GPUI 依赖的 `state.rs` 中附带单元测试。

---

## Phase 1 — 中间 Agent 对话流与渲染质量重构（最高优先级）

### 1.1 代码语法高亮与 Markdown 排版修复
- **开启 `syntect` 高亮**：根 `Cargo.toml` 将 `gpui-kit` 升级为 `gpui-kit = { version = "0.11.0", features = ["syntect"] }`（纯 Rust `syntect` + `two-face`，零 C 编译器风险，全语言高亮）。
- **完善 `theme.rs` 中的 `apply_to_gpui` 与 `text_view_style`**：
  - 在 `apply_to_gpui` 中显式配置 `theme.colors` 的表格相关色彩（`table_head`、`table_head_foreground`、`table_row_border`、`table_even`、`table_hover`、`table_active`、`table_active_border`，按 `gpui-component 0.11.0` 实际字段名赋值），彻底解决深色模式下表头字色几乎看不见的问题。
  - 在 `text_view_style` 中：
    - 正确设置 `is_dark: tokens.mode.is_dark()`（此前遗漏导致始终为 `false`）；
    - 为 `table` 设置 `overflow.x = Some(gpui_kit::Overflow::Scroll)` 启用自适应列宽 + 窄视口横向滚动，并配清晰边框与单元格内边距（`table_head` / `table_cell`），彻底消除窄栏文字纵向裁切；
    - 通过 `heading_font_size` 将标题字号调谐为克制的阅读比例（H1 `1.32x`、H2 `1.18x`、H3 `1.08x`，不再巨型刺眼）；
    - 优化 `inline_code` 的背景与前景色（深浅主题均清晰可读、与正文明确区分）；
    - 优化代码块容器与头部栏：用全宽顶部标题栏（左侧语言名，右侧预览/复制按钮）替代悬浮在代码首行角落的小药丸。

### 1.2 单轮 Turn 连贯活动流与中间过渡语归约（`state.rs` + `timeline.rs`）
- **修复中间过渡语被拆成独立回答的缺陷**：
  - 在 `state.rs` 扩展 `TimelineBlock` / 辅助判定函数（如 `is_intermediate_assistant(items, index)`）：若一条 `AssistantMessage` 后面在同一 `turn_id` 内紧跟 `ToolCallCard`（即模型调用工具前的过渡说明，如“我会先读取这个文件。”），标记为**过程说明（intermediate commentary）**：
    - 视觉上以轻量次级正文融入活动流，**严禁**在它下面渲染 `↻ 重新生成 / ⎇ 分叉 / 📋 复制` 操作栏；
    - 仅在整轮 Turn 的**最终回答**底部渲染统一 Turn Footer。
- **统一 Turn Footer（对齐 PI-Desktop `chat_zh.webp`）**：
  - 在最终 `AssistantMessage` 底部展示：模型名称胶囊（如 `group/fast-deepseek-flash`）、实时/本轮环形上下文占比胶囊（或百分比指示）、耗时与 Token/估算费用，以及悬停/聚焦清晰可见的 `↻ / ⎇ / 📋` 操作按钮。
- **消除工具执行后等待期的“死空白”**：
  - 当会话处于 `busy`（`Thinking` / `ExecutingTool`）且当前最新一行不是正在流式输出文字的 `AssistantMessage` 时，在时间线末尾渲染实时活动指示行（`✦ 思考中 · Xs` 或 `✦ 正在处理...` 脉冲动画，若有流式 `reasoning` 预览则直接展示单行截断摘要，可点击展开）。
- **思考过程块轻量重绘**：
  - 废除厚重全宽深灰矩形框，改为 PI-Desktop 风格无框紧凑折叠行：`✦ 思考 · <前 60 字预览> ▾`（带轻量垂直间距，不再压在 H1 上），展开后带左侧细竖线与可滚动推理内容。
- **内联子代理并行拓扑卡片 & Turn 变更审阅卡**：
  - 当同一活动组包含 `task`（或 `spawn_subagent` / `session_create`）调用时，渲染结构化子代理编排卡片（主 Agent → 各 Worker 卡片，展示角色、状态点、摘要与点击查看右侧子代理面板入口）。
  - 升级 `TurnChangesCard`：列出本轮修改文件（`+N -M` 或增/改标记）、点击打开编辑器或直接在右侧抽屉查看 Diff。
- **修正 `↓ 回到底部` 悬浮按钮与左侧导览轨**：
  - `MessageScroller` 跳转按钮改为贴近底部边缘且不遮挡表格正文（如居中偏下小圆胶囊）；左侧 `turn_rail` 保持清晰悬停提示，并在会话数 >= 3 轮时即可使用。

### 1.3 Phase 1 验收门禁
- `cargo fmt --all -- --check` 0 错误
- `cargo clippy --workspace --all-targets -- -D warnings` 0 错误 0 警告
- `cargo test --workspace` 全绿（含新增 `state.rs` / `timeline.rs` 单测：中间过渡语识别、Turn Footer 归属、活动等待态、主题 `is_dark` 与表头对比度校验）
- CUA 实机截图验收：真实连接本地模型发送带标题 + 表格 + Rust 代码块 + 工具调用的对话，确认代码有真实多色语法高亮、表头清晰且窄栏不裁切、中间过渡语不出现孤立操作栏、等待态有实时思考提示。

---

## Phase 2 — 全窗口 Settings Studio 与 Wave 1–7 后端全量接线

### 2.1 全窗口设置视图（对齐 PI-Desktop `model_zh.webp` / `plugins_zh.webp`）
- 将设置从 `920×660` 居中弹窗升级为**全窗口独立 Settings Studio**（保留 `Esc` 或左上角 `< 返回应用` 一键切回聊天工作台，不丢当前会话状态）。
- 左侧固定宽 `240px` 设置导航栏：
  - 顶部 `< 返回应用` + 全局「搜索设置…」实时过滤输入框；
  - 4 大分组导航：
    - **偏好**：常规与外观（主题/语言/字号/关闭到托盘/保持唤醒）、AI 与思考（思考显示/默认推理强度/联网搜索后端/动态工具预算/默认生图模型与尺寸/语音与本地 Whisper）、快捷键
    - **智能体**：模型配置（默认模型卡 + AI 服务卡片列表 + 双栏添加/编辑服务弹窗 + 厂商账户 + TLS/调优/排序）、指令与自定义模式、技能与市场（已安装 + Skill 市场）、MCP 与市场（已安装 + 单工具开关 + OAuth + MCP 市场）、子代理、扩展与插件市场（已安装 + 插件市场 + 权限确认 + 后台服务）
    - **工作区**：项目管理（项目列表 + Git Clone + 默认工作区）、项目记忆与指令、会话导入（自动扫描 Claude/Cursor/Codex/PI-Desktop 会话并导入）
    - **系统**：网络与云同步（HTTP/SOCKS5 代理 + 本地凭证库 + 本地/S3/R2 加密云同步 + 数据目录迁移）、定时任务与远程（修正错误标签 + 5 段 Cron + Run History + LAN WebUI 二维码与已配对设备表 + SSH 远程主机探活与会话）、工具权限与安全（工具权限矩阵 + 回合权限上限 + 工作区外路径授权）、编辑器与更新（外部编辑器 + 版本信息 + 一键检查/下载校验并安装更新）。
- 彻底打通 `BridgeCommand` / `BridgeEvent` 与 `quench-core` Wave 1–7 全部后端模块，消除上表所有 `0` 引用项。

### 2.2 Phase 2 验收门禁
- 全量 `fmt` / `clippy -D warnings` / `cargo test --workspace` 全绿；
- 静态核查确认 `marketplace`、`plugin_runtime`、`S3SyncConfig`、`relocate_data_directory`、`web_search_backend`、`tool_budget`、`turn_permission_ceiling`、`external_path_grants`、`ImageGenConfig`、`WhisperConfig`、`provider_tls`、`provider_tuning`、`vendor_accounts`、`discover_external_sessions`、`ProjectStore`、`clone_git_repo`、`download_and_verify_release`、`close_to_tray`、`export_session_markdown`、`WebUiQr` 均已真实接入 UI；
- CUA 实机逐页截图验收。

---

## Phase 3 — 主工作台、侧栏、输入框与右侧面板精修

### 3.1 输入框与交互补齐
- 窄视口（右侧面板开启）下底栏控件自适应折叠/紧凑显示，不再丢掉工作区目录名或模型名；
- 在输入框底栏加入实体 **麦克风录制（Mic）** 按钮（直接联动 `quench-core::voice` 录音与转写）及粘贴/附件缩略图条。

### 3.2 右侧工作台升级
- 修复顶栏 Tab 溢出截断问题，确保 `变更 / 文件 / 分支隔离 / 子代理 / 浏览器 / 终端`（含插件 `ui.view`）清晰可切换；
- 「文件」Tab 升级为左文件树 + 右内容查看/内嵌编辑与 Markdown 预览切换（对齐 PI-Desktop `home.webp`）。

### 3.3 侧边栏与全局入口
- 左侧边栏完善「独立会话 / 项目置顶星标 / 按日期分组折叠与加载更多」；
- 侧栏底部增加与 PI-Desktop 对齐的快捷入口（设置、扩展中心、通知中心、会话导出 Markdown、版本与更新徽标）。

### 3.4 Phase 3 验收门禁
- 全量 `fmt` / `clippy -D warnings` / `cargo test --workspace` 全绿；
- CUA 全链路实机交互验收（宽屏 + 开右侧面板窄屏 + 真实发消息 + 切设置 + 开文件预览）。
