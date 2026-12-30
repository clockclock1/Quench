//! Automatic OS / settings localization for `quench-cli` TUI.
//!
//! Resolves locale in order: `QUENCH_LANG` env override → saved desktop `settings.language`
//! (when explicit) → OS user locale (`GetUserDefaultLocaleName` on Windows,
//! `LC_ALL`/`LC_MESSAGES`/`LANG` on Unix) → English fallback.

use quench_core::{AgentMode, AgentState, PermissionMode, ThinkingLevel, WorkPhase};

/// Supported TUI interface languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TuiLocale {
    #[default]
    En,
    ZhCn,
    ZhTw,
}

impl TuiLocale {
    /// Detects the active locale using environment override, saved desktop preference, and OS.
    pub fn detect(saved_setting: Option<&str>) -> Self {
        if let Ok(env_val) = std::env::var("QUENCH_LANG")
            && let Some(loc) = Self::from_tag(&env_val)
        {
            return loc;
        }
        if let Some(saved) = saved_setting
            && let Some(loc) = Self::from_tag(saved)
        {
            return loc;
        }
        if let Some(os_tag) = detect_os_locale_tag()
            && let Some(loc) = Self::from_tag(&os_tag)
        {
            return loc;
        }
        Self::En
    }

    /// Parses a BCP-47 / POSIX locale tag (e.g. `"zh-CN"`, `"zh_TW.UTF-8"`, `"en-US"`).
    pub fn from_tag(raw: &str) -> Option<Self> {
        let norm = raw
            .trim()
            .split('.')
            .next()
            .unwrap_or("")
            .replace('_', "-")
            .to_ascii_lowercase();
        if norm.is_empty() || norm == "auto" || norm == "c" || norm == "posix" {
            return None;
        }
        if norm.starts_with("zh-tw")
            || norm.starts_with("zh-hk")
            || norm.starts_with("zh-mo")
            || norm.starts_with("zh-hant")
        {
            return Some(Self::ZhTw);
        }
        if norm == "zh" || norm.starts_with("zh-") {
            return Some(Self::ZhCn);
        }
        if norm == "en" || norm.starts_with("en-") {
            return Some(Self::En);
        }
        None
    }

