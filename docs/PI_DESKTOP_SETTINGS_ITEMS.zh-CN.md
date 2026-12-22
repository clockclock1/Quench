# PI Desktop 设置选项对照

基线：[PI Desktop fc9ace4](https://github.com/vastsa/pi-desktop/commit/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216)。Quench 以 Windows 本地实现为准；桌面布局相似并不代表后端功能相同。

| 页面 | Quench 已实现或部分对齐 | 未添加或不同 |
| --- | --- | --- |
| [外观](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/pages/AppearanceSettings.tsx#L48) | 主题、语言、字型/字号及侧栏模块已接线。新配置默认运行指示关、每页 10；旧配置保持。 | 界面及回复字号现有四个同值预设与数值滑块；未照搬启动媒体、系统主题跟随和 macOS 透明选项。 |
| [对话](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/pages/ConversationSettings.tsx#L39) | 思考、自动折叠、上下文使用量/剩余量、回车发送；完成过程默认折叠。 | 已增加命令工具优先及链接打开目标；独立子智能体样式、上下文策略及大段粘贴仍有差异。 |
| [快捷键](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/KeyboardShortcutsSection.tsx#L94) | 新建 Ctrl+N、搜索 Ctrl+K、侧栏 Ctrl+B、设置 Ctrl+,、工作面板 Ctrl+J 等共有命令；保留自定义。 | 新增单项解绑/恢复及 Windows F11 全屏；只显示已绑定的真实操作，保留 Quench 的 Esc 停止和关闭行为。 |
| [语音](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/voice/LiveVoiceSettings.tsx#L117) | 麦克风默认关闭；选择本地 Whisper 或已配置供应商，录音转写后插入草稿。 | 无 PI 的实时双向音频、声音选择或实时通话绑定。 |
| [行为](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/pages/AgentBehaviorSettings.tsx#L31) | 新会话默认 Agent/询问；自动归档默认关，7/14/30 天可选，原选择 90 天保留；Computer Use 有独立开关。 | PI Shell 选择、前台热身、后台继续、代码模式、无限重试与专用模型绑定未等价；不更改现有会话权限。 |
| [模型](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/ModelConfigPage.tsx#L450) | 真实供应商编辑、连接测试、模型发现、激活和 TLS/mTLS。 | PI 支持的协议和账户 OAuth、目录导入不能靠换标签补齐。 |
| [指令](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/agent-sections.tsx#L39) | 全局指令显式保存并追加（16 KiB 限制）；项目指令交给编辑器，项目记忆可单独编辑保存。 | 不同项目编辑方式保留；不扩大任意文件写入。 |
| [技能](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/AgentSkillsPage.tsx#L651) | 本地 Markdown 技能发现、创建/编辑和启用。 | PI 的内置/全局/项目经理、第三方工具导入及逐作用域状态不等同于全局禁用列表。 |
| [MCP](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/AgentMcpPage.tsx#L721) | 全局 stdio/HTTP、测试和启停、导入及 OAuth 配置；新会话采用新注册表。 | 未伪造项目级覆盖和迁移；外部 OAuth 账户未在本次使用。 |
| [子智能体](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/AgentSubagentsPage.tsx#L282) | 内置角色来自 Quench 的运行时，可按角色搜索、启停并查看职责与权限；自定义角色可新增、编辑模型和备用模型。支持设置最大委派层数。 | 非 PI 插件的独立跨会话编排。 |
| [模式](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/modes/ModesSettingsPage.tsx#L409) | Mode/Prompt 分开，切换保留草稿；内置执行模式只读展示；工作区模式可编辑，用户模式可复制为新工作区模式。 | 内置非可复制脚本；不照搬 bundle 多文档协议，不添加无效的每模式 Skills/Subagents。 |
| [项目](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/pages/ProjectsPage.tsx#L333) | 本地登记、搜索、打开、固定、归档/恢复、克隆、移除；显示名称可从侧栏修改。 | 不把本地单目录包装为 PI 多目录/远程项目；排序和部分编辑入口仍有出入。 |
| [系统](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/pages/SystemSettings.tsx#L32) | 代理、LAN 配对与设备、存储清理迁移、唤醒和显示保护默认关闭、窗口关闭和通知。 | 不导入个人浏览器 Cookie。 |
| [云同步](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/ConfigSyncPage.tsx#L436) | 当前为手动加密 S3 备份/恢复及保管库。 | 无 PI 后台双向同步、冲突预览或版本历史。 |
| [远程主机](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/components/settings/RemoteHostsPage.tsx#L402) | SSH 主机清单和连接验证。 | 不是 PI Agent Host 的配对、部署、远端会话生命周期。 |
| [信息](https://github.com/vastsa/pi-desktop/blob/fc9ace4b93dc4c111cc7b2003ddbb8b3a0c14216/apps/desktop/src/features/settings/pages/AboutSettings.tsx#L42) | 版本、真实检查并校验更新、发布说明及反馈。 | PI 的首次引导、更新卡和部分日志入口未复刻。 |

**扩展**：Quench 的计划任务、导入、编辑器仍有真实入口；PI 的插件和计划任务有独立工作区页面，不能因入口名字一样就视为等价。

**本地实现入口**：crates/quench-ui/src/views/ 下的 settings.rs、settings_studio.rs、settings_management.rs、settings_system.rs；实际行为与持久化见 app.rs、bridge.rs 和 crates/quench-core/src/settings.rs。

## 本轮实测补充（2026-12-18）

- **外观**：新增真正作用于界面的界面字号和独立回复字号，参考 PI 的 85% / 100% / 115% / 125% 四个预设、80%–150% 范围、2.5% 步进。新配置默认 100%，回复未单独设定时跟随界面；旧配置的用户消息与回复字号保留原义。实际截图和重启验证通过。系统主题跟随、自选开机动画、专属主题字体库仍不同。
- **对话**：真实的「命令工具优先／全折叠」、「剩余／已用」和 Windows「内置浏览器／系统浏览器」设置；保留 Quench 的上下文显示总开关和思考隐私行为。内置浏览器通过了独立的本地 HTTP 回执；系统浏览器偏好已重启读回但未实际启动用户浏览器；大段粘贴阈值、其他子智能体布局和 PI 上下文策略未添加空控件。
- **行为**：会话默认值与会话归档独立，用真实下拉框；保留已有 90 天值而不推荐为新默认。实窗将旧 90 天改为 14 天并验证重启；将默认模式切成规划时，打开的智能体会话和每次询问权限不变。Quench 专有推理默认和执行能力仍保留，不伪装成 PI 的执行选项。
- **快捷键**：导航／智能体／窗口三组，现有真实操作可单项修改、解绑、恢复和全部重置；Windows F11 实测能切换全屏。撤销了保留键冲突,未开放未接入指令的绑定。保留 Esc 的原有停止和关闭语义。
- **模式**：模式配置与实际提示词分开；草稿跨页保留，内置模式保持只读。另存副本、修改、保存并重新打开已在隔离文件验证；PI 的完整模式 bundle、Subagents 和 Skills 子页仍不等同。
- **默认值与范围**：不重置现有设置、不输出可能包含凭据的配置、不改模型协议、沙箱或审批逻辑。按相同尺寸、主题、语言、页面和合成数据核对截图；没有覆盖的项目继续按上表区分。