    #[inline]
    pub fn pick<'a>(self, en: &'a str, zh_cn: &'a str, zh_tw: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::ZhCn => zh_cn,
            Self::ZhTw => zh_tw,
        }
    }

    pub fn agent_mode(self, mode: AgentMode) -> &'static str {
        match mode {
            AgentMode::Agent => self.pick("AGENT", "智能体", "智能體"),
            AgentMode::Plan => self.pick("PLAN", "计划", "計劃"),
            AgentMode::Goal => self.pick("GOAL", "目标", "目標"),
        }
    }

    pub fn permission_mode(self, mode: PermissionMode) -> &'static str {
        match mode {
            PermissionMode::Ask => self.pick("ASK", "询问", "詢問"),
            PermissionMode::AcceptEdits => self.pick("EDITS", "允许编辑", "允許編輯"),
            PermissionMode::Auto => self.pick("AUTO", "自动", "自動"),
        }
    }

    pub fn thinking_level(self, level: ThinkingLevel) -> &'static str {
        match level {
            ThinkingLevel::Off => self.pick("off", "关", "關"),
            ThinkingLevel::Minimal => self.pick("min", "极低", "極低"),
            ThinkingLevel::Low => self.pick("low", "低", "低"),
            ThinkingLevel::Medium => self.pick("med", "中", "中"),
            ThinkingLevel::High => self.pick("high", "高", "高"),
            ThinkingLevel::XHigh => self.pick("xhigh", "极高", "極高"),
            ThinkingLevel::Max => self.pick("max", "最大", "最大"),
        }
    }

    pub fn agent_state(self, state: AgentState) -> &'static str {
        match state {
            AgentState::Thinking => self.pick("thinking", "思考中", "思考中"),
            AgentState::AwaitingApproval => self.pick("approval", "待审批", "待審批"),
            AgentState::ExecutingTool => self.pick("tool", "工具执行", "工具執行"),
            AgentState::Cancelling => self.pick("stopping", "停止中", "停止中"),
            AgentState::Idle => self.pick("idle", "空闲", "閒置"),
        }
    }

    pub fn work_phase(self, phase: WorkPhase) -> &'static str {
        match phase {
            WorkPhase::Queued => self.pick("Queued", "排队", "排隊"),
            WorkPhase::Running => self.pick("Running", "运行中", "執行中"),
            WorkPhase::Blocked => self.pick("Blocked", "受阻", "受阻"),
            WorkPhase::Returned => self.pick("Done", "完成", "完成"),
            WorkPhase::Failed => self.pick("Failed", "失败", "失敗"),
            WorkPhase::Cancelled => self.pick("Cancelled", "已取消", "已取消"),
            WorkPhase::Unconfirmed => self.pick("Unconfirmed", "未确认", "未確認"),
            WorkPhase::Limited => self.pick("Limited", "已限额", "已限額"),
        }
    }

    pub fn slash_description(self, name: &str) -> &'static str {
        match name {
            "/help" => self.pick(
                "Show keyboard shortcuts and commands",
                "显示键盘快捷键与命令说明",
                "顯示鍵盤快捷鍵與指令說明",
            ),
            "/model" => self.pick(
                "Switch provider / model interactively",
                "交互式切换服务商 / 模型",
                "互動式切換服務商 / 模型",
            ),
            "/resume" => self.pick(
                "Resume a saved session in this workspace",
                "恢复此工作区保存的会话",
                "恢復此工作區儲存的會話",
            ),
            "/new" => self.pick(
                "Start a fresh persisted session",
                "新建一个持久化会话",
                "新建一個持久化會話",
            ),
            "/compact" => self.pick(
                "Compact conversation history into summary",
                "将对话历史压缩为摘要",
                "將對話歷史壓縮為摘要",
            ),
            "/mode" => self.pick("Switch operating mode", "切换运行模式", "切換執行模式"),
            "/permission" => self.pick(
                "Switch approval policy",
                "切换工具审批策略",
                "切換工具審批策略",
            ),
            "/thinking" => self.pick(
                "Adjust reasoning effort level",
                "调整思考推理强度",
                "調整思考推理強度",
            ),
            "/todos" => self.pick(
                "Toggle live checklist panel",
                "开关任务清单侧栏",
                "開關任務清單側欄",
            ),
            "/agents" => self.pick(
                "Toggle subagent runs panel",
                "开关子代理侧栏",
                "開關子代理側欄",
            ),
            "/skills" => self.pick(
                "List discovered workspace & user skills",
                "查看已发现的工作区与全局技能",
                "檢視已發現的工作區與全域技能",
            ),
            "/cost" => self.pick(
                "Show context window, token & cost breakdown",
                "查看上下文占用、token 与费用明细",
                "檢視上下文佔用、token 與費用明細",
            ),
            "/context" => self.pick(
                "Inspect current context window usage & breakdown",
                "检查当前上下文窗口占用与组成明细",
                "檢查目前上下文視窗佔用與組成明細",
            ),
            "/copy" => self.pick(
                "Copy the latest assistant reply as Markdown",
                "复制最新一条回复为 Markdown",
                "複製最新一條回覆為 Markdown",
            ),
            "/attach" => self.pick(
                "Attach a local file or image to the next prompt",
                "将本地文件或图片附加到下一条消息",
                "將本機檔案或圖片附加到下一則訊息",
            ),
            "/detach" => self.pick(
                "Clear all pending file and image attachments",
                "清空所有待发送的文件与图片附件",
                "清空所有待傳送的檔案與圖片附件",
            ),
            "/theme" => self.pick(
                "Switch color theme (interactive picker, name, or next)",
                "切换配色主题（交互选择、指定名称或 next 轮换）",
                "切換配色主題（互動選擇、指定名稱或 next 輪換）",
            ),
            "/settings" => self.pick(
                "Show or reload settings synced from desktop UI",
                "查看或重载与桌面端同步的设置",
                "檢視或重載與桌面端同步的設定",
            ),
            "/update" => self.pick(
                "Check, download, or apply Quench updates",
                "检查、下载或安装 Quench 更新",
                "檢查、下載或安裝 Quench 更新",
            ),
            "/clear" => self.pick(
                "Clear the viewport transcript (history kept)",
                "清空当前屏幕内容（保留历史记录）",
                "清空目前畫面內容（保留歷史記錄）",
            ),
            "/quit" => self.pick("Exit Quench", "退出 Quench", "結束 Quench"),
            _ => "",
        }
    }

    pub fn coding_agent_subtitle(self) -> &'static str {
        self.pick(
            " - Coding Agent TUI",
            " - 原生编程智能体 TUI",
            " - 原生程式設計智能體 TUI",
        )
    }

    pub fn label_workspace(self) -> &'static str {
        self.pick("Workspace  ", "工作区     ", "工作區     ")
    }

    pub fn label_model(self) -> &'static str {
        self.pick("Model      ", "模型       ", "模型       ")
    }

    pub fn label_session(self) -> &'static str {
        self.pick("Session    ", "会话       ", "會話       ")
    }

    pub fn no_api_key_hint(self) -> &'static str {
        self.pick(
            "No API key configured. Run /model or set QUENCH_API_KEY.",
            "未配置 API 密钥，请运行 /model 或设置 QUENCH_API_KEY。",
            "未設定 API 金鑰，請執行 /model 或設定 QUENCH_API_KEY。",
        )
    }

    pub fn welcome_tips(self, sep: &str) -> String {
        match self {
            Self::En => format!(
                "    Tips: / commands{sep}@ files{sep}Shift+Tab perm{sep}Ctrl+G todos{sep}/help"
            ),
            Self::ZhCn => {
                format!("    提示：/ 命令{sep}@ 文件{sep}Shift+Tab 权限{sep}Ctrl+G 清单{sep}/help")
            }
            Self::ZhTw => {
                format!("    提示：/ 指令{sep}@ 檔案{sep}Shift+Tab 權限{sep}Ctrl+G 清單{sep}/help")
            }
        }
    }

    pub fn thinking_hdr(self) -> &'static str {
        self.pick("Thinking", "思考中", "思考中")
    }

    pub fn thought_hdr(self) -> &'static str {
        self.pick("Thought", "思考过程", "思考過程")
    }

    pub fn chars_label(self) -> &'static str {
        self.pick("chars", "字", "字")
    }

    pub fn more_lines(self, n: usize) -> String {
        match self {
            Self::En => format!("({n} more lines)"),
            Self::ZhCn => format!("（还有 {n} 行）"),
            Self::ZhTw => format!("（還有 {n} 行）"),
        }
    }

    pub fn applied(self) -> &'static str {
        self.pick("applied", "已应用", "已套用")
    }

    pub fn rejected(self) -> &'static str {
        self.pick("rejected", "已拒绝", "已拒絕")
    }

    pub fn error_prefix(self) -> &'static str {
        self.pick("error", "错误", "錯誤")
    }

    pub fn scroll_badge(self, up: &str, lines: usize) -> String {
        match self {
            Self::En => format!(" {up} {lines} lines (End) "),
            Self::ZhCn => format!(" {up} 向上 {lines} 行 (End 回底) "),
            Self::ZhTw => format!(" {up} 向上 {lines} 行 (End 回底) "),
        }
    }

    pub fn checklist_title(self, done: usize, total: usize) -> String {
        match self {
            Self::En => format!(" Checklist ({done}/{total}) "),
            Self::ZhCn => format!(" 任务清单 ({done}/{total}) "),
            Self::ZhTw => format!(" 任務清單 ({done}/{total}) "),
        }
    }

    pub fn subagents_title(self, count: usize) -> String {
        match self {
            Self::En => format!(" Subagents ({count}) "),
            Self::ZhCn => format!(" 子代理 ({count}) "),
            Self::ZhTw => format!(" 子代理 ({count}) "),
        }
    }

    pub fn no_todos(self) -> &'static str {
        self.pick("No checklist items yet.", "暂无任务项。", "尚無任務項。")
    }

    pub fn no_subagents(self) -> &'static str {
        self.pick(
            "No subagent runs yet.",
            "暂无子代理任务。",
            "尚無子代理任務。",
        )
    }

    pub fn steps_tools(self, steps: u32, tools: u32) -> String {
        match self {
            Self::En => format!("  steps {steps} / tools {tools}"),
            Self::ZhCn => format!("  步数 {steps} / 工具 {tools}"),
            Self::ZhTw => format!("  步數 {steps} / 工具 {tools}"),
        }
    }

    pub fn composer_busy_title(self) -> &'static str {
        self.pick(
            " Queue follow-up (Ctrl+C stop) ",
            " 排队追问 (Ctrl+C 停止) ",
            " 排隊追問 (Ctrl+C 停止) ",
        )
    }

    pub fn composer_idle_title(self, sep: &str) -> String {
        match self {
            Self::En => format!(" Message{sep}/ commands{sep}@ files "),
            Self::ZhCn => format!(" 输入消息{sep}/ 命令{sep}@ 文件 "),
            Self::ZhTw => format!(" 輸入訊息{sep}/ 指令{sep}@ 檔案 "),
        }
    }

    pub fn composer_ctrl_send_title(self, sep: &str) -> String {
        match self {
            Self::En => format!(" Enter newline{sep}Alt+Enter send{sep}/ commands "),
            Self::ZhCn => format!(" Enter 换行{sep}Alt+Enter 发送{sep}/ 命令 "),
            Self::ZhTw => format!(" Enter 換行{sep}Alt+Enter 發送{sep}/ 指令 "),
        }
    }

    pub fn composer_placeholder(self) -> &'static str {
        self.pick(
            "Ask Quench to inspect, edit, or run tests",
            "让 Quench 排查代码、修改文件或运行测试",
            "讓 Quench 排查程式碼、修改檔案或執行測試",
        )
    }

    pub fn status_ready(self) -> &'static str {
        self.pick("ready", "就绪", "就緒")
    }

    pub fn status_ctx(self) -> &'static str {
        self.pick("ctx", "上下文", "上下文")
    }

    pub fn status_todos(self) -> &'static str {
        self.pick("todos", "清单", "清單")
    }

    pub fn status_hint_pairs_full(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::En => &[
                ("Shift+Tab", "perm"),
                ("Ctrl+O", "tools"),
                ("Ctrl+T", "think"),
                ("Ctrl+C", "stop"),
            ],
            Self::ZhCn => &[
                ("Shift+Tab", "权限"),
                ("Ctrl+O", "工具"),
                ("Ctrl+T", "思考"),
                ("Ctrl+C", "停止"),
            ],
            Self::ZhTw => &[
                ("Shift+Tab", "權限"),
                ("Ctrl+O", "工具"),
                ("Ctrl+T", "思考"),
                ("Ctrl+C", "停止"),
            ],
        }
    }

    pub fn status_hint_pairs_compact(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::En => &[("Shift+Tab", "perm"), ("Ctrl+C", "stop")],
            Self::ZhCn => &[("Shift+Tab", "权限"), ("Ctrl+C", "停止")],
            Self::ZhTw => &[("Shift+Tab", "權限"), ("Ctrl+C", "停止")],
        }
    }

    pub fn workbar_agents(self, count: usize) -> String {
        match self {
            Self::En => format!("agents {count}"),
            Self::ZhCn => format!("子代理 {count}"),
            Self::ZhTw => format!("子代理 {count}"),
        }
    }

    pub fn workbar_toggle_hint(self) -> &'static str {
        self.pick("Ctrl+G panel ", "Ctrl+G 面板 ", "Ctrl+G 面板 ")
    }

    pub fn popup_commands(self) -> &'static str {
        self.pick("Commands", "命令", "指令")
    }

    pub fn popup_files(self) -> &'static str {
        self.pick("Files", "文件", "檔案")
    }

    pub fn popup_workspace_file(self) -> &'static str {
        self.pick("workspace file", "工作区文件", "工作區檔案")
    }

    pub fn popup_pick(self) -> &'static str {
        self.pick("Tab/Enter pick", "Tab/Enter 选择", "Tab/Enter 選擇")
    }

    pub fn popup_insert(self) -> &'static str {
        self.pick("Tab/Enter insert", "Tab/Enter 插入", "Tab/Enter 插入")
    }

    pub fn approval_word(self) -> &'static str {
        self.pick("Approval", "审批", "審批")
    }

    pub fn approval_recovered(self) -> &'static str {
        self.pick(
            "Recovered tool proposals",
            "已恢复的工具提议",
            "已恢復的工具提議",
        )
    }

    pub fn approval_options(self) -> [&'static str; 4] {
        match self {
            Self::En => [
                "[y] Approve once",
                "[s] Approve for session",
                "[n] Reject",
                "[r] Reject with reason",
            ],
            Self::ZhCn => [
                "[y] 仅允许一次",
                "[s] 本会话允许",
                "[n] 拒绝",
                "[r] 拒绝并说明原因",
            ],
            Self::ZhTw => [
                "[y] 僅允許一次",
                "[s] 本會話允許",
                "[n] 拒絕",
                "[r] 拒絕並說明原因",
            ],
        }
    }

    pub fn approval_reason(self) -> &'static str {
        self.pick(" Reason: ", " 原因：", " 原因：")
    }

    pub fn approval_lines(self, start: usize, end: usize, total: usize) -> String {
        match self {
            Self::En => format!(" lines {start}-{end}/{total} (PgUp/PgDn/Home/End) "),
            Self::ZhCn => format!(" 第 {start}-{end}/{total} 行 (PgUp/PgDn/Home/End) "),
            Self::ZhTw => format!(" 第 {start}-{end}/{total} 行 (PgUp/PgDn/Home/End) "),
        }
    }

    pub fn help_title(self, sep: &str, range: Option<(usize, usize, usize)>) -> String {
        match (self, range) {
            (Self::En, Some((s, e, t))) => {
                format!(" Quench TUI{sep}Help {s}-{e}/{t} (Up/Down/PgDn{sep}Esc close) ")
            }
            (Self::ZhCn, Some((s, e, t))) => {
                format!(" Quench TUI{sep}帮助 {s}-{e}/{t} (Up/Down/PgDn{sep}Esc 关闭) ")
            }
            (Self::ZhTw, Some((s, e, t))) => {
                format!(" Quench TUI{sep}說明 {s}-{e}/{t} (Up/Down/PgDn{sep}Esc 關閉) ")
            }
            (Self::En, None) => format!(" Quench TUI{sep}Help (Esc close) "),
            (Self::ZhCn, None) => format!(" Quench TUI{sep}帮助 (Esc 关闭) "),
            (Self::ZhTw, None) => format!(" Quench TUI{sep}說明 (Esc 關閉) "),
        }
    }

    pub fn help_shortcuts_hdr(self) -> &'static str {
        self.pick("Keyboard shortcuts", "键盘快捷键", "鍵盤快捷鍵")
    }

    pub fn help_shortcuts_rows(self) -> [&'static str; 5] {
        match self {
            Self::En => [
                "  Enter         Send / accept   Alt+Enter  Newline   Tab  Complete",
                "  Shift+Tab     Cycle perm      Ctrl+O     Tools     Ctrl+T  Thinking",
                "  Ctrl+G        Checklist/Agent PgUp/PgDn  Scroll    Ctrl+C  Copy/Stop/Quit",
                "  Ctrl+A/X/V    Select/Cut/Paste           Right-click Menu  Ctrl+End Bottom",
                "  Home/End      Popup/Modal top & bottom",
            ],
            Self::ZhCn => [
                "  Enter      发送/确认      Alt+Enter  换行     Tab      补全",
                "  Shift+Tab  切换权限       Ctrl+O     工具     Ctrl+T   思考",
                "  Ctrl+G     清单/子代理    PgUp/PgDn  翻页     Ctrl+C   复制/停止/退出",
                "  Ctrl+A/X/V 全选/剪切/粘贴 右键菜单   复制/粘贴 Ctrl+End 回到正文底部",
                "  Home/End   弹窗首尾",
            ],
            Self::ZhTw => [
                "  Enter      發送/確認      Alt+Enter  換行     Tab      補全",
                "  Shift+Tab  切換權限       Ctrl+O     工具     Ctrl+T   思考",
                "  Ctrl+G     清單/子代理    PgUp/PgDn  翻頁     Ctrl+C   複製/停止/結束",
                "  Ctrl+A/X/V 全選/剪下/貼上 右鍵選單   複製/貼上 Ctrl+End 回到正文底部",
                "  Home/End   彈窗首尾",
            ],
        }
    }

    pub fn help_commands_hdr(self) -> &'static str {
        self.pick("Slash commands", "斜杠命令", "斜線指令")
    }

    pub fn model_picker_title(self, sep: &str, pos: Option<(usize, usize)>) -> String {
        match (self, pos) {
            (Self::En, Some((cur, tot))) => {
                format!(" Switch Model / Provider {cur}/{tot} (PgUp/PgDn{sep}Esc close) ")
            }
            (Self::ZhCn, Some((cur, tot))) => {
                format!(" 切换模型 / 服务商 {cur}/{tot} (PgUp/PgDn{sep}Esc 关闭) ")
            }
            (Self::ZhTw, Some((cur, tot))) => {
                format!(" 切換模型 / 服務商 {cur}/{tot} (PgUp/PgDn{sep}Esc 關閉) ")
            }
            (Self::En, None) => format!(" Switch Model / Provider (Enter select{sep}Esc close) "),
            (Self::ZhCn, None) => format!(" 切换模型 / 服务商 (Enter 选择{sep}Esc 关闭) "),
            (Self::ZhTw, None) => format!(" 切換模型 / 服務商 (Enter 選擇{sep}Esc 關閉) "),
        }
    }

    pub fn session_picker_title(self, sep: &str, pos: Option<(usize, usize)>) -> String {
        match (self, pos) {
            (Self::En, Some((cur, tot))) => {
                format!(" Resume Session {cur}/{tot} (PgUp/PgDn{sep}Esc close) ")
            }
            (Self::ZhCn, Some((cur, tot))) => {
                format!(" 恢复会话 {cur}/{tot} (PgUp/PgDn{sep}Esc 关闭) ")
            }
            (Self::ZhTw, Some((cur, tot))) => {
                format!(" 恢復會話 {cur}/{tot} (PgUp/PgDn{sep}Esc 關閉) ")
            }
            (Self::En, None) => format!(" Resume Session (Enter open{sep}Esc close) "),
            (Self::ZhCn, None) => format!(" 恢复会话 (Enter 打开{sep}Esc 关闭) "),
            (Self::ZhTw, None) => format!(" 恢復會話 (Enter 開啟{sep}Esc 關閉) "),
        }
    }

    pub fn filter_label(self) -> &'static str {
        self.pick(" Filter: ", " 筛选：", " 篩選：")
    }

    pub fn no_matching_models(self) -> &'static str {
        self.pick("  No matching models.", "  无匹配模型。", "  無匹配模型。")
    }

    pub fn no_matching_sessions(self) -> &'static str {
        self.pick(
            "  No matching saved sessions.",
            "  无匹配的已保存会话。",
            "  無匹配的已儲存會話。",
        )
    }

    pub fn info_title(
        self,
        title: &str,
        sep: &str,
        range: Option<(usize, usize, usize)>,
    ) -> String {
        match (self, range) {
            (Self::En, Some((s, e, t))) => {
                format!(" {title} {s}-{e}/{t} (Up/Down/PgDn{sep}Esc close) ")
            }
            (Self::ZhCn, Some((s, e, t))) => {
                format!(" {title} {s}-{e}/{t} (Up/Down/PgDn{sep}Esc 关闭) ")
            }
            (Self::ZhTw, Some((s, e, t))) => {
                format!(" {title} {s}-{e}/{t} (Up/Down/PgDn{sep}Esc 關閉) ")
            }
            (Self::En, None) => format!(" {title} (Esc close) "),
            (Self::ZhCn, None) => format!(" {title} (Esc 关闭) "),
            (Self::ZhTw, None) => format!(" {title} (Esc 關閉) "),
        }
    }

    pub fn skills_title(self) -> &'static str {
        self.pick("Skills", "技能列表", "技能列表")
    }

    pub fn no_skills(self) -> &'static str {
        self.pick(
            "No skills discovered in this workspace or user home.",
            "当前工作区与用户目录中未发现可用技能。",
            "目前工作區與使用者目錄中未發現可用技能。",
        )
    }

    pub fn cost_title(self) -> &'static str {
        self.pick(
            "Context & Session Usage",
            "上下文与会话用量",
            "上下文與會話用量",
        )
    }

    pub fn settings_title(self) -> &'static str {
        self.pick(
            "Synced Settings (/settings reload)",
            "同步设置（/settings reload 重载）",
            "同步設定（/settings reload 重載）",
        )
    }

    pub fn settings_reloaded(self) -> &'static str {
        self.pick(
            "Reloaded settings from desktop configuration",
            "已从桌面端配置重新加载设置",
            "已從桌面端設定重新載入設定",
        )
    }

    pub fn settings_unavailable(self) -> &'static str {
        self.pick(
            "No saved desktop settings found",
            "未找到已保存的桌面端设置",
            "未找到已儲存的桌面端設定",
        )
    }

    pub fn steer_tag(self) -> &'static str {
        self.pick("[+steer]", "[+追问]", "[+追問]")
    }

    pub fn supplement_rejected_msg(self, reason: &str) -> String {
        match self {
            Self::En => format!("Supplement rejected: {reason}"),
            Self::ZhCn => format!("追问未生效：{reason}"),
            Self::ZhTw => format!("追問未生效：{reason}"),
        }
    }

    pub fn snapshot_summary(self, files: usize, ins: usize, del: usize) -> String {
        match self {
            Self::En => format!("{files} file(s) +{ins} -{del}"),
            Self::ZhCn => format!("{files} 个文件 +{ins} -{del}"),
            Self::ZhTw => format!("{files} 個檔案 +{ins} -{del}"),
        }
    }

    pub fn copied_last_reply(self) -> &'static str {
        self.pick(
            "Copied latest reply as Markdown",
            "已复制最新回复（Markdown）",
            "已複製最新回覆（Markdown）",
        )
    }

    pub fn no_reply_to_copy(self) -> &'static str {
        self.pick(
            "No assistant reply to copy yet",
            "暂无可复制的助手回复",
            "暫無可複製的助理回覆",
        )
    }

    pub fn unknown_pricing(self) -> &'static str {
        self.pick("unknown pricing", "未知单价", "未知單價")
    }

    pub fn esc_cancelling(self, ellipsis: &str) -> String {
        match self {
            Self::En => format!("Cancelling current turn{ellipsis}"),
            Self::ZhCn => format!("正在取消当前轮次{ellipsis}"),
            Self::ZhTw => format!("正在取消目前輪次{ellipsis}"),
        }
    }

    pub fn ctrl_c_exit(self) -> &'static str {
        self.pick(
            "Press Ctrl+C again to exit",
            "再按一次 Ctrl+C 退出",
            "再按一次 Ctrl+C 結束",
        )
    }

    pub fn tool_output_toggle(self, expanded: bool) -> &'static str {
        if expanded {
            self.pick(
                "Tool outputs: expanded",
                "工具输出：已展开",
                "工具輸出：已展開",
            )
        } else {
            self.pick("Tool outputs: compact", "工具输出：精简", "工具輸出：精簡")
        }
    }

    pub fn thinking_toggle(self, expanded: bool) -> &'static str {
        if expanded {
            self.pick(
                "Thinking blocks: expanded",
                "思考块：已展开",
                "思考塊：已展開",
            )
        } else {
            self.pick(
                "Thinking blocks: collapsed",
                "思考块：已折叠",
                "思考塊：已摺疊",
            )
        }
    }

    pub fn viewport_cleared(self) -> &'static str {
        self.pick(
            "Viewport cleared (session history preserved)",
            "已清空视口（会话历史已保留）",
            "已清空視口（會話歷史已保留）",
        )
    }

    pub fn compacting_notice(self, ellipsis: &str) -> String {
        match self {
            Self::En => format!("Compacting conversation history{ellipsis}"),
            Self::ZhCn => format!("正在压缩对话历史{ellipsis}"),
            Self::ZhTw => format!("正在壓縮對話歷史{ellipsis}"),
        }
    }

    pub fn compacted_msg(self, before: usize, after: usize, arrow: &str) -> String {
        match self {
            Self::En => format!("Compacted conversation: {before} {arrow} {after} messages"),
            Self::ZhCn => format!("对话已压缩：{before} {arrow} {after} 条消息"),
            Self::ZhTw => format!("對話已壓縮：{before} {arrow} {after} 則訊息"),
        }
    }

    pub fn turn_cancelled(self) -> &'static str {
        self.pick("Turn cancelled.", "当前轮次已取消。", "目前輪次已取消。")
    }

    pub fn model_interrupted(self) -> &'static str {
        self.pick(
            "Model step interrupted; previous tool results preserved. Send a follow-up to continue.",
            "模型步骤已中断，先前的工具结果已保留；发送新消息即可继续。",
            "模型步驟已中斷，先前的工具結果已保留；發送新訊息即可繼續。",
        )
    }

    pub fn resumed_session(self, id: &str, count: usize) -> String {
        match self {
            Self::En => format!("Resumed session {id} ({count} records)"),
            Self::ZhCn => format!("已恢复会话 {id}（{count} 条记录）"),
            Self::ZhTw => format!("已恢復會話 {id}（{count} 筆記錄）"),
        }
    }

    pub fn switched_session(self, id: &str, count: usize) -> String {
        match self {
            Self::En => format!("Switched to session {id} ({count} records)"),
            Self::ZhCn => format!("已切换到会话 {id}（{count} 条记录）"),
            Self::ZhTw => format!("已切換到會話 {id}（{count} 筆記錄）"),
        }
    }

    pub fn started_new_session(self) -> &'static str {
        self.pick("Started new session", "已新建会话", "已新建會話")
    }

    pub fn failed_new_session(self) -> &'static str {
        self.pick(
            "Failed to start new session",
            "新建会话失败",
            "新建會話失敗",
        )
    }

    pub fn session_store_unavailable(self) -> &'static str {
        self.pick(
            "Session store unavailable",
            "会话存储不可用",
            "會話儲存不可用",
        )
    }

    pub fn unknown_command(self, cmd: &str, dash: &str) -> String {
        match self {
            Self::En => format!("Unknown command `/{cmd}` {dash} try /help"),
            Self::ZhCn => format!("未知命令 `/{cmd}` {dash} 请输入 /help 查看"),
            Self::ZhTw => format!("未知指令 `/{cmd}` {dash} 請輸入 /help 檢視"),
        }
    }

    pub fn unknown_mode(self, val: &str) -> String {
        match self {
            Self::En => format!("Unknown mode `{val}` (use agent|plan|goal)"),
            Self::ZhCn => format!("未知模式 `{val}`（可选 agent|plan|goal）"),
            Self::ZhTw => format!("未知模式 `{val}`（可選 agent|plan|goal）"),
        }
    }

    pub fn unknown_permission(self, val: &str) -> String {
        match self {
            Self::En => format!("Unknown permission `{val}` (use ask|accept-edits|auto)"),
            Self::ZhCn => format!("未知权限 `{val}`（可选 ask|accept-edits|auto）"),
            Self::ZhTw => format!("未知權限 `{val}`（可選 ask|accept-edits|auto）"),
        }
    }

    pub fn unknown_thinking(self, val: &str) -> String {
        match self {
            Self::En => {
                format!("Unknown thinking level `{val}` (off|minimal|low|medium|high|xhigh|max)")
            }
            Self::ZhCn => {
                format!("未知思考强度 `{val}`（可选 off|minimal|low|medium|high|xhigh|max）")
            }
            Self::ZhTw => {
                format!("未知思考強度 `{val}`（可選 off|minimal|low|medium|high|xhigh|max）")
            }
        }
    }

    pub fn current_thinking(self, level: &str) -> String {
        match self {
            Self::En => format!("Current thinking: {level}"),
            Self::ZhCn => format!("当前思考强度：{level}"),
            Self::ZhTw => format!("目前思考強度：{level}"),
        }
    }

    pub fn label_retrying(self, attempt: u32, max: u32, delay_ms: u64, reason: &str) -> String {
        match self {
            Self::En => format!("retrying {attempt}/{max} in {delay_ms}ms: {reason}"),
            Self::ZhCn => format!("重试 {attempt}/{max}（{delay_ms}ms 后）：{reason}"),
            Self::ZhTw => format!("重試 {attempt}/{max}（{delay_ms}ms 後）：{reason}"),
        }
    }

    pub fn supplement_tag(self) -> &'static str {
        self.pick("[+supplement]", "[+补充]", "[+補充]")
    }

    pub fn new_session_title(self) -> &'static str {
        self.pick("New session", "新会话", "新會話")
    }

    pub fn update_title(self) -> &'static str {
        self.pick("Quench Update", "Quench 更新", "Quench 更新")
    }

    pub fn update_checking(self, ellipsis: &str) -> String {
        match self {
            Self::En => format!("Checking for updates{ellipsis}"),
            Self::ZhCn => format!("正在检查更新{ellipsis}"),
            Self::ZhTw => format!("正在檢查更新{ellipsis}"),
        }
    }

    pub fn update_downloading(self, asset: &str, pct: Option<u32>, ellipsis: &str) -> String {
        match (self, pct) {
            (Self::En, Some(p)) => format!("Downloading {asset} ({p}%){ellipsis}"),
            (Self::ZhCn, Some(p)) => format!("正在下载 {asset}（{p}%）{ellipsis}"),
            (Self::ZhTw, Some(p)) => format!("正在下載 {asset}（{p}%）{ellipsis}"),
            (Self::En, None) => format!("Downloading {asset}{ellipsis}"),
            (Self::ZhCn, None) => format!("正在下载 {asset}{ellipsis}"),
            (Self::ZhTw, None) => format!("正在下載 {asset}{ellipsis}"),
        }
    }

    pub fn update_busy(self) -> &'static str {
        self.pick(
            "An update check or download is already running.",
            "已有更新检查或下载任务正在进行中。",
            "已有更新檢查或下載工作正在進行中。",
        )
    }

    pub fn update_up_to_date(self, version: &str) -> String {
        match self {
            Self::En => format!("Already on the latest version ({version})."),
            Self::ZhCn => format!("当前已是最新版本（{version}）。"),
            Self::ZhTw => format!("目前已是最新版本（{version}）。"),
        }
    }

    pub fn update_available_flash(self, tag: &str) -> String {
        match self {
            Self::En => format!("Update available: {tag} (run /update)"),
            Self::ZhCn => format!("发现新版本：{tag}（输入 /update 查看）"),
            Self::ZhTw => format!("發現新版本：{tag}（輸入 /update 檢視）"),
        }
    }

    pub fn update_verified_flash(self, name: &str) -> String {
        match self {
            Self::En => format!("Verified update ready: {name} (run /update apply)"),
            Self::ZhCn => format!("更新包已校验就绪：{name}（输入 /update apply 安装）"),
            Self::ZhTw => format!("更新包已校驗就緒：{name}（輸入 /update apply 安裝）"),
        }
    }

    pub fn update_failed(self, err: &str) -> String {
        match self {
            Self::En => format!("Update failed: {err}"),
            Self::ZhCn => format!("更新失败：{err}"),
            Self::ZhTw => format!("更新失敗：{err}"),
        }
    }

    pub fn update_no_asset(self) -> &'static str {
        self.pick(
            "No compatible release package found for this platform.",
            "未找到适配当前平台的发布包。",
            "未找到適配目前平台的發佈包。",
        )
    }

    pub fn update_need_download(self) -> &'static str {
        self.pick(
            "No verified package cached yet. Run /update download first.",
            "尚未缓存已校验的更新包，请先运行 /update download。",
            "尚未快取已校驗的更新包，請先執行 /update download。",
        )
    }

    pub fn update_applying_notice(self) -> &'static str {
        self.pick(
            "Verified installer launched. Closing TUI to release quench.exe; close Quench desktop if open.",
            "已启动校验通过的安装程序，正在退出 TUI 以释放 quench.exe；如桌面端已打开请先退出。",
            "已啟動校驗通過的安裝程式，正在結束 TUI 以釋放 quench.exe；若桌面端已開啟請先結束。",
        )
    }

    pub fn update_revealed_notice(self, path: &str) -> String {
        match self {
            Self::En => format!("Update package verified and revealed: {path}"),
            Self::ZhCn => format!("更新包已校验并在文件管理器中定位：{path}"),
            Self::ZhTw => format!("更新包已校驗並在檔案管理器中定位：{path}"),
        }
    }

    pub fn update_usage(self) -> &'static str {
        self.pick(
            "Usage: /update [check|download|apply]",
            "用法：/update [check|download|apply]",
            "用法：/update [check|download|apply]",
        )
    }

    pub fn update_btn_check(self, recheck: bool) -> &'static str {
        if recheck {
            self.pick("Re-check", "重新检查", "重新檢查")
        } else {
            self.pick("Check", "检查更新", "檢查更新")
        }
    }

    pub fn update_btn_download(self, resume: bool, retry: bool) -> &'static str {
        if retry {
            self.pick("Retry", "重试下载", "重試下載")
        } else if resume {
            self.pick("Resume", "继续下载", "繼續下載")
        } else {
            self.pick("Download", "下载更新", "下載更新")
        }
    }

    pub fn update_btn_cancel(self) -> &'static str {
        self.pick("Cancel download", "取消下载", "取消下載")
    }

    pub fn update_btn_apply(self, silent: bool) -> &'static str {
        if silent {
            self.pick("Install & Restart", "安装并重启", "安裝並重新啟動")
        } else {
            self.pick("Open Installer", "打开安装包", "開啟安裝包")
        }
    }

    pub fn update_btn_close(self) -> &'static str {
        self.pick("Close", "关闭", "關閉")
    }

    pub fn update_mode_silent(self, uac: bool) -> &'static str {
        if uac {
            self.pick(
                "Silent in-place update (UAC prompt, restarts TUI)",
                "静默原地更新（将弹出 UAC 提权，自动重启 TUI）",
                "靜默原地更新（將彈出 UAC 提權，自動重啟 TUI）",
            )
        } else {
            self.pick(
                "Silent in-place update (no UAC, restarts TUI)",
                "静默原地更新（无需 UAC，自动重启 TUI）",
                "靜默原地更新（無需 UAC，自動重啟 TUI）",
            )
        }
    }

    pub fn update_mode_manual(self) -> &'static str {
        self.pick(
            "Manual install / reveal verified package",
            "手动安装 / 在文件管理器定位已校验安装包",
            "手動安裝 / 在檔案管理器定位已校驗安裝包",
        )
    }

    pub fn update_desktop_running_warning(self) -> &'static str {
        self.pick(
            "Quench desktop (quench-ui.exe) is still running from this install folder. Quit it (including tray) before installing.",
            "检测到 Quench 桌面端（quench-ui.exe）仍在运行，请先从托盘完全退出桌面端后再安装更新。",
            "偵測到 Quench 桌面端（quench-ui.exe）仍在執行，請先從系統匣完全結束桌面端後再安裝更新。",
        )
    }

    pub fn update_cancelled_flash(self) -> &'static str {
        self.pick(
            "Download cancelled (partial data saved for resume).",
            "已取消下载（已保存分片，下次可继续下载）。",
            "已取消下載（已儲存分片，下次可繼續下載）。",
        )
    }

    #[cfg(windows)]
    pub fn update_silent_handoff_notice(self, ellipsis: &str) -> String {
        match self {
            Self::En => {
                format!(
                    "Silent update authorized. Closing TUI to replace binaries and restart{ellipsis}"
                )
            }
            Self::ZhCn => {
                format!("已授权静默原地更新，正在退出 TUI 以替换文件并自动重启{ellipsis}")
            }
            Self::ZhTw => {
                format!("已授權靜默原地更新，正在結束 TUI 以替換檔案並自動重啟{ellipsis}")
            }
        }
    }

    pub fn update_modal_footer_hint(self, sep: &str, ascii: bool) -> String {
        match (self, ascii) {
            (Self::En, _) => {
                format!(
                    "Left/Right/Tab button{sep}Enter run{sep}Up/Down/PgUp/PgDn notes{sep}Esc close"
                )
            }
            (Self::ZhCn, true) => {
                format!(
                    "Left/Right/Tab 切换按钮{sep}Enter 执行{sep}PgUp/PgDn 滚动说明{sep}Esc 关闭"
                )
            }
            (Self::ZhCn, false) => {
                format!("←/→/Tab 切换按钮{sep}Enter 执行{sep}↑/↓/PgUp/PgDn 滚动说明{sep}Esc 关闭")
            }
            (Self::ZhTw, true) => {
                format!(
                    "Left/Right/Tab 切換按鈕{sep}Enter 執行{sep}PgUp/PgDn 捲動說明{sep}Esc 關閉"
                )
            }
            (Self::ZhTw, false) => {
                format!("←/→/Tab 切換按鈕{sep}Enter 執行{sep}↑/↓/PgUp/PgDn 捲動說明{sep}Esc 關閉")
            }
        }
    }

    pub fn ctx_copy(self) -> &'static str {
        self.pick("Copy (plain text)", "复制（纯文本）", "複製（純文字）")
    }

    pub fn ctx_copy_markdown(self) -> &'static str {
        self.pick("Copy as Markdown", "复制为 Markdown", "複製為 Markdown")
    }

    pub fn ctx_copy_last_reply_md(self) -> &'static str {
        self.pick(
            "Copy Last Reply (Markdown)",
            "复制最新回复（Markdown）",
            "複製最新回覆（Markdown）",
        )
    }

    pub fn ctx_cut(self) -> &'static str {
        self.pick("Cut", "剪切", "剪下")
    }

    pub fn ctx_paste(self) -> &'static str {
        self.pick("Paste", "粘贴", "貼上")
    }

    pub fn ctx_select_all(self) -> &'static str {
        self.pick("Select All", "全选", "全選")
    }

    pub fn ctx_copy_last_reply(self) -> &'static str {
        self.pick("Copy Last Reply", "复制最新回复", "複製最新回覆")
    }

    pub fn ctx_open_url(self) -> &'static str {
        self.pick(
            "Open link in browser",
            "在默认浏览器中打开",
            "在預設瀏覽器中開啟",
        )
    }

    pub fn ctx_copy_url(self) -> &'static str {
        self.pick("Copy link", "复制链接", "複製連結")
    }

    pub fn flash_opened_url(self) -> &'static str {
        self.pick(
            "Opened link in default browser",
            "已在默认浏览器中打开链接",
            "已在預設瀏覽器中開啟連結",
        )
    }

    pub fn flash_open_url_failed(self, err: &str) -> String {
        match self {
            Self::En => format!("Could not open link: {err}"),
            Self::ZhCn => format!("无法打开链接：{err}"),
            Self::ZhTw => format!("無法開啟連結：{err}"),
        }
    }

    pub fn flash_copied(self) -> &'static str {
        self.pick("Copied to clipboard", "已复制到剪贴板", "已複製到剪貼簿")
    }

    pub fn flash_cut(self) -> &'static str {
        self.pick("Cut to clipboard", "已剪切到剪贴板", "已剪下到剪貼簿")
    }

    pub fn flash_clipboard_empty(self) -> &'static str {
        self.pick("Clipboard is empty", "剪贴板为空", "剪貼簿為空")
    }

    pub fn flash_clipboard_error(self, err: &str) -> String {
        match self {
            Self::En => format!("Clipboard error: {err}"),
            Self::ZhCn => format!("剪贴板操作失败：{err}"),
            Self::ZhTw => format!("剪貼簿操作失敗：{err}"),
        }
    }

    pub fn flash_selected_all(self) -> &'static str {
        self.pick("Selected all", "已全选", "已全選")
    }

    pub fn flash_attached_summary(self, images: usize, files: usize, rejected: usize) -> String {
        match self {
            Self::En => {
                let mut parts = Vec::new();
                if images > 0 {
                    parts.push(format!("{images} image(s)"));
                }
                if files > 0 {
                    parts.push(format!("{files} file(s)"));
                }
                if parts.is_empty() {
                    format!("Could not attach {rejected} item(s)")
                } else if rejected > 0 {
                    format!("Attached {} ({rejected} skipped)", parts.join(", "))
                } else {
                    format!("Attached {}", parts.join(", "))
                }
            }
            Self::ZhCn => {
                let mut parts = Vec::new();
                if images > 0 {
                    parts.push(format!("{images} 张图片"));
                }
                if files > 0 {
                    parts.push(format!("{files} 个文件"));
                }
                if parts.is_empty() {
                    format!("无法附加 {rejected} 项")
                } else if rejected > 0 {
                    format!("已附加 {}（跳过 {rejected} 项）", parts.join("、"))
                } else {
                    format!("已附加 {}", parts.join("、"))
                }
            }
            Self::ZhTw => {
                let mut parts = Vec::new();
                if images > 0 {
                    parts.push(format!("{images} 張圖片"));
                }
                if files > 0 {
                    parts.push(format!("{files} 個檔案"));
                }
                if parts.is_empty() {
                    format!("無法附加 {rejected} 項")
                } else if rejected > 0 {
                    format!("已附加 {}（略過 {rejected} 項）", parts.join("、"))
                } else {
                    format!("已附加 {}", parts.join("、"))
                }
            }
        }
    }

    pub fn flash_image_decode_failed(self) -> &'static str {
        self.pick(
            "Clipboard image could not be encoded (unsupported or too large)",
            "剪贴板图片无法编码（格式不支持或体积过大）",
            "剪貼簿圖片無法編碼（格式不支援或體積過大）",
        )
    }

    pub fn flash_no_clipboard_image(self) -> &'static str {
        self.pick(
            "No image or file in clipboard",
            "剪贴板中没有图片或文件",
            "剪貼簿中沒有圖片或檔案",
        )
    }

    pub fn flash_attachments_cleared(self) -> &'static str {
        self.pick("Cleared attachments", "已清空附件", "已清空附件")
    }

    pub fn flash_attach_usage(self) -> &'static str {
        self.pick(
            "Usage: /attach <file or image path>",
            "用法：/attach <文件或图片路径>",
            "用法：/attach <檔案或圖片路徑>",
        )
    }

    pub fn attachment_strip_clear_hint(self) -> &'static str {
        self.pick("Alt+X clear", "Alt+X 清空", "Alt+X 清空")
    }

    pub fn attachment_image_word(self) -> &'static str {
        self.pick("img", "图", "圖")
    }

    pub fn attachment_file_word(self) -> &'static str {
        self.pick("file", "文件", "檔案")
    }

    pub fn attached_images_badge(self, count: usize) -> String {
        match self {
            Self::En => format!("[{count} image(s)]"),
            Self::ZhCn => format!("[图片×{count}]"),
            Self::ZhTw => format!("[圖片×{count}]"),
        }
    }

    pub fn theme_name(self, id: super::theme::TuiThemeId) -> &'static str {
        use super::theme::TuiThemeId;
        match id {
            TuiThemeId::TemperedSteel => self.pick("Tempered Steel", "淬钢暗色", "淬鋼暗色"),
            TuiThemeId::TemperedLight => self.pick("Tempered Light", "淬钢亮色", "淬鋼亮色"),
            TuiThemeId::Classic => self.pick("Classic", "经典炭黑", "經典炭黑"),
            TuiThemeId::TokyoNight => self.pick("Tokyo Night", "东京夜", "東京夜"),
            TuiThemeId::CatppuccinMocha => self.pick("Catppuccin Mocha", "猫咪摩卡", "貓咪摩卡"),
            TuiThemeId::GruvboxDark => self.pick("Gruvbox Dark", "复古暖棕", "復古暖棕"),
            TuiThemeId::Dracula => self.pick("Dracula", "德古拉", "德古拉"),
            TuiThemeId::Nord => self.pick("Nord", "北欧霜蓝", "北歐霜藍"),
            TuiThemeId::SolarizedDark => self.pick("Solarized Dark", "日曜暗色", "日曜暗色"),
            TuiThemeId::SolarizedLight => self.pick("Solarized Light", "日曜亮色", "日曜亮色"),
            TuiThemeId::OneDark => self.pick("One Dark", "原子暗色", "原子暗色"),
            TuiThemeId::HighContrast => self.pick("High Contrast", "高对比度", "高對比度"),
        }
    }

    pub fn theme_kind_label(self, light: bool) -> &'static str {
        if light {
            self.pick("light", "亮色", "亮色")
        } else {
            self.pick("dark", "暗色", "暗色")
        }
    }

    pub fn theme_picker_title(self, sep: &str, pos: (usize, usize)) -> String {
        let (idx, total) = pos;
        match self {
            Self::En => {
                format!(" Color theme {idx}/{total} {sep} ↑↓ Preview  Enter Save  Esc Revert ")
            }
            Self::ZhCn => {
                format!(" 配色主题 {idx}/{total} {sep} ↑↓ 实时预览  Enter 保存  Esc 还原 ")
            }
            Self::ZhTw => {
                format!(" 配色主題 {idx}/{total} {sep} ↑↓ 即時預覽  Enter 儲存  Esc 還原 ")
            }
        }
    }

    pub fn theme_applied(self, name: &str) -> String {
        match self {
            Self::En => format!("Theme: {name}"),
            Self::ZhCn => format!("已切换主题：{name}"),
            Self::ZhTw => format!("已切換主題：{name}"),
        }
    }

    pub fn theme_unknown(self, raw: &str) -> String {
        match self {
            Self::En => format!("Unknown theme `{raw}` (run /theme to browse)"),
            Self::ZhCn => format!("未知主题 `{raw}`（输入 /theme 查看全部）"),
            Self::ZhTw => format!("未知主題 `{raw}`（輸入 /theme 查看全部）"),
        }
    }
}

fn detect_os_locale_tag() -> Option<String> {
    #[cfg(windows)]
    {
        const LOCALE_NAME_MAX_LENGTH: usize = 85;
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
        }
        let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH];
        // SAFETY: `buf` is a valid stack buffer of `LOCALE_NAME_MAX_LENGTH` UTF-16 code units.
        let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if len > 1 {
            return Some(String::from_utf16_lossy(
                &buf[..(len as usize).saturating_sub(1)],
            ));
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_locale_tags() {
        assert_eq!(TuiLocale::from_tag("zh-CN"), Some(TuiLocale::ZhCn));
        assert_eq!(TuiLocale::from_tag("zh_SG.UTF-8"), Some(TuiLocale::ZhCn));
        assert_eq!(TuiLocale::from_tag("zh-Hans"), Some(TuiLocale::ZhCn));
        assert_eq!(TuiLocale::from_tag("zh-TW"), Some(TuiLocale::ZhTw));
        assert_eq!(TuiLocale::from_tag("zh_HK.UTF-8"), Some(TuiLocale::ZhTw));
        assert_eq!(TuiLocale::from_tag("zh-Hant"), Some(TuiLocale::ZhTw));
        assert_eq!(TuiLocale::from_tag("en-US"), Some(TuiLocale::En));
        assert_eq!(TuiLocale::from_tag("auto"), None);
        assert_eq!(TuiLocale::from_tag("C"), None);
    }

    #[test]
    fn every_slash_command_has_localized_description() {
        for cmd in super::super::state::SLASH_COMMANDS {
            assert!(!TuiLocale::En.slash_description(cmd.name).is_empty());
            assert!(!TuiLocale::ZhCn.slash_description(cmd.name).is_empty());
            assert!(!TuiLocale::ZhTw.slash_description(cmd.name).is_empty());
        }
    }
}
