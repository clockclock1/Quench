//! Internationalization (i18n) catalog and automatic OS locale detection.
//!
//! Keeps all user-facing desktop strings in a single compile-time checked match
//! across five shipped languages (`English`, `简体中文`, `繁體中文`, `日本語`,
//! `한국어`), defaulting to [`LanguageSetting::Auto`] resolved from the host OS.

/// Supported desktop UI languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    En,
    ZhCn,
    ZhTw,
    Ja,
    Ko,
}

/// Every shipped UI language in display order.
pub const ALL_LOCALES: [Locale; 5] = [
    Locale::En,
    Locale::ZhCn,
    Locale::ZhTw,
    Locale::Ja,
    Locale::Ko,
];

impl Locale {
    /// BCP-47 code persisted in `settings.json`.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::Ja => "ja",
            Self::Ko => "ko",
        }
    }

    /// Endonym shown in language selectors (never translated).
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
        }
    }
}

/// Persisted language preference: follow host OS or pin one locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguageSetting {
    #[default]
    Auto,
    Fixed(Locale),
}

impl LanguageSetting {
    /// Parses a stored setting (`None` / `"auto"` -> [`Self::Auto`]).
    pub fn from_setting(raw: Option<&str>) -> Self {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Auto;
        };
        if raw.eq_ignore_ascii_case("auto") {
            return Self::Auto;
        }
        Self::Fixed(resolve_locale(raw))
    }

    /// Serializes for `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed(locale) => locale.code(),
        }
    }

    /// Resolves the active display locale using the detected OS locale when `Auto`.
    pub fn resolve(self) -> Locale {
        match self {
            Self::Auto => detect_system_locale(),
            Self::Fixed(locale) => locale,
        }
    }
}

/// Maps a BCP-47 or POSIX locale tag (e.g. `zh-CN`, `zh_TW.UTF-8`, `ja-JP`) to [`Locale`].
pub fn resolve_locale(tag: &str) -> Locale {
    let cleaned = tag
        .split('.')
        .next()
        .unwrap_or(tag)
        .split('@')
        .next()
        .unwrap_or(tag)
        .trim()
        .replace('_', "-")
        .to_ascii_lowercase();

    if cleaned.is_empty() {
        return Locale::En;
    }
    if cleaned.starts_with("zh-tw")
        || cleaned.starts_with("zh-hk")
        || cleaned.starts_with("zh-mo")
        || cleaned.starts_with("zh-hant")
    {
        return Locale::ZhTw;
    }
    if cleaned == "zh" || cleaned.starts_with("zh-") {
        return Locale::ZhCn;
    }
    if cleaned == "ja" || cleaned.starts_with("ja-") {
        return Locale::Ja;
    }
    if cleaned == "ko" || cleaned.starts_with("ko-") {
        return Locale::Ko;
    }
    Locale::En
}

/// Detects the current user's OS locale and maps it to [`Locale`].
pub fn detect_system_locale() -> Locale {
    #[cfg(windows)]
    {
        if let Some(tag) = windows_user_locale_name() {
            return resolve_locale(&tag);
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("C") && trimmed != "POSIX" {
                return resolve_locale(trimmed);
            }
        }
    }
    Locale::En
}

#[cfg(windows)]
fn windows_user_locale_name() -> Option<String> {
    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
    }
    let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `buf` is a valid stack buffer of `LOCALE_NAME_MAX_LENGTH` UTF-16 code units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let slice = &buf[..(len as usize).saturating_sub(1)];
    Some(String::from_utf16_lossy(slice))
}

/// Compile-time checked UI translation keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextKey {
    // Welcome & empty states
    WelcomeTitle,
    ChipExplain,
    ChipTests,
    ChipGitDiff,

    // Top bar & popovers
    ToggleSidebarTip,
    SearchCommandsTip,
    ToggleDrawerTip,
    ContextWindowTitle,
    ContextUsedSuffix,
    ContextPromptTokens,
    ContextCompletionTokens,
    ContextTotalTurnUsage,
    ContextAutoCompactTrigger,
    ContextCompactNow,

    // Sidebar
    NewChat,
    /// Placeholder title of a session that has no messages yet.
    SessionPlaceholderTitle,
    NewWorktreeTip,
    Pinned,
    Recents,
    NoConversationsYet,
    FilterChatsPlaceholder,
    NoMatchingChats,
    Settings,
    RenameChatTip,
    DeleteChatTip,
    PinChatTip,
    UnpinChatTip,
    ArchiveChatTip,
    UnarchiveChatTip,
    ForkChatTip,
    /// Tooltip and dialog title for attaching an image.
    AttachImageTip,
    /// Title of the image picker dialog.
    AttachImageTitle,
    /// Notice shown when the paste did not contain a usable image.
    AttachImageFailed,
    /// Notice shown when a message carries too many images.
    AttachImageLimitReached,
    /// Chip text: how many images are attached.
    AttachImageCount,
    AttachImageUnsupported,
    SaveTitleTip,
    CancelRenameTip,
    DirtyWorktreeTitle,
    ForceDelete,
    Cancel,

    // Composer & PI-Desktop controls
    ComposerPlaceholder,
    ComposerPlaceholderBusy,
    ComposerPlaceholderHint,
    ComposerPlaceholderShortcut,
    AttachFilesTip,
    SwitchWorkspaceTip,
    SelectModelTip,
    SendTip,
    QueuePromptTip,
    StopTip,
    EscToStop,
    ManageModelsInSettings,
    NoSavedProfilesYet,
    QueuedPromptsLabel,
    MoveQueuedUpTip,
    EditQueuedTip,
    RemoveQueuedTip,
    MoveQueuedDownTip,
    SendQueuedNowTip,
    EmptyDraftAttachmentLabel,
    ModeLabel,
    ModeAgent,
    ModeAgentDesc,
    ModePlan,
    ModePlanDesc,
    ModeGoal,
    ModeGoalDesc,
    PermissionLabel,
    PermAsk,
    PermAskDesc,
    PermAcceptEdits,
    PermAcceptEditsDesc,
    PermAuto,
    PermAutoDesc,
    PermLockedInGoal,

    // Slash commands
    SlashCompactDesc,
    SlashNewDesc,
    SlashWorktreeDesc,
    SlashDrawerDesc,
    SlashThemeDesc,
    SlashExportDesc,
    SlashSettingsDesc,
    SlashClearDesc,
    SlashRevokeDesc,
    SlashRevokeNone,
    SlashImportDesc,
    ImportTranscriptTitle,
    ImportTranscriptFailed,
    ImportTranscriptEmpty,
    /// Approval button that grants the same tool for the rest of the session.
    AllowForSession,

    // Mentions
    MentionFilesHeader,
    MentionNoMatches,
    /// `Tab to accept · Esc to ignore` hint under the composer autocomplete panel.
    SuggestionHint,

    // Timeline
    Copy,
    Copied,
    ScrollToBottom,
    StreamingLabel,
    LiveOutputLabel,
    ArgumentsLabel,
    ConsoleLabel,
    OutputLabel,
    OpenInEditor,
    ContextCompactedLabel,

    // Approval card
    EditFileTitle,
    CreateFileTitle,
    RunCommandTitle,
    ConfirmMergeHint,
    MergedWorktreeRemoved,
    ExecuteToolTitle,
    StopTurnTip,
    RejectFeedbackPlaceholder,
    Deny,
    Allow,

    // Work drawer
    WorktreeTab,
    FilesTab,
    PrimaryWorkspaceSession,
    WorktreeRequiresGit,
    WorktreeCreateReady,
    CreateWorktreeSession,
    NoFilesTouchedYet,
    NoFileChangesAhead,
    LoadingDiff,
    DiffPending,
    Refresh,
    SquashIntoOneCommit,
    CreateMergeCommit,
    AutoCommitDirtyWorktree,
    CleanUpAfterMerge,
    CommitMessage,
    MergeToBasePrefix,
    ConfirmMergePrefix,
    CopyGitCommand,
    CloseDrawer,
    SwitchMergeStrategy,
    TouchRead,
    TouchEdit,
    TouchWrite,
    TouchSearch,
    TouchRun,
    TouchTool,
    CloseTip,
    DisplayTruncated,
    PlanArtifactSaved,
    TodoStripTitle,
    TodoHidden,
    ConsoleLimitReached,

    // Search & Command Palette
    SearchPlaceholder,
    CommandsSection,
    ConversationsSection,
    NoMatchingResults,
    CmdNewChat,
    CmdNewWorktree,
    CmdToggleSidebar,
    CmdToggleDrawer,
    CmdCompact,
    CmdExportMarkdown,
    CmdToggleTheme,
    CmdOpenSettings,

    // Settings
    WelcomeConfigureProvider,
    TabProviders,
    TabAppearance,
    TabEditor,
    TabShortcuts,
    SavedProfiles,
    DisplayName,
    ModelLabel,
    ApiBaseUrlLabel,
    ApiKeyLabel,
    TestConnection,
    TestingConnection,
    MaxStepsLabel,
    ContextWindowLabel,
    AutoCompactPctLabel,
    McpServersLabel,
    ProviderHeadersLabel,
    Delete,
    UseThisProfile,
    SaveAndApply,
    LanguageSection,
    FollowSystem,
    ThemePaletteSection,
    WarmDarkName,
    WarmLightName,
    ActiveBadge,
    FontSizeSection,
    FontCompact,
    FontDefault,
    FontComfortable,
    EditorTitle,
    EditorCommandLabel,
    EditorHint,
    SaveEditor,
    ShortcutsTitle,
    ShortcutSend,
    ShortcutNewline,
    ShortcutSearch,
    ShortcutNewChat,
    ShortcutSidebar,
    ShortcutSettings,
    ShortcutStop,
    ShortcutSlash,
    ShortcutMention,
    StateIdle,
    StateThinking,
    StateAwaitingApproval,
    StateExecutingTool,
    StateCancelling,
    StatusIdle,
    StatusRunning,
    StatusError,
    RuntimeDisconnected,
    RuntimeNotRunning,
    ChooseWorkspaceTitle,
    ShortcutsGroupSession,
    ShortcutsGroupNavigation,
    ShortcutsGroupComposer,
    ShortcutShowShortcuts,
    ShortcutAttachImage,
    ShortcutPasteImage,
    ShortcutsHint,
    TabTools,
    ComputerUseLabel,
    ComputerUseHint,
    ComputerUseOn,
    ComputerUseOff,
    PreviewClose,
    PreviewLoading,
    PreviewTruncated,
    PreviewImageHint,
    PreviewBinary,
    WorkerBadge,
    ArchivedBadge,
}

/// Every [`TextKey`] variant, so exhaustive coverage can be asserted in tests.
pub const ALL_TEXT_KEYS: &[TextKey] = &[
    TextKey::WelcomeTitle,
    TextKey::ChipExplain,
    TextKey::ChipTests,
    TextKey::ChipGitDiff,
    TextKey::ToggleSidebarTip,
    TextKey::SearchCommandsTip,
    TextKey::ToggleDrawerTip,
    TextKey::ContextWindowTitle,
    TextKey::ContextUsedSuffix,
    TextKey::ContextPromptTokens,
    TextKey::ContextCompletionTokens,
    TextKey::ContextTotalTurnUsage,
    TextKey::ContextAutoCompactTrigger,
    TextKey::ContextCompactNow,
    TextKey::NewChat,
    TextKey::SessionPlaceholderTitle,
    TextKey::NewWorktreeTip,
    TextKey::Pinned,
    TextKey::Recents,
    TextKey::NoConversationsYet,
    TextKey::FilterChatsPlaceholder,
    TextKey::NoMatchingChats,
    TextKey::Settings,
    TextKey::RenameChatTip,
    TextKey::DeleteChatTip,
    TextKey::PinChatTip,
    TextKey::UnpinChatTip,
    TextKey::ArchiveChatTip,
    TextKey::UnarchiveChatTip,
    TextKey::ForkChatTip,
    TextKey::AttachImageTip,
    TextKey::AttachImageTitle,
    TextKey::AttachImageFailed,
    TextKey::AttachImageLimitReached,
    TextKey::AttachImageCount,
    TextKey::AttachImageUnsupported,
    TextKey::SaveTitleTip,
    TextKey::CancelRenameTip,
    TextKey::DirtyWorktreeTitle,
    TextKey::ForceDelete,
    TextKey::Cancel,
    TextKey::ComposerPlaceholder,
    TextKey::ComposerPlaceholderBusy,
    TextKey::ComposerPlaceholderHint,
    TextKey::ComposerPlaceholderShortcut,
    TextKey::AttachFilesTip,
    TextKey::SwitchWorkspaceTip,
    TextKey::SelectModelTip,
    TextKey::SendTip,
    TextKey::QueuePromptTip,
    TextKey::StopTip,
    TextKey::EscToStop,
    TextKey::ManageModelsInSettings,
    TextKey::NoSavedProfilesYet,
    TextKey::QueuedPromptsLabel,
    TextKey::MoveQueuedUpTip,
    TextKey::EditQueuedTip,
    TextKey::RemoveQueuedTip,
    TextKey::MoveQueuedDownTip,
    TextKey::SendQueuedNowTip,
    TextKey::EmptyDraftAttachmentLabel,
    TextKey::ModeLabel,
    TextKey::ModeAgent,
    TextKey::ModeAgentDesc,
    TextKey::ModePlan,
    TextKey::ModePlanDesc,
    TextKey::ModeGoal,
    TextKey::ModeGoalDesc,
    TextKey::PermissionLabel,
    TextKey::PermAsk,
    TextKey::PermAskDesc,
    TextKey::PermAcceptEdits,
    TextKey::PermAcceptEditsDesc,
    TextKey::PermAuto,
    TextKey::PermAutoDesc,
    TextKey::PermLockedInGoal,
    TextKey::SlashCompactDesc,
    TextKey::SlashNewDesc,
    TextKey::SlashWorktreeDesc,
    TextKey::SlashDrawerDesc,
    TextKey::SlashThemeDesc,
    TextKey::SlashExportDesc,
    TextKey::SlashSettingsDesc,
    TextKey::SlashClearDesc,
    TextKey::SlashRevokeDesc,
    TextKey::SlashRevokeNone,
    TextKey::SlashImportDesc,
    TextKey::ImportTranscriptTitle,
    TextKey::ImportTranscriptFailed,
    TextKey::ImportTranscriptEmpty,
    TextKey::MentionFilesHeader,
    TextKey::MentionNoMatches,
    TextKey::SuggestionHint,
    TextKey::Copy,
    TextKey::Copied,
    TextKey::ScrollToBottom,
    TextKey::StreamingLabel,
    TextKey::LiveOutputLabel,
    TextKey::ArgumentsLabel,
    TextKey::ConsoleLabel,
    TextKey::OutputLabel,
    TextKey::OpenInEditor,
    TextKey::ContextCompactedLabel,
    TextKey::CloseTip,
    TextKey::DisplayTruncated,
    TextKey::PlanArtifactSaved,
    TextKey::TodoStripTitle,
    TextKey::TodoHidden,
    TextKey::ConsoleLimitReached,
    TextKey::EditFileTitle,
    TextKey::CreateFileTitle,
    TextKey::RunCommandTitle,
    TextKey::ConfirmMergeHint,
    TextKey::MergedWorktreeRemoved,
    TextKey::ExecuteToolTitle,
    TextKey::StopTurnTip,
    TextKey::RejectFeedbackPlaceholder,
    TextKey::Deny,
    TextKey::Allow,
    TextKey::AllowForSession,
    TextKey::WorktreeTab,
    TextKey::FilesTab,
    TextKey::PrimaryWorkspaceSession,
    TextKey::WorktreeRequiresGit,
    TextKey::WorktreeCreateReady,
    TextKey::CreateWorktreeSession,
    TextKey::NoFilesTouchedYet,
    TextKey::NoFileChangesAhead,
    TextKey::LoadingDiff,
    TextKey::DiffPending,
    TextKey::Refresh,
    TextKey::SquashIntoOneCommit,
    TextKey::CreateMergeCommit,
    TextKey::AutoCommitDirtyWorktree,
    TextKey::CleanUpAfterMerge,
    TextKey::CommitMessage,
    TextKey::MergeToBasePrefix,
    TextKey::ConfirmMergePrefix,
    TextKey::CopyGitCommand,
    TextKey::CloseDrawer,
    TextKey::SwitchMergeStrategy,
    TextKey::TouchRead,
    TextKey::TouchEdit,
    TextKey::TouchWrite,
    TextKey::SearchPlaceholder,
    TextKey::CommandsSection,
    TextKey::ConversationsSection,
    TextKey::NoMatchingResults,
    TextKey::CmdNewChat,
    TextKey::CmdNewWorktree,
    TextKey::CmdToggleSidebar,
    TextKey::CmdToggleDrawer,
    TextKey::CmdCompact,
    TextKey::CmdExportMarkdown,
    TextKey::CmdToggleTheme,
    TextKey::CmdOpenSettings,
    TextKey::WelcomeConfigureProvider,
    TextKey::TabProviders,
    TextKey::TabAppearance,
    TextKey::TabEditor,
    TextKey::TabShortcuts,
    TextKey::SavedProfiles,
    TextKey::DisplayName,
    TextKey::ModelLabel,
    TextKey::ApiBaseUrlLabel,
    TextKey::ApiKeyLabel,
    TextKey::TestConnection,
    TextKey::TestingConnection,
    TextKey::MaxStepsLabel,
    TextKey::ContextWindowLabel,
    TextKey::McpServersLabel,
    TextKey::AutoCompactPctLabel,
    TextKey::Delete,
    TextKey::ProviderHeadersLabel,
    TextKey::UseThisProfile,
    TextKey::SaveAndApply,
    TextKey::LanguageSection,
    TextKey::FollowSystem,
    TextKey::ThemePaletteSection,
    TextKey::WarmDarkName,
    TextKey::WarmLightName,
    TextKey::ActiveBadge,
    TextKey::FontSizeSection,
    TextKey::FontCompact,
    TextKey::FontDefault,
    TextKey::FontComfortable,
    TextKey::EditorTitle,
    TextKey::EditorCommandLabel,
    TextKey::EditorHint,
    TextKey::SaveEditor,
    TextKey::ShortcutsTitle,
    TextKey::ShortcutSend,
    TextKey::ShortcutNewline,
    TextKey::ShortcutSearch,
    TextKey::ShortcutNewChat,
    TextKey::ShortcutSidebar,
    TextKey::ShortcutSettings,
    TextKey::ShortcutStop,
    TextKey::ShortcutSlash,
    TextKey::ShortcutMention,
    TextKey::StateIdle,
    TextKey::StateThinking,
    TextKey::StateAwaitingApproval,
    TextKey::StateExecutingTool,
    TextKey::StateCancelling,
    TextKey::StatusIdle,
    TextKey::StatusRunning,
    TextKey::StatusError,
    TextKey::RuntimeDisconnected,
    TextKey::RuntimeNotRunning,
    TextKey::ChooseWorkspaceTitle,
    TextKey::ShortcutsGroupSession,
    TextKey::ShortcutsGroupNavigation,
    TextKey::ShortcutsGroupComposer,
    TextKey::ShortcutShowShortcuts,
    TextKey::ShortcutAttachImage,
    TextKey::ShortcutPasteImage,
    TextKey::ShortcutsHint,
    TextKey::TabTools,
    TextKey::ComputerUseLabel,
    TextKey::ComputerUseHint,
    TextKey::ComputerUseOn,
    TextKey::ComputerUseOff,
    TextKey::WorkerBadge,
    TextKey::ArchivedBadge,
    TextKey::PreviewClose,
    TextKey::PreviewLoading,
    TextKey::PreviewTruncated,
    TextKey::PreviewImageHint,
    TextKey::PreviewBinary,
];

/// Returns the localized UI string for `locale` and `key`.
pub const fn t(locale: Locale, key: TextKey) -> &'static str {
    match key {
        TextKey::WelcomeTitle => match locale {
            Locale::En => "What would you like to work on?",
            Locale::ZhCn => "今天想一起完成什么开发任务？",
            Locale::ZhTw => "今天想一起完成什麼開發任務？",
            Locale::Ja => "今日は何に取り組みますか？",
            Locale::Ko => "오늘 어떤 작업을 도와드릴까요?",
        },
        TextKey::ChipExplain => match locale {
            Locale::En => "Explain this codebase",
            Locale::ZhCn => "解释这个代码库结构",
            Locale::ZhTw => "解釋這個程式碼庫結構",
            Locale::Ja => "このコードベースを説明",
            Locale::Ko => "이 코드베이스 설명",
        },
        TextKey::ChipTests => match locale {
            Locale::En => "Run tests & fix failures",
            Locale::ZhCn => "运行测试并修复失败项",
            Locale::ZhTw => "執行測試並修復失敗項目",
            Locale::Ja => "テスト実行と失敗の修正",
            Locale::Ko => "테스트 실행 및 오류 수정",
        },
        TextKey::ChipGitDiff => match locale {
            Locale::En => "Review git diff",
            Locale::ZhCn => "审查当前 git diff",
            Locale::ZhTw => "審查目前 git diff",
            Locale::Ja => "git diff をレビュー",
            Locale::Ko => "git diff 리뷰",
        },
        TextKey::ToggleSidebarTip => match locale {
            Locale::En => "Toggle sidebar (Ctrl+B)",
            Locale::ZhCn => "切换侧边栏 (Ctrl+B)",
            Locale::ZhTw => "切換側邊欄 (Ctrl+B)",
            Locale::Ja => "サイドバー切替 (Ctrl+B)",
            Locale::Ko => "사이드바 전환 (Ctrl+B)",
        },
        TextKey::SearchCommandsTip => match locale {
            Locale::En => "Search & Commands (Ctrl+K)",
            Locale::ZhCn => "搜索与命令面板 (Ctrl+K)",
            Locale::ZhTw => "搜尋與命令面板 (Ctrl+K)",
            Locale::Ja => "検索・コマンド (Ctrl+K)",
            Locale::Ko => "검색 및 명령 팔레트 (Ctrl+K)",
        },
        TextKey::ToggleDrawerTip => match locale {
            Locale::En => "Toggle Worktree & Files drawer",
            Locale::ZhCn => "切换 Worktree 与文件抽屉",
            Locale::ZhTw => "切換 Worktree 與檔案抽屜",
            Locale::Ja => "Worktree・ファイルドロワー切替",
            Locale::Ko => "Worktree 및 파일 서랍 전환",
        },
        TextKey::ContextWindowTitle => match locale {
            Locale::En => "Context Window",
            Locale::ZhCn => "上下文窗口",
            Locale::ZhTw => "上下文視窗",
            Locale::Ja => "コンテキストウィンドウ",
            Locale::Ko => "컨텍스트 창",
        },
        TextKey::ContextUsedSuffix => match locale {
            Locale::En => "used",
            Locale::ZhCn => "已占用",
            Locale::ZhTw => "已佔用",
            Locale::Ja => "使用中",
            Locale::Ko => "사용됨",
        },
        TextKey::ContextPromptTokens => match locale {
            Locale::En => "Prompt tokens",
            Locale::ZhCn => "输入 Token",
            Locale::ZhTw => "輸入 Token",
            Locale::Ja => "入力トークン",
            Locale::Ko => "프롬프트 토큰",
        },
        TextKey::ContextCompletionTokens => match locale {
            Locale::En => "Completion tokens",
            Locale::ZhCn => "输出 Token",
            Locale::ZhTw => "輸出 Token",
            Locale::Ja => "出力トークン",
            Locale::Ko => "완료 토큰",
        },
        TextKey::ContextTotalTurnUsage => match locale {
            Locale::En => "Total turn usage",
            Locale::ZhCn => "本轮总消耗",
            Locale::ZhTw => "本輪總消耗",
            Locale::Ja => "ターン合計",
            Locale::Ko => "총 턴 사용량",
        },
        TextKey::ContextAutoCompactTrigger => match locale {
            Locale::En => "Auto-compact trigger",
            Locale::ZhCn => "自动压缩阈值",
            Locale::ZhTw => "自動壓縮閾值",
            Locale::Ja => "自動圧縮しきい値",
            Locale::Ko => "자동 압축 임계값",
        },
        TextKey::ContextCompactNow => match locale {
            Locale::En => "Compact conversation now",
            Locale::ZhCn => "立即压缩对话上下文",
            Locale::ZhTw => "立即壓縮對話上下文",
            Locale::Ja => "今すぐコンテキストを圧縮",
            Locale::Ko => "지금 대화 컨텍스트 압축",
        },
        TextKey::NewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
        },
        TextKey::SessionPlaceholderTitle => match locale {
            Locale::En => "New Session",
            Locale::ZhCn => "新会话",
            Locale::ZhTw => "新工作階段",
            Locale::Ja => "新しいセッション",
            Locale::Ko => "새 세션",
        },
        TextKey::NewWorktreeTip => match locale {
            Locale::En => "New isolated Worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "新規 Worktree 分離セッション",
            Locale::Ko => "새 격리 Worktree 세션",
        },
        TextKey::Pinned => match locale {
            Locale::En => "Pinned",
            Locale::ZhCn => "已置顶",
            Locale::ZhTw => "已釘選",
            Locale::Ja => "ピン留め",
            Locale::Ko => "고정됨",
        },
        TextKey::Recents => match locale {
            Locale::En => "Recents",
            Locale::ZhCn => "最近会话",
            Locale::ZhTw => "最近對話",
            Locale::Ja => "最近の履歴",
            Locale::Ko => "최근 대화",
        },
        TextKey::NoConversationsYet => match locale {
            Locale::En => "No conversations yet",
            Locale::ZhCn => "暂无会话记录",
            Locale::ZhTw => "尚無對話紀錄",
            Locale::Ja => "まだ会話がありません",
            Locale::Ko => "아직 대화가 없습니다",
        },
        TextKey::FilterChatsPlaceholder => match locale {
            Locale::En => "Filter chats...",
            Locale::ZhCn => "筛选会话…",
            Locale::ZhTw => "篩選對話…",
            Locale::Ja => "チャットを絞り込む…",
            Locale::Ko => "대화 필터…",
        },
        TextKey::NoMatchingChats => match locale {
            Locale::En => "No matching chats",
            Locale::ZhCn => "没有匹配的会话",
            Locale::ZhTw => "沒有符合的對話",
            Locale::Ja => "一致するチャットがありません",
            Locale::Ko => "일치하는 대화가 없습니다",
        },
        TextKey::Settings => match locale {
            Locale::En => "Settings",
            Locale::ZhCn => "设置",
            Locale::ZhTw => "設定",
            Locale::Ja => "設定",
            Locale::Ko => "설정",
        },
        TextKey::RenameChatTip => match locale {
            Locale::En => "Rename",
            Locale::ZhCn => "重命名",
            Locale::ZhTw => "重新命名",
            Locale::Ja => "名前変更",
            Locale::Ko => "이름 바꾸기",
        },
        TextKey::DeleteChatTip => match locale {
            Locale::En => "Delete",
            Locale::ZhCn => "删除",
            Locale::ZhTw => "刪除",
            Locale::Ja => "削除",
            Locale::Ko => "삭제",
        },
        TextKey::PinChatTip => match locale {
            Locale::En => "Pin session",
            Locale::ZhCn => "置顶会话",
            Locale::ZhTw => "釘選對話",
            Locale::Ja => "ピン留め",
            Locale::Ko => "세션 고정",
        },
        TextKey::UnpinChatTip => match locale {
            Locale::En => "Unpin session",
            Locale::ZhCn => "取消置顶",
            Locale::ZhTw => "取消釘選",
            Locale::Ja => "ピン解除",
            Locale::Ko => "고정 해제",
        },
        TextKey::ArchiveChatTip => match locale {
            Locale::En => "Archive session",
            Locale::ZhCn => "归档会话",
            Locale::ZhTw => "封存對話",
            Locale::Ja => "セッションをアーカイブ",
            Locale::Ko => "세션 보관",
        },
        TextKey::UnarchiveChatTip => match locale {
            Locale::En => "Unarchive session",
            Locale::ZhCn => "取消归档",
            Locale::ZhTw => "取消封存",
            Locale::Ja => "アーカイブを解除",
            Locale::Ko => "보관 취소",
        },
        TextKey::AttachImageTip => match locale {
            Locale::En => "Attach an image",
            Locale::ZhCn => "附加图片",
            Locale::ZhTw => "附加圖片",
            Locale::Ja => "画像を添付",
            Locale::Ko => "이미지 첨부",
        },
        TextKey::AttachImageTitle => match locale {
            Locale::En => "Choose images",
            Locale::ZhCn => "选择图片",
            Locale::ZhTw => "選擇圖片",
            Locale::Ja => "画像を選択",
            Locale::Ko => "이미지 선택",
        },
        TextKey::AttachImageFailed => match locale {
            Locale::En => "That image could not be attached (empty or too large)",
            Locale::ZhCn => "无法附加该图片（为空或超出大小限制）",
            Locale::ZhTw => "無法附加該圖片（為空或超出大小限制）",
            Locale::Ja => "画像を添付できませんでした（空、またはサイズ超過）",
            Locale::Ko => "이미지를 첨부할 수 없습니다(비었거나 너무 큼)",
        },
        TextKey::AttachImageLimitReached => match locale {
            Locale::En => "Too many images in one message",
            Locale::ZhCn => "单条消息的图片数量已达上限",
            Locale::ZhTw => "單條訊息的圖片數量已達上限",
            Locale::Ja => "1 通に添付できる画像の上限に達しました",
            Locale::Ko => "한 메시지에 첨부할 수 있는 이미지 수를 초과했습니다",
        },
        TextKey::AttachImageCount => match locale {
            Locale::En => "images",
            Locale::ZhCn => "张图片",
            Locale::ZhTw => "張圖片",
            Locale::Ja => "枚の画像",
            Locale::Ko => "개 이미지",
        },
        TextKey::AttachImageUnsupported => match locale {
            Locale::En => "This model does not accept images",
            Locale::ZhCn => "当前模型不支持图片输入",
            Locale::ZhTw => "目前模型不支援圖片輸入",
            Locale::Ja => "このモデルは画像入力に対応していません",
            Locale::Ko => "이 모델은 이미지 입력을 지원하지 않습니다",
        },
        TextKey::ForkChatTip => match locale {
            Locale::En => "Fork session",
            Locale::ZhCn => "派生会话",
            Locale::ZhTw => "分岔對話",
            Locale::Ja => "セッションを分岐",
            Locale::Ko => "세션 분기",
        },
        TextKey::SaveTitleTip => match locale {
            Locale::En => "Save title",
            Locale::ZhCn => "保存标题",
            Locale::ZhTw => "儲存標題",
            Locale::Ja => "タイトルを保存",
            Locale::Ko => "제목 저장",
        },
        TextKey::CancelRenameTip => match locale {
            Locale::En => "Cancel rename",
            Locale::ZhCn => "取消重命名",
            Locale::ZhTw => "取消重新命名",
            Locale::Ja => "名前変更をキャンセル",
            Locale::Ko => "이름 바꾸기 취소",
        },
        TextKey::DirtyWorktreeTitle => match locale {
            Locale::En => "Uncommitted worktree changes",
            Locale::ZhCn => "Worktree 有未提交改动",
            Locale::ZhTw => "Worktree 有未提交變更",
            Locale::Ja => "未コミットの変更があります",
            Locale::Ko => "커밋되지 않은 변경 사항이 있습니다",
        },
        TextKey::ForceDelete => match locale {
            Locale::En => "Force delete",
            Locale::ZhCn => "强制删除",
            Locale::ZhTw => "強制刪除",
            Locale::Ja => "強制削除",
            Locale::Ko => "강제 삭제",
        },
        TextKey::Cancel => match locale {
            Locale::En => "Cancel",
            Locale::ZhCn => "取消",
            Locale::ZhTw => "取消",
            Locale::Ja => "キャンセル",
            Locale::Ko => "취소",
        },
        TextKey::ComposerPlaceholder => match locale {
            Locale::En => "Ask Quench, @mention files, or type / commands...",
            Locale::ZhCn => "输入指令、@ 引用工作区文件或输入 / 命令…",
            Locale::ZhTw => "輸入指令、@ 引用工作區檔案或輸入 / 命令…",
            Locale::Ja => "指示を入力、@ でファイル参照、/ でコマンド…",
            Locale::Ko => "메시지 입력, @로 파일 참조, /로 명령어…",
        },
        TextKey::ComposerPlaceholderBusy => match locale {
            Locale::En => "Type a follow-up to queue while Quench works...",
            Locale::ZhCn => "运行中可继续输入，按 Enter 加入待发送队列…",
            Locale::ZhTw => "執行中可繼續輸入，按 Enter 加入佇列…",
            Locale::Ja => "実行中に追加入力してキューに追加できます…",
            Locale::Ko => "실행 중 후속 메시지를 입력해 대기열에 추가…",
        },
        TextKey::ComposerPlaceholderHint => match locale {
            Locale::En => "Type / for commands · @ for files",
            Locale::ZhCn => "输入 / 查看命令 · @ 引用文件",
            Locale::ZhTw => "輸入 / 查看指令 · @ 引用檔案",
            Locale::Ja => "/ でコマンド · @ でファイル参照",
            Locale::Ko => "/ 로 명령어 · @ 로 파일 참조",
        },
        TextKey::ComposerPlaceholderShortcut => match locale {
            Locale::En => "Shift+Enter for newline · Send to submit",
            Locale::ZhCn => "Shift+Enter 换行 · 点击发送提交",
            Locale::ZhTw => "Shift+Enter 換行 · 點擊傳送提交",
            Locale::Ja => "Shift+Enter で改行 · 送信で実行",
            Locale::Ko => "Shift+Enter 줄바꿈 · 전송으로 제출",
        },
        TextKey::AttachFilesTip => match locale {
            Locale::En => "Attach workspace files",
            Locale::ZhCn => "附加工作区文件",
            Locale::ZhTw => "附加工作區檔案",
            Locale::Ja => "ワークスペースファイルを添付",
            Locale::Ko => "워크스페이스 파일 첨부",
        },
        TextKey::SwitchWorkspaceTip => match locale {
            Locale::En => "Switch workspace folder",
            Locale::ZhCn => "切换工作区目录",
            Locale::ZhTw => "切換工作區目錄",
            Locale::Ja => "ワークスペースフォルダ切替",
            Locale::Ko => "워크스페이스 폴더 전환",
        },
        TextKey::SelectModelTip => match locale {
            Locale::En => "Switch active provider / model",
            Locale::ZhCn => "切换当前模型配置",
            Locale::ZhTw => "切換目前模型設定",
            Locale::Ja => "モデル・プロファイルを切替",
            Locale::Ko => "활성 모델 프로필 전환",
        },
        TextKey::SendTip => match locale {
            Locale::En => "Send message (Enter)",
            Locale::ZhCn => "发送消息 (Enter)",
            Locale::ZhTw => "傳送訊息 (Enter)",
            Locale::Ja => "送信 (Enter)",
            Locale::Ko => "보내기 (Enter)",
        },
        TextKey::QueuePromptTip => match locale {
            Locale::En => "Queue follow-up message (Enter)",
            Locale::ZhCn => "加入发送队列 (Enter)",
            Locale::ZhTw => "加入傳送佇列 (Enter)",
            Locale::Ja => "キューに追加 (Enter)",
            Locale::Ko => "대기열에 추가 (Enter)",
        },
        TextKey::StopTip => match locale {
            Locale::En => "Stop turn (Esc)",
            Locale::ZhCn => "立即停止当前轮次 (Esc)",
            Locale::ZhTw => "立即停止目前輪次 (Esc)",
            Locale::Ja => "実行を停止 (Esc)",
            Locale::Ko => "현재 턴 중지 (Esc)",
        },
        TextKey::EscToStop => match locale {
            Locale::En => "Esc to stop",
            Locale::ZhCn => "按 Esc 停止",
            Locale::ZhTw => "按 Esc 停止",
            Locale::Ja => "Esc で停止",
            Locale::Ko => "Esc로 중지",
        },
        TextKey::ManageModelsInSettings => match locale {
            Locale::En => "Manage models in Settings...",
            Locale::ZhCn => "在设置中管理模型配置…",
            Locale::ZhTw => "在設定中管理模型設定…",
            Locale::Ja => "設定でモデルを管理…",
            Locale::Ko => "설정에서 모델 관리…",
        },
        TextKey::NoSavedProfilesYet => match locale {
            Locale::En => "No saved profiles yet",
            Locale::ZhCn => "尚未保存模型配置",
            Locale::ZhTw => "尚未儲存模型設定",
            Locale::Ja => "保存済みプロファイルがありません",
            Locale::Ko => "저장된 프로필이 없습니다",
        },
        TextKey::QueuedPromptsLabel => match locale {
            Locale::En => "Queued",
            Locale::ZhCn => "待发送队列",
            Locale::ZhTw => "待傳送佇列",
            Locale::Ja => "待機中",
            Locale::Ko => "대기열",
        },
        TextKey::MoveQueuedUpTip => match locale {
            Locale::En => "Move up in queue",
            Locale::ZhCn => "上移优先级",
            Locale::ZhTw => "上移優先順序",
            Locale::Ja => "上へ移動",
            Locale::Ko => "위로 이동",
        },
        TextKey::EditQueuedTip => match locale {
            Locale::En => "Edit in composer",
            Locale::ZhCn => "放回输入框编辑",
            Locale::ZhTw => "放回輸入框編輯",
            Locale::Ja => "入力欄へ戻して編集",
            Locale::Ko => "입력창으로 가져와 편집",
        },
        TextKey::RemoveQueuedTip => match locale {
            Locale::En => "Remove from queue",
            Locale::ZhCn => "移出队列",
            Locale::ZhTw => "移出佇列",
            Locale::Ja => "キューから削除",
            Locale::Ko => "대기열에서 제거",
        },
        TextKey::MoveQueuedDownTip => match locale {
            Locale::En => "Move down in queue",
            Locale::ZhCn => "下移优先级",
            Locale::ZhTw => "下移優先順序",
            Locale::Ja => "下へ移動",
            Locale::Ko => "아래로 이동",
        },
        TextKey::SendQueuedNowTip => match locale {
            Locale::En => "Send now",
            Locale::ZhCn => "立即发送",
            Locale::ZhTw => "立即傳送",
            Locale::Ja => "今すぐ送信",
            Locale::Ko => "지금 보내기",
        },
        TextKey::EmptyDraftAttachmentLabel => match locale {
            Locale::En => "(attachments only)",
            Locale::ZhCn => "（仅附件）",
            Locale::ZhTw => "（僅附件）",
            Locale::Ja => "（添付のみ）",
            Locale::Ko => "(첨부 파일만)",
        },
        TextKey::ModeLabel => match locale {
            Locale::En => "Mode",
            Locale::ZhCn => "模式",
            Locale::ZhTw => "模式",
            Locale::Ja => "モード",
            Locale::Ko => "모드",
        },
        TextKey::ModeAgent => match locale {
            Locale::En => "Agent",
            Locale::ZhCn => "代理",
            Locale::ZhTw => "代理",
            Locale::Ja => "エージェント",
            Locale::Ko => "에이전트",
        },
        TextKey::ModeAgentDesc => match locale {
            Locale::En => "Standard coding agent with configured approval rules",
            Locale::ZhCn => "标准编码协作模式，按权限策略执行",
            Locale::ZhTw => "標準編碼協作模式，依權限策略執行",
            Locale::Ja => "通常の開発エージェント（権限ルールに従う）",
            Locale::Ko => "권한 정책을 따르는 표준 코딩 에이전트",
        },
        TextKey::ModePlan => match locale {
            Locale::En => "Plan",
            Locale::ZhCn => "规划",
            Locale::ZhTw => "規劃",
            Locale::Ja => "プラン",
            Locale::Ko => "계획",
        },
        TextKey::ModePlanDesc => match locale {
            Locale::En => "Read-only inspection and planning; blocks edits and shell",
            Locale::ZhCn => "只读分析与规划方案，禁止改写文件与执行命令",
            Locale::ZhTw => "唯讀分析與規劃方案，禁止改寫檔案與執行命令",
            Locale::Ja => "読み取り専用の設計・計画モード（変更・実行を禁止）",
            Locale::Ko => "읽기 전용 분석/계획 모드 (편집 및 명령 차단)",
        },
        TextKey::ModeGoal => match locale {
            Locale::En => "Goal",
            Locale::ZhCn => "目标",
            Locale::ZhTw => "目標",
            Locale::Ja => "ゴール",
            Locale::Ko => "목표",
        },
        TextKey::ModeGoalDesc => match locale {
            Locale::En => "Autonomous execution with higher step budget until verified",
            Locale::ZhCn => "高步数自主闭环执行，直至目标通过验收",
            Locale::ZhTw => "高步數自主閉環執行，直到目標通過驗收",
            Locale::Ja => "達成・検証まで自律的に完遂（ステップ上限拡張）",
            Locale::Ko => "목표 검증까지 자율 연속 실행 (스텝 확장)",
        },
        TextKey::PermissionLabel => match locale {
            Locale::En => "Permissions",
            Locale::ZhCn => "权限",
            Locale::ZhTw => "權限",
            Locale::Ja => "権限",
            Locale::Ko => "권한",
        },
        TextKey::PermAsk => match locale {
            Locale::En => "Ask",
            Locale::ZhCn => "询问",
            Locale::ZhTw => "詢問",
            Locale::Ja => "確認する",
            Locale::Ko => "확인",
        },
        TextKey::PermAskDesc => match locale {
            Locale::En => "Approve every file change and shell command",
            Locale::ZhCn => "每次写文件与执行命令均需人工审批",
            Locale::ZhTw => "每次寫檔與執行命令皆須人工審批",
            Locale::Ja => "すべての編集・コマンド実行を確認",
            Locale::Ko => "모든 파일 변경 및 명령 실행 확인",
        },
        TextKey::PermAcceptEdits => match locale {
            Locale::En => "Accept Edits",
            Locale::ZhCn => "自动编辑",
            Locale::ZhTw => "自動編輯",
            Locale::Ja => "編集を自動許可",
            Locale::Ko => "편집 자동 허용",
        },
        TextKey::PermAcceptEditsDesc => match locale {
            Locale::En => "Auto-apply file edits; still ask before running commands",
            Locale::ZhCn => "自动应用文件修改，执行 Shell 命令前仍询问",
            Locale::ZhTw => "自動套用檔案修改，執行 Shell 命令前仍詢問",
            Locale::Ja => "ファイル編集は自動承認、コマンド実行のみ確認",
            Locale::Ko => "파일 편집은 자동 승인, 명령 실행만 확인",
        },
        TextKey::PermAuto => match locale {
            Locale::En => "Auto",
            Locale::ZhCn => "全自动",
            Locale::ZhTw => "全自動",
            Locale::Ja => "すべて自動",
            Locale::Ko => "모두 자동",
        },
        TextKey::PermAutoDesc => match locale {
            Locale::En => "Auto-approve edits and commands inside workspace sandbox",
            Locale::ZhCn => "在工作区沙箱内自动放行编辑与命令",
            Locale::ZhTw => "在工作區沙盒內自動放行編輯與命令",
            Locale::Ja => "サンドボックス内の編集・コマンドを自動承認",
            Locale::Ko => "워크스페이스 샌드박스 내 편집 및 명령 자동 승인",
        },
        TextKey::PermLockedInGoal => match locale {
            Locale::En => "Permissions are automatically full-auto in Goal mode",
            Locale::ZhCn => "目标模式下自动启用全自动沙箱权限",
            Locale::ZhTw => "目標模式下自動啟用全自動沙盒權限",
            Locale::Ja => "ゴールモードでは自動的にすべて自動になります",
            Locale::Ko => "목표 모드에서는 자동으로 전체 허용됩니다",
        },
        TextKey::SlashCompactDesc => match locale {
            Locale::En => "Summarize older turns to free context budget",
            Locale::ZhCn => "摘要较早对话以释放上下文额度",
            Locale::ZhTw => "摘要較早對話以釋放上下文額度",
            Locale::Ja => "古い会話を要約してコンテキストを節約",
            Locale::Ko => "이전 대화를 요약하여 컨텍스트 확보",
        },
        TextKey::SlashNewDesc => match locale {
            Locale::En => "Start a new chat session",
            Locale::ZhCn => "新建普通会话",
            Locale::ZhTw => "新增一般對話",
            Locale::Ja => "新しいチャットを開始",
            Locale::Ko => "새 채팅 세션 시작",
        },
        TextKey::SlashWorktreeDesc => match locale {
            Locale::En => "Start an isolated git worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "分離された Git Worktree セッションを開始",
            Locale::Ko => "격리된 Git Worktree 세션 시작",
        },
        TextKey::SlashDrawerDesc => match locale {
            Locale::En => "Toggle the right Worktree & Files drawer",
            Locale::ZhCn => "展开或收起右侧 Worktree 与文件抽屉",
            Locale::ZhTw => "展開或收合右側 Worktree 與檔案抽屜",
            Locale::Ja => "右側の Worktree・ファイルドロワーを切替",
            Locale::Ko => "오른쪽 Worktree 및 파일 서랍 토글",
        },
        TextKey::SlashThemeDesc => match locale {
            Locale::En => "Switch between Warm Dark and Warm Light",
            Locale::ZhCn => "切换暖炭黑与暖米白主题",
            Locale::ZhTw => "切換暖炭黑與暖米白主題",
            Locale::Ja => "Warm Dark と Warm Light を切替",
            Locale::Ko => "Warm Dark와 Warm Light 테마 전환",
        },
        TextKey::SlashExportDesc => match locale {
            Locale::En => "Copy conversation transcript as Markdown",
            Locale::ZhCn => "将当前对话导出并复制为 Markdown",
            Locale::ZhTw => "將目前對話匯出並複製為 Markdown",
            Locale::Ja => "会話を Markdown としてコピー",
            Locale::Ko => "대화를 Markdown으로 복사",
        },
        TextKey::SlashSettingsDesc => match locale {
            Locale::En => "Open Settings modal",
            Locale::ZhCn => "打开设置面板",
            Locale::ZhTw => "開啟設定面板",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
        },
        TextKey::SlashClearDesc => match locale {
            Locale::En => "Clear the composer draft",
            Locale::ZhCn => "清空当前输入草稿",
            Locale::ZhTw => "清空目前輸入草稿",
            Locale::Ja => "入力中の下書きを消去",
            Locale::Ko => "입력 초안 지우기",
        },
        TextKey::SlashRevokeDesc => match locale {
            Locale::En => "Revoke approvals granted for this session",
            Locale::ZhCn => "撤销本会话内已授予的许可",
            Locale::ZhTw => "撤銷本工作階段內已授予的許可",
            Locale::Ja => "このセッションで許可した内容を取り消す",
            Locale::Ko => "이 세션에서 허용한 항목 취소",
        },
        TextKey::SlashRevokeNone => match locale {
            Locale::En => "No session-wide approvals to revoke",
            Locale::ZhCn => "当前没有可撤销的会话内许可",
            Locale::ZhTw => "目前沒有可撤銷的工作階段內許可",
            Locale::Ja => "取り消せるセッション許可はありません",
            Locale::Ko => "취소할 세션 허용이 없습니다",
        },
        TextKey::SlashImportDesc => match locale {
            Locale::En => "Import a transcript file as a new session",
            Locale::ZhCn => "导入会话记录文件为新会话",
            Locale::ZhTw => "匯入對話記錄檔為新工作階段",
            Locale::Ja => "記録ファイルを新しいセッションとして取り込む",
            Locale::Ko => "기록 파일을 새 세션으로 가져오기",
        },
        TextKey::ImportTranscriptTitle => match locale {
            Locale::En => "Import a transcript",
            Locale::ZhCn => "导入会话记录",
            Locale::ZhTw => "匯入對話記錄",
            Locale::Ja => "記録を取り込む",
            Locale::Ko => "기록 가져오기",
        },
        TextKey::ImportTranscriptFailed => match locale {
            Locale::En => "Import failed",
            Locale::ZhCn => "导入失败",
            Locale::ZhTw => "匯入失敗",
            Locale::Ja => "取り込みに失敗しました",
            Locale::Ko => "가져오기 실패",
        },
        TextKey::ImportTranscriptEmpty => match locale {
            Locale::En => "The file contains no messages to import",
            Locale::ZhCn => "文件中没有可导入的消息",
            Locale::ZhTw => "檔案中沒有可匯入的訊息",
            Locale::Ja => "取り込めるメッセージがありません",
            Locale::Ko => "가져올 메시지가 없습니다",
        },
        TextKey::MentionFilesHeader => match locale {
            Locale::En => "Workspace files",
            Locale::ZhCn => "引用工作区文件",
            Locale::ZhTw => "引用工作區檔案",
            Locale::Ja => "ワークスペースファイル",
            Locale::Ko => "워크스페이스 파일",
        },
        TextKey::MentionNoMatches => match locale {
            Locale::En => "No matching files",
            Locale::ZhCn => "未找到匹配文件",
            Locale::ZhTw => "找不到符合的檔案",
            Locale::Ja => "一致するファイルがありません",
            Locale::Ko => "일치하는 파일 없음",
        },
        TextKey::SuggestionHint => match locale {
            Locale::En => "Tab to accept · Esc to ignore",
            Locale::ZhCn => "Tab 采纳 · Esc 忽略",
            Locale::ZhTw => "Tab 採用 · Esc 忽略",
            Locale::Ja => "Tab で確定 · Esc で閉じる",
            Locale::Ko => "Tab으로 선택 · Esc로 닫기",
        },
        TextKey::Copy => match locale {
            Locale::En => "Copy",
            Locale::ZhCn => "复制",
            Locale::ZhTw => "複製",
            Locale::Ja => "コピー",
            Locale::Ko => "복사",
        },
        TextKey::Copied => match locale {
            Locale::En => "Copied",
            Locale::ZhCn => "已复制",
            Locale::ZhTw => "已複製",
            Locale::Ja => "コピー済み",
            Locale::Ko => "복사됨",
        },
        TextKey::ScrollToBottom => match locale {
            Locale::En => "Scroll to bottom",
            Locale::ZhCn => "回到底部",
            Locale::ZhTw => "捲動到底部",
            Locale::Ja => "最下部へ",
            Locale::Ko => "맨 아래로",
        },
        TextKey::StreamingLabel => match locale {
            Locale::En => "Streaming…",
            Locale::ZhCn => "正在输出…",
            Locale::ZhTw => "正在輸出…",
            Locale::Ja => "出力中…",
            Locale::Ko => "출력 중…",
        },
        TextKey::LiveOutputLabel => match locale {
            Locale::En => "Live output (last 12 lines)",
            Locale::ZhCn => "实时输出（最近 12 行）",
            Locale::ZhTw => "即時輸出（最近 12 行）",
            Locale::Ja => "ライブ出力（直近12行）",
            Locale::Ko => "실시간 출력 (최근 12줄)",
        },
        TextKey::ArgumentsLabel => match locale {
            Locale::En => "Arguments",
            Locale::ZhCn => "参数",
            Locale::ZhTw => "參數",
            Locale::Ja => "引数",
            Locale::Ko => "인수",
        },
        TextKey::ConsoleLabel => match locale {
            Locale::En => "Console",
            Locale::ZhCn => "控制台输出",
            Locale::ZhTw => "主控台輸出",
            Locale::Ja => "コンソール",
            Locale::Ko => "콘솔",
        },
        TextKey::OutputLabel => match locale {
            Locale::En => "Output",
            Locale::ZhCn => "返回结果",
            Locale::ZhTw => "回傳結果",
            Locale::Ja => "出力結果",
            Locale::Ko => "출력",
        },
        TextKey::OpenInEditor => match locale {
            Locale::En => "Open in Editor",
            Locale::ZhCn => "在编辑器中打开",
            Locale::ZhTw => "在編輯器中開啟",
            Locale::Ja => "エディタで開く",
            Locale::Ko => "에디터에서 열기",
        },
        TextKey::ContextCompactedLabel => match locale {
            Locale::En => "Context compacted",
            Locale::ZhCn => "上下文已压缩",
            Locale::ZhTw => "上下文已壓縮",
            Locale::Ja => "コンテキスト圧縮済み",
            Locale::Ko => "컨텍스트 압축됨",
        },
        TextKey::CloseTip => match locale {
            Locale::En => "Close (Esc)",
            Locale::ZhCn => "关闭 (Esc)",
            Locale::ZhTw => "關閉 (Esc)",
            Locale::Ja => "閉じる (Esc)",
            Locale::Ko => "닫기 (Esc)",
        },
        TextKey::DisplayTruncated => match locale {
            Locale::En => "[display truncated]",
            Locale::ZhCn => "[显示已截断]",
            Locale::ZhTw => "[顯示已截斷]",
            Locale::Ja => "[表示を省略]",
            Locale::Ko => "[표시 생략됨]",
        },
        TextKey::PlanArtifactSaved => match locale {
            Locale::En => "Plan saved to",
            Locale::ZhCn => "计划已保存到",
            Locale::ZhTw => "計畫已儲存到",
            Locale::Ja => "プランを保存しました:",
            Locale::Ko => "계획을 저장했습니다:",
        },
        TextKey::TodoStripTitle => match locale {
            Locale::En => "Tasks",
            Locale::ZhCn => "任务进度",
            Locale::ZhTw => "任務進度",
            Locale::Ja => "タスク",
            Locale::Ko => "작업",
        },
        TextKey::TodoHidden => match locale {
            Locale::En => "more",
            Locale::ZhCn => "更多",
            Locale::ZhTw => "更多",
            Locale::Ja => "件を省略",
            Locale::Ko => "개 더",
        },
        TextKey::ConsoleLimitReached => match locale {
            Locale::En => "[console output limit reached]",
            Locale::ZhCn => "[已达控制台输出上限]",
            Locale::ZhTw => "[已達主控台輸出上限]",
            Locale::Ja => "[コンソール出力の上限に達しました]",
            Locale::Ko => "[콘솔 출력 한도에 도달했습니다]",
        },
        TextKey::EditFileTitle => match locale {
            Locale::En => "Edit file",
            Locale::ZhCn => "修改文件",
            Locale::ZhTw => "修改檔案",
            Locale::Ja => "ファイル編集",
            Locale::Ko => "파일 편집",
        },
        TextKey::CreateFileTitle => match locale {
            Locale::En => "Create file",
            Locale::ZhCn => "新建文件",
            Locale::ZhTw => "新增檔案",
            Locale::Ja => "ファイル作成",
            Locale::Ko => "파일 생성",
        },
        TextKey::RunCommandTitle => match locale {
            Locale::En => "Run command",
            Locale::ZhCn => "执行命令",
            Locale::ZhTw => "執行命令",
            Locale::Ja => "コマンド実行",
            Locale::Ko => "명령 실행",
        },
        TextKey::ConfirmMergeHint => match locale {
            Locale::En => "Click Confirm to merge back into base branch.",
            Locale::ZhCn => "点击确认以合并回基础分支。",
            Locale::ZhTw => "點擊確認以合併回基礎分支。",
            Locale::Ja => "確認をクリックしてベースブランチにマージします。",
            Locale::Ko => "확인을 클릭해 기본 브랜치로 병합하세요.",
        },
        TextKey::MergedWorktreeRemoved => match locale {
            Locale::En => " (worktree removed)",
            Locale::ZhCn => "（worktree 已删除）",
            Locale::ZhTw => "（worktree 已刪除）",
            Locale::Ja => "（worktree を削除しました）",
            Locale::Ko => " (worktree 제거됨)",
        },
        TextKey::ExecuteToolTitle => match locale {
            Locale::En => "Execute tool",
            Locale::ZhCn => "执行工具",
            Locale::ZhTw => "執行工具",
            Locale::Ja => "ツール実行",
            Locale::Ko => "도구 실행",
        },
        TextKey::StopTurnTip => match locale {
            Locale::En => "Stop turn (Esc)",
            Locale::ZhCn => "终止本轮（Esc）",
            Locale::ZhTw => "終止本輪（Esc）",
            Locale::Ja => "このターンを停止 (Esc)",
            Locale::Ko => "이 턴 중지 (Esc)",
        },
        TextKey::RejectFeedbackPlaceholder => match locale {
            Locale::En => "Reject with feedback (optional)...",
            Locale::ZhCn => "输入拒绝理由（可选）…",
            Locale::ZhTw => "輸入拒絕理由（可選）…",
            Locale::Ja => "却下理由を入力（任意）…",
            Locale::Ko => "거절 사유 입력 (선택 사항)…",
        },
        TextKey::Deny => match locale {
            Locale::En => "Deny",
            Locale::ZhCn => "拒绝",
            Locale::ZhTw => "拒絕",
            Locale::Ja => "拒否",
            Locale::Ko => "거절",
        },
        TextKey::Allow => match locale {
            Locale::En => "Allow",
            Locale::ZhCn => "允许",
            Locale::ZhTw => "允許",
            Locale::Ja => "許可",
            Locale::Ko => "허용",
        },
        TextKey::AllowForSession => match locale {
            Locale::En => "Allow for session",
            Locale::ZhCn => "本会话内允许",
            Locale::ZhTw => "本工作階段內允許",
            Locale::Ja => "このセッションで許可",
            Locale::Ko => "이 세션에서 허용",
        },
        TextKey::WorktreeTab => match locale {
            Locale::En => "Worktree",
            Locale::ZhCn => "分支隔离",
            Locale::ZhTw => "分支隔離",
            Locale::Ja => "Worktree",
            Locale::Ko => "Worktree",
        },
        TextKey::FilesTab => match locale {
            Locale::En => "Files",
            Locale::ZhCn => "文件",
            Locale::ZhTw => "檔案",
            Locale::Ja => "ファイル",
            Locale::Ko => "파일",
        },
        TextKey::PrimaryWorkspaceSession => match locale {
            Locale::En => "Primary workspace session",
            Locale::ZhCn => "主工作区会话",
            Locale::ZhTw => "主工作區工作階段",
            Locale::Ja => "メインワークスペース",
            Locale::Ko => "기본 워크스페이스 세션",
        },
        TextKey::WorktreeRequiresGit => match locale {
            Locale::En => "Worktree isolation requires a Git repository.",
            Locale::ZhCn => "Worktree 隔离需要当前目录为 Git 仓库。",
            Locale::ZhTw => "Worktree 隔離需要目前目錄為 Git 儲存庫。",
            Locale::Ja => "Worktree 分離には Git リポジトリが必要です。",
            Locale::Ko => "Worktree 격리는 Git 저장소가 필요합니다.",
        },
        TextKey::WorktreeCreateReady => match locale {
            Locale::En => {
                "This chat runs directly in your workspace. Start a Worktree session to isolate edits on a temporary branch and merge safely back."
            }
            Locale::ZhCn => {
                "当前会话直接作用于主工作区。点击下方可创建独立临时分支与目录，并在完成后安全合回主分支。"
            }
            Locale::ZhTw => {
                "目前對話直接作用於主工作區。點擊下方可建立獨立暫存分支與目錄，並在完成後安全合回主分支。"
            }
            Locale::Ja => {
                "このチャットはメイン作業ツリーで動作しています。Worktree セッションで一時ブランチへ分離できます。"
            }
            Locale::Ko => {
                "이 대화는 기본 작업 공간에서 실행됩니다. 임시 브랜치로 분리하려면 Worktree 세션을 시작하세요."
            }
        },
        TextKey::CreateWorktreeSession => match locale {
            Locale::En => "Create Worktree session",
            Locale::ZhCn => "创建 Worktree 会话",
            Locale::ZhTw => "建立 Worktree 工作階段",
            Locale::Ja => "Worktree セッションを作成",
            Locale::Ko => "Worktree 세션 만들기",
        },
        TextKey::NoFilesTouchedYet => match locale {
            Locale::En => "Files read or edited in this session will appear here.",
            Locale::ZhCn => "本会话中读取或编辑过的文件会显示在此处。",
            Locale::ZhTw => "本對話中讀取或編輯過的檔案會顯示在此處。",
            Locale::Ja => "このセッションで参照・編集したファイルが表示されます。",
            Locale::Ko => "이 세션에서 읽거나 편집한 파일이 여기에 표시됩니다.",
        },
        TextKey::NoFileChangesAhead => match locale {
            Locale::En => "No file changes ahead of base branch",
            Locale::ZhCn => "相对基线分支暂无文件变更",
            Locale::ZhTw => "相對於基準分支尚無檔案變更",
            Locale::Ja => "ベースブランチからの変更はありません",
            Locale::Ko => "기준 브랜치 대비 파일 변경 없음",
        },
        TextKey::LoadingDiff => match locale {
            Locale::En => "Loading diff…",
            Locale::ZhCn => "正在加载变更…",
            Locale::ZhTw => "正在載入變更…",
            Locale::Ja => "差分を読み込み中…",
            Locale::Ko => "변경 사항 로딩 중…",
        },
        TextKey::DiffPending => match locale {
            Locale::En => "Diff pending",
            Locale::ZhCn => "待刷新变更",
            Locale::ZhTw => "待重新整理變更",
            Locale::Ja => "差分未取得",
            Locale::Ko => "차이 대기 중",
        },
        TextKey::Refresh => match locale {
            Locale::En => "Refresh",
            Locale::ZhCn => "刷新",
            Locale::ZhTw => "重新整理",
            Locale::Ja => "更新",
            Locale::Ko => "새로고침",
        },
        TextKey::SquashIntoOneCommit => match locale {
            Locale::En => "Squash into one commit",
            Locale::ZhCn => "压缩为单次提交 (Squash)",
            Locale::ZhTw => "壓縮為單次提交 (Squash)",
            Locale::Ja => "1コミットに Squash",
            Locale::Ko => "하나의 커밋으로 Squash",
        },
        TextKey::CreateMergeCommit => match locale {
            Locale::En => "Create merge commit",
            Locale::ZhCn => "保留合并提交 (Merge)",
            Locale::ZhTw => "保留合併提交 (Merge)",
            Locale::Ja => "マージコミットを作成",
            Locale::Ko => "병합 커밋 생성",
        },
        TextKey::AutoCommitDirtyWorktree => match locale {
            Locale::En => "Auto-commit dirty worktree",
            Locale::ZhCn => "合并前自动提交 Worktree 改动",
            Locale::ZhTw => "合併前自動提交 Worktree 變更",
            Locale::Ja => "未コミット変更を自動コミット",
            Locale::Ko => "변경 사항 자동 커밋",
        },
        TextKey::CleanUpAfterMerge => match locale {
            Locale::En => "Clean up worktree after merge",
            Locale::ZhCn => "合并成功后自动清理 Worktree",
            Locale::ZhTw => "合併成功後自動清理 Worktree",
            Locale::Ja => "マージ後に Worktree を削除",
            Locale::Ko => "병합 후 Worktree 정리",
        },
        TextKey::CommitMessage => match locale {
            Locale::En => "Commit message",
            Locale::ZhCn => "提交说明",
            Locale::ZhTw => "提交訊息",
            Locale::Ja => "コミットメッセージ",
            Locale::Ko => "커밋 메시지",
        },
        TextKey::MergeToBasePrefix => match locale {
            Locale::En => "Merge to",
            Locale::ZhCn => "合并到",
            Locale::ZhTw => "合併到",
            Locale::Ja => "マージ先:",
            Locale::Ko => "병합 대상:",
        },
        TextKey::ConfirmMergePrefix => match locale {
            Locale::En => "Confirm merge",
            Locale::ZhCn => "确认合并",
            Locale::ZhTw => "確認合併",
            Locale::Ja => "マージを確定",
            Locale::Ko => "병합 확인",
        },
        TextKey::CopyGitCommand => match locale {
            Locale::En => "Copy git command",
            Locale::ZhCn => "复制 Git 命令",
            Locale::ZhTw => "複製 Git 指令",
            Locale::Ja => "Git コマンドをコピー",
            Locale::Ko => "Git 명령 복사",
        },
        TextKey::CloseDrawer => match locale {
            Locale::En => "Close drawer",
            Locale::ZhCn => "关闭侧栏",
            Locale::ZhTw => "關閉側欄",
            Locale::Ja => "ドロワーを閉じる",
            Locale::Ko => "서랍 닫기",
        },
        TextKey::SwitchMergeStrategy => match locale {
            Locale::En => "Switch merge strategy",
            Locale::ZhCn => "切换合并策略",
            Locale::ZhTw => "切換合併策略",
            Locale::Ja => "マージ戦略を切り替え",
            Locale::Ko => "병합 전략 전환",
        },
        TextKey::TouchRead => match locale {
            Locale::En => "Read",
            Locale::ZhCn => "读取",
            Locale::ZhTw => "讀取",
            Locale::Ja => "参照",
            Locale::Ko => "읽기",
        },
        TextKey::TouchEdit => match locale {
            Locale::En => "Edit",
            Locale::ZhCn => "编辑",
            Locale::ZhTw => "編輯",
            Locale::Ja => "編集",
            Locale::Ko => "편집",
        },
        TextKey::TouchWrite => match locale {
            Locale::En => "Write",
            Locale::ZhCn => "写入",
            Locale::ZhTw => "寫入",
            Locale::Ja => "書き込み",
            Locale::Ko => "쓰기",
        },
        TextKey::TouchSearch => match locale {
            Locale::En => "Search",
            Locale::ZhCn => "搜索",
            Locale::ZhTw => "搜尋",
            Locale::Ja => "検索",
            Locale::Ko => "검색",
        },
        TextKey::TouchRun => match locale {
            Locale::En => "Run",
            Locale::ZhCn => "运行",
            Locale::ZhTw => "執行",
            Locale::Ja => "実行",
            Locale::Ko => "실행",
        },
        TextKey::TouchTool => match locale {
            Locale::En => "Tool",
            Locale::ZhCn => "工具",
            Locale::ZhTw => "工具",
            Locale::Ja => "ツール",
            Locale::Ko => "도구",
        },
        TextKey::SearchPlaceholder => match locale {
            Locale::En => "Search conversations or commands...",
            Locale::ZhCn => "搜索历史会话或命令…",
            Locale::ZhTw => "搜尋歷史對話或命令…",
            Locale::Ja => "会話やコマンドを検索…",
            Locale::Ko => "대화 또는 명령 검색…",
        },
        TextKey::CommandsSection => match locale {
            Locale::En => "Commands",
            Locale::ZhCn => "命令",
            Locale::ZhTw => "命令",
            Locale::Ja => "コマンド",
            Locale::Ko => "명령어",
        },
        TextKey::ConversationsSection => match locale {
            Locale::En => "Conversations",
            Locale::ZhCn => "会话",
            Locale::ZhTw => "對話",
            Locale::Ja => "会話一覧",
            Locale::Ko => "대화",
        },
        TextKey::NoMatchingResults => match locale {
            Locale::En => "No matching conversations or commands",
            Locale::ZhCn => "没有匹配的会话或命令",
            Locale::ZhTw => "沒有符合的對話或命令",
            Locale::Ja => "一致する結果がありません",
            Locale::Ko => "일치하는 대화나 명령이 없습니다",
        },
        TextKey::CmdNewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
        },
        TextKey::CmdNewWorktree => match locale {
            Locale::En => "New isolated Worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "新規 Worktree 分離セッション",
            Locale::Ko => "새 격리 Worktree 세션",
        },
        TextKey::CmdToggleSidebar => match locale {
            Locale::En => "Toggle left sidebar",
            Locale::ZhCn => "展开 / 收起左侧边栏",
            Locale::ZhTw => "展開 / 收合左側邊欄",
            Locale::Ja => "左サイドバーを切替",
            Locale::Ko => "왼쪽 사이드바 전환",
        },
        TextKey::CmdToggleDrawer => match locale {
            Locale::En => "Toggle Worktree & Files drawer",
            Locale::ZhCn => "展开 / 收起 Worktree 与文件抽屉",
            Locale::ZhTw => "展開 / 收合 Worktree 與檔案抽屜",
            Locale::Ja => "Worktree・ファイルドロワー切替",
            Locale::Ko => "Worktree 및 파일 서랍 전환",
        },
        TextKey::CmdCompact => match locale {
            Locale::En => "Compact conversation context",
            Locale::ZhCn => "压缩当前对话上下文",
            Locale::ZhTw => "壓縮目前對話上下文",
            Locale::Ja => "会話コンテキストを圧縮",
            Locale::Ko => "대화 컨텍스트 압축",
        },
        TextKey::CmdExportMarkdown => match locale {
            Locale::En => "Export conversation as Markdown",
            Locale::ZhCn => "导出并复制当前对话为 Markdown",
            Locale::ZhTw => "匯出並複製目前對話為 Markdown",
            Locale::Ja => "会話を Markdown としてコピー",
            Locale::Ko => "대화를 Markdown으로 내보내기",
        },
        TextKey::CmdToggleTheme => match locale {
            Locale::En => "Switch Warm Dark / Warm Light theme",
            Locale::ZhCn => "切换暖炭黑 / 暖米白主题",
            Locale::ZhTw => "切換暖炭黑 / 暖米白主題",
            Locale::Ja => "Warm Dark / Warm Light を切替",
            Locale::Ko => "Warm Dark / Warm Light 테마 전환",
        },
        TextKey::CmdOpenSettings => match locale {
            Locale::En => "Open Settings",
            Locale::ZhCn => "打开设置",
            Locale::ZhTw => "開啟設定",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
        },
        TextKey::WelcomeConfigureProvider => match locale {
            Locale::En => "Welcome to Quench — configure a provider",
            Locale::ZhCn => "欢迎使用 Quench — 请先配置模型接口",
            Locale::ZhTw => "歡迎使用 Quench — 請先設定模型介面",
            Locale::Ja => "Quench へようこそ — プロバイダーを設定",
            Locale::Ko => "Quench 시작 — 공급자를 설정하세요",
        },
        TextKey::TabProviders => match locale {
            Locale::En => "Providers",
            Locale::ZhCn => "模型接口",
            Locale::ZhTw => "模型介面",
            Locale::Ja => "プロバイダー",
            Locale::Ko => "공급자",
        },
        TextKey::TabAppearance => match locale {
            Locale::En => "Appearance",
            Locale::ZhCn => "外观与语言",
            Locale::ZhTw => "外觀與語言",
            Locale::Ja => "外観・言語",
            Locale::Ko => "외관 및 언어",
        },
        TextKey::TabEditor => match locale {
            Locale::En => "Editor",
            Locale::ZhCn => "编辑器",
            Locale::ZhTw => "編輯器",
            Locale::Ja => "エディタ",
            Locale::Ko => "에디터",
        },
        TextKey::TabShortcuts => match locale {
            Locale::En => "Shortcuts",
            Locale::ZhCn => "快捷键",
            Locale::ZhTw => "快捷鍵",
            Locale::Ja => "ショートカット",
            Locale::Ko => "단축키",
        },
        TextKey::SavedProfiles => match locale {
            Locale::En => "Saved profiles",
            Locale::ZhCn => "已保存配置",
            Locale::ZhTw => "已儲存設定",
            Locale::Ja => "保存済みプロファイル",
            Locale::Ko => "저장된 프로필",
        },
        TextKey::DisplayName => match locale {
            Locale::En => "Display name",
            Locale::ZhCn => "名称",
            Locale::ZhTw => "名稱",
            Locale::Ja => "表示名",
            Locale::Ko => "표시 이름",
        },
        TextKey::ModelLabel => match locale {
            Locale::En => "Model",
            Locale::ZhCn => "模型 ID",
            Locale::ZhTw => "模型 ID",
            Locale::Ja => "モデル",
            Locale::Ko => "모델",
        },
        TextKey::ApiBaseUrlLabel => match locale {
            Locale::En => "OpenAI-compatible API base URL",
            Locale::ZhCn => "OpenAI 兼容接口地址 (Base URL)",
            Locale::ZhTw => "OpenAI 相容介面位址 (Base URL)",
            Locale::Ja => "OpenAI 互換 API ベース URL",
            Locale::Ko => "OpenAI 호환 API 기본 URL",
        },
        TextKey::ApiKeyLabel => match locale {
            Locale::En => "API key",
            Locale::ZhCn => "API 密钥",
            Locale::ZhTw => "API 金鑰",
            Locale::Ja => "API キー",
            Locale::Ko => "API 키",
        },
        TextKey::TestConnection => match locale {
            Locale::En => "Test Connection",
            Locale::ZhCn => "测试连接",
            Locale::ZhTw => "測試連線",
            Locale::Ja => "接続テスト",
            Locale::Ko => "연결 테스트",
        },
        TextKey::TestingConnection => match locale {
            Locale::En => "Testing connection…",
            Locale::ZhCn => "正在测试连通性…",
            Locale::ZhTw => "正在測試連線…",
            Locale::Ja => "接続テスト中…",
            Locale::Ko => "연결 테스트 중…",
        },
        TextKey::MaxStepsLabel => match locale {
            Locale::En => "Max steps",
            Locale::ZhCn => "最大步数",
            Locale::ZhTw => "最大步數",
            Locale::Ja => "最大ステップ",
            Locale::Ko => "최대 스텝",
        },
        TextKey::ContextWindowLabel => match locale {
            Locale::En => "Context window",
            Locale::ZhCn => "上下文窗口",
            Locale::ZhTw => "上下文視窗",
            Locale::Ja => "コンテキスト長",
            Locale::Ko => "컨텍스트 크기",
        },
        TextKey::AutoCompactPctLabel => match locale {
            Locale::En => "Auto-compact %",
            Locale::ZhCn => "自动压缩比例 %",
            Locale::ZhTw => "自動壓縮比例 %",
            Locale::Ja => "自動圧縮 %",
            Locale::Ko => "자동 압축 %",
        },
        TextKey::ProviderHeadersLabel => match locale {
            Locale::En => "Extra request headers",
            Locale::ZhCn => "额外请求头",
            Locale::ZhTw => "額外請求標頭",
            Locale::Ja => "追加リクエストヘッダー",
            Locale::Ko => "추가 요청 헤더",
        },
        TextKey::McpServersLabel => match locale {
            Locale::En => "MCP servers (JSON)",
            Locale::ZhCn => "MCP 服务器（JSON）",
            Locale::ZhTw => "MCP 伺服器（JSON）",
            Locale::Ja => "MCP サーバー（JSON）",
            Locale::Ko => "MCP 서버 (JSON)",
        },
        TextKey::Delete => match locale {
            Locale::En => "Delete",
            Locale::ZhCn => "删除",
            Locale::ZhTw => "刪除",
            Locale::Ja => "削除",
            Locale::Ko => "삭제",
        },
        TextKey::UseThisProfile => match locale {
            Locale::En => "Use this profile",
            Locale::ZhCn => "设为当前使用",
            Locale::ZhTw => "設為目前使用",
            Locale::Ja => "この設定を使用",
            Locale::Ko => "이 프로필 사용",
        },
        TextKey::SaveAndApply => match locale {
            Locale::En => "Save & Apply",
            Locale::ZhCn => "保存并应用",
            Locale::ZhTw => "儲存並套用",
            Locale::Ja => "保存して適用",
            Locale::Ko => "저장 및 적용",
        },
        TextKey::LanguageSection => match locale {
            Locale::En => "Language",
            Locale::ZhCn => "界面语言",
            Locale::ZhTw => "介面語言",
            Locale::Ja => "表示言語",
            Locale::Ko => "언어",
        },
        TextKey::FollowSystem => match locale {
            Locale::En => "Auto (System)",
            Locale::ZhCn => "跟随系统",
            Locale::ZhTw => "跟隨系統",
            Locale::Ja => "システムに従う",
            Locale::Ko => "시스템 설정 따름",
        },
        TextKey::ThemePaletteSection => match locale {
            Locale::En => "Theme palette",
            Locale::ZhCn => "主题配色",
            Locale::ZhTw => "主題配色",
            Locale::Ja => "カラーテーマ",
            Locale::Ko => "테마 팔레트",
        },
        TextKey::WarmDarkName => match locale {
            Locale::En => "Warm Dark",
            Locale::ZhCn => "暖炭黑",
            Locale::ZhTw => "暖炭黑",
            Locale::Ja => "ウォームダーク",
            Locale::Ko => "웜 다크",
        },
        TextKey::WarmLightName => match locale {
            Locale::En => "Warm Light",
            Locale::ZhCn => "暖米白",
            Locale::ZhTw => "暖米白",
            Locale::Ja => "ウォームライト",
            Locale::Ko => "웜 라이트",
        },
        TextKey::ActiveBadge => match locale {
            Locale::En => "Active",
            Locale::ZhCn => "使用中",
            Locale::ZhTw => "使用中",
            Locale::Ja => "適用中",
            Locale::Ko => "사용 중",
        },
        TextKey::FontSizeSection => match locale {
            Locale::En => "Reading text size",
            Locale::ZhCn => "阅读字号",
            Locale::ZhTw => "閱讀字號",
            Locale::Ja => "文字サイズ",
            Locale::Ko => "글자 크기",
        },
        TextKey::FontCompact => match locale {
            Locale::En => "Compact",
            Locale::ZhCn => "紧凑",
            Locale::ZhTw => "緊湊",
            Locale::Ja => "コンパクト",
            Locale::Ko => "작게",
        },
        TextKey::FontDefault => match locale {
            Locale::En => "Default",
            Locale::ZhCn => "标准",
            Locale::ZhTw => "標準",
            Locale::Ja => "標準",
            Locale::Ko => "기본",
        },
        TextKey::FontComfortable => match locale {
            Locale::En => "Comfortable",
            Locale::ZhCn => "舒适",
            Locale::ZhTw => "舒適",
            Locale::Ja => "大きめ",
            Locale::Ko => "크게",
        },
        TextKey::EditorTitle => match locale {
            Locale::En => "External editor",
            Locale::ZhCn => "外部编辑器联动",
            Locale::ZhTw => "外部編輯器連動",
            Locale::Ja => "外部エディタ設定",
            Locale::Ko => "외부 에디터",
        },
        TextKey::EditorCommandLabel => match locale {
            Locale::En => "Editor command template",
            Locale::ZhCn => "编辑器启动命令",
            Locale::ZhTw => "編輯器啟動指令",
            Locale::Ja => "起動コマンドテンプレート",
            Locale::Ko => "에디터 실행 명령",
        },
        TextKey::EditorHint => match locale {
            Locale::En => {
                "Leave blank to default to VS Code (`code -g <file>:<line>`). Supports `{path}` / `{line}` placeholders."
            }
            Locale::ZhCn => {
                "留空默认调用 VS Code（`code -g <file>:<line>`），支持 `{path}` 与 `{line}` 占位符。"
            }
            Locale::ZhTw => {
                "留空預設呼叫 VS Code（`code -g <file>:<line>`），支援 `{path}` 與 `{line}` 佔位符。"
            }
            Locale::Ja => {
                "空欄で VS Code (`code -g <file>:<line>`) を使用。`{path}` / `{line}` に対応。"
            }
            Locale::Ko => {
                "비워 두면 VS Code(`code -g <file>:<line>`)를 사용합니다. `{path}` / `{line}` 지원."
            }
        },
        TextKey::SaveEditor => match locale {
            Locale::En => "Save editor",
            Locale::ZhCn => "保存设置",
            Locale::ZhTw => "儲存設定",
            Locale::Ja => "保存",
            Locale::Ko => "저장",
        },
        TextKey::ShortcutsTitle => match locale {
            Locale::En => "Keyboard shortcuts & composer triggers",
            Locale::ZhCn => "快捷键与输入框触发器",
            Locale::ZhTw => "快捷鍵與輸入框觸發器",
            Locale::Ja => "ショートカットと入力トリガー",
            Locale::Ko => "단축키 및 입력 트리거",
        },
        TextKey::ShortcutSend => match locale {
            Locale::En => "Send or queue message",
            Locale::ZhCn => "发送消息（运行中自动入队）",
            Locale::ZhTw => "傳送訊息（執行中自動排隊）",
            Locale::Ja => "送信 / 実行中はキュー追加",
            Locale::Ko => "전송 / 실행 중 대기열 추가",
        },
        TextKey::ShortcutNewline => match locale {
            Locale::En => "Insert newline",
            Locale::ZhCn => "换行",
            Locale::ZhTw => "換行",
            Locale::Ja => "改行",
            Locale::Ko => "줄바꿈",
        },
        TextKey::ShortcutSearch => match locale {
            Locale::En => "Search & Command Palette",
            Locale::ZhCn => "全局搜索与命令面板",
            Locale::ZhTw => "全域搜尋與命令面板",
            Locale::Ja => "検索・コマンドパレット",
            Locale::Ko => "검색 및 명령 팔레트",
        },
        TextKey::ShortcutNewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
        },
        TextKey::ShortcutSidebar => match locale {
            Locale::En => "Toggle sidebar",
            Locale::ZhCn => "切换侧边栏",
            Locale::ZhTw => "切換側邊欄",
            Locale::Ja => "サイドバー切替",
            Locale::Ko => "사이드바 전환",
        },
        TextKey::ShortcutSettings => match locale {
            Locale::En => "Open Settings",
            Locale::ZhCn => "打开设置",
            Locale::ZhTw => "開啟設定",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
        },
        TextKey::ShortcutStop => match locale {
            Locale::En => "Stop active turn / Dismiss modal",
            Locale::ZhCn => "停止当前轮次 / 关闭弹窗",
            Locale::ZhTw => "停止目前輪次 / 關閉彈窗",
            Locale::Ja => "実行停止 / モーダルを閉じる",
            Locale::Ko => "실행 중지 / 창 닫기",
        },
        TextKey::ShortcutSlash => match locale {
            Locale::En => "Slash commands in composer",
            Locale::ZhCn => "输入框内斜杠命令菜单",
            Locale::ZhTw => "輸入框內斜線命令選單",
            Locale::Ja => "スラッシュコマンド補完",
            Locale::Ko => "슬래시 명령어 메뉴",
        },
        TextKey::ShortcutMention => match locale {
            Locale::En => "Mention workspace files",
            Locale::ZhCn => "输入框内 @ 引用工作区文件",
            Locale::ZhTw => "輸入框內 @ 引用工作區檔案",
            Locale::Ja => "@ でワークスペースファイル参照",
            Locale::Ko => "@로 워크스페이스 파일 참조",
        },
        TextKey::StateIdle => match locale {
            Locale::En => "Idle",
            Locale::ZhCn => "空闲",
            Locale::ZhTw => "閒置",
            Locale::Ja => "待機中",
            Locale::Ko => "대기 중",
        },
        TextKey::StateThinking => match locale {
            Locale::En => "Thinking",
            Locale::ZhCn => "思考中",
            Locale::ZhTw => "思考中",
            Locale::Ja => "考え中",
            Locale::Ko => "생각 중",
        },
        TextKey::StateAwaitingApproval => match locale {
            Locale::En => "Awaiting approval",
            Locale::ZhCn => "等待审批",
            Locale::ZhTw => "等待審批",
            Locale::Ja => "承認待ち",
            Locale::Ko => "승인 대기",
        },
        TextKey::StateExecutingTool => match locale {
            Locale::En => "Executing tool",
            Locale::ZhCn => "执行工具",
            Locale::ZhTw => "執行工具",
            Locale::Ja => "ツール実行中",
            Locale::Ko => "도구 실행 중",
        },
        TextKey::StateCancelling => match locale {
            Locale::En => "Cancelling",
            Locale::ZhCn => "正在取消",
            Locale::ZhTw => "正在取消",
            Locale::Ja => "キャンセル中",
            Locale::Ko => "취소 중",
        },
        TextKey::StatusIdle => match locale {
            Locale::En => "idle",
            Locale::ZhCn => "空闲",
            Locale::ZhTw => "閒置",
            Locale::Ja => "待機",
            Locale::Ko => "대기",
        },
        TextKey::StatusRunning => match locale {
            Locale::En => "running",
            Locale::ZhCn => "运行中",
            Locale::ZhTw => "執行中",
            Locale::Ja => "実行中",
            Locale::Ko => "실행 중",
        },
        TextKey::StatusError => match locale {
            Locale::En => "error",
            Locale::ZhCn => "错误",
            Locale::ZhTw => "錯誤",
            Locale::Ja => "エラー",
            Locale::Ko => "오류",
        },
        TextKey::RuntimeDisconnected => match locale {
            Locale::En => "Agent runtime disconnected",
            Locale::ZhCn => "Agent 运行时已断开连接",
            Locale::ZhTw => "Agent 執行階段已中斷連線",
            Locale::Ja => "エージェントのランタイムが切断されました",
            Locale::Ko => "에이전트 런타임 연결이 끊어졌습니다",
        },
        TextKey::RuntimeNotRunning => match locale {
            Locale::En => "Agent runtime is not running",
            Locale::ZhCn => "Agent 运行时未启动",
            Locale::ZhTw => "Agent 執行階段未啟動",
            Locale::Ja => "エージェントのランタイムが起動していません",
            Locale::Ko => "에이전트 런타임이 실행 중이 아닙니다",
        },
        TextKey::ChooseWorkspaceTitle => match locale {
            Locale::En => "Choose a workspace",
            Locale::ZhCn => "选择工作区文件夹",
            Locale::ZhTw => "選擇工作區資料夾",
            Locale::Ja => "ワークスペースを選択",
            Locale::Ko => "워크스페이스 선택",
        },
        TextKey::ShortcutsGroupSession => match locale {
            Locale::En => "Conversations",
            Locale::ZhCn => "会话",
            Locale::ZhTw => "工作階段",
            Locale::Ja => "セッション",
            Locale::Ko => "세션",
        },
        TextKey::ShortcutsGroupNavigation => match locale {
            Locale::En => "Panels & search",
            Locale::ZhCn => "面板与搜索",
            Locale::ZhTw => "面板與搜尋",
            Locale::Ja => "パネルと検索",
            Locale::Ko => "패널 및 검색",
        },
        TextKey::ShortcutsGroupComposer => match locale {
            Locale::En => "Composer",
            Locale::ZhCn => "输入框",
            Locale::ZhTw => "輸入框",
            Locale::Ja => "入力欄",
            Locale::Ko => "입력창",
        },
        TextKey::ShortcutShowShortcuts => match locale {
            Locale::En => "Show this shortcut sheet",
            Locale::ZhCn => "显示此快捷键清单",
            Locale::ZhTw => "顯示此快速鍵清單",
            Locale::Ja => "このショートカット一覧を表示",
            Locale::Ko => "이 단축키 목록 표시",
        },
        TextKey::ShortcutAttachImage => match locale {
            Locale::En => "Attach an image to the composer",
            Locale::ZhCn => "给输入框附加图片",
            Locale::ZhTw => "附加圖片至輸入框",
            Locale::Ja => "入力欄に画像を添付",
            Locale::Ko => "입력창에 이미지 첨부",
        },
        TextKey::ShortcutPasteImage => match locale {
            Locale::En => "Paste an image from the clipboard",
            Locale::ZhCn => "从剪贴板粘贴图片",
            Locale::ZhTw => "從剪貼簿貼上圖片",
            Locale::Ja => "クリップボードから画像を貼り付け",
            Locale::Ko => "클립보드에서 이미지 붙여넣기",
        },
        TextKey::ShortcutsHint => match locale {
            Locale::En => "Press Esc to close",
            Locale::ZhCn => "按 Esc 关闭",
            Locale::ZhTw => "按 Esc 關閉",
            Locale::Ja => "Esc で閉じる",
            Locale::Ko => "Esc 로 닫기",
        },
        TextKey::TabTools => match locale {
            Locale::En => "Tools",
            Locale::ZhCn => "工具",
            Locale::ZhTw => "工具",
            Locale::Ja => "ツール",
            Locale::Ko => "도구",
        },
        TextKey::ComputerUseLabel => match locale {
            Locale::En => "Computer use",
            Locale::ZhCn => "计算机使用",
            Locale::ZhTw => "電腦使用",
            Locale::Ja => "コンピュータ操作",
            Locale::Ko => "컴퓨터 사용",
        },
        TextKey::ComputerUseHint => match locale {
            Locale::En => {
                "Screenshot, click, type and key tools drive the real desktop and bypass the workspace sandbox. Applies to new sessions."
            }
            Locale::ZhCn => {
                "截屏、点击、输入文本与按键工具会直接操控真实桌面，并越过工作区沙箱。仅对新会话生效。"
            }
            Locale::ZhTw => {
                "截圖、點擊、輸入文字與按鍵工具會直接操控真實桌面，並越過工作區沙箱。僅對新工作階段生效。"
            }
            Locale::Ja => {
                "スクリーンショット・クリック・文字入力・キー入力のツールは実際のデスクトップを操作し、ワークスペースのサンドボックスを越えます。新しいセッションから有効です。"
            }
            Locale::Ko => {
                "스크린샷·클릭·텍스트 입력·키 입력 도구는 실제 데스크톱을 조작하며 작업 공간 샌드박스를 우회합니다. 새 세션에만 적용됩니다."
            }
        },
        TextKey::ComputerUseOn => match locale {
            Locale::En => "Enabled",
            Locale::ZhCn => "已启用",
            Locale::ZhTw => "已啟用",
            Locale::Ja => "有効",
            Locale::Ko => "사용",
        },
        TextKey::ComputerUseOff => match locale {
            Locale::En => "Disabled",
            Locale::ZhCn => "已停用",
            Locale::ZhTw => "已停用",
            Locale::Ja => "無効",
            Locale::Ko => "사용 안 함",
        },
        TextKey::PreviewClose => match locale {
            Locale::En => "Close preview",
            Locale::ZhCn => "关闭预览",
            Locale::ZhTw => "關閉預覽",
            Locale::Ja => "プレビューを閉じる",
            Locale::Ko => "미리보기 닫기",
        },
        TextKey::PreviewLoading => match locale {
            Locale::En => "Loading file…",
            Locale::ZhCn => "正在加载文件…",
            Locale::ZhTw => "正在載入檔案…",
            Locale::Ja => "ファイルを読み込み中…",
            Locale::Ko => "파일 불러오는 중…",
        },
        TextKey::PreviewTruncated => match locale {
            Locale::En => "Truncated: the panel shows the head of a large file",
            Locale::ZhCn => "文件较大，预览只显示开头部分",
            Locale::ZhTw => "檔案較大，預覽只顯示開頭部分",
            Locale::Ja => "ファイルが大きいため、先頭部分のみ表示しています",
            Locale::Ko => "파일이 커서 앞부분만 표시합니다",
        },
        TextKey::PreviewImageHint => match locale {
            Locale::En => "Attach the image to the composer to let the model see it",
            Locale::ZhCn => "需要模型看图时，请把图片附加到输入框",
            Locale::ZhTw => "需要模型看圖時，請把圖片附加到輸入框",
            Locale::Ja => "モデルに画像を見せたいときは入力欄に添付してください",
            Locale::Ko => "모델이 이미지를 보게 하려면 입력창에 첨부하세요",
        },
        TextKey::PreviewBinary => match locale {
            Locale::En => "Binary file",
            Locale::ZhCn => "二进制文件",
            Locale::ZhTw => "二進位檔案",
            Locale::Ja => "バイナリファイル",
            Locale::Ko => "바이너리 파일",
        },
        TextKey::WorkerBadge => match locale {
            Locale::En => "task",
            Locale::ZhCn => "子任务",
            Locale::ZhTw => "子任務",
            Locale::Ja => "サブタスク",
            Locale::Ko => "하위 작업",
        },
        TextKey::ArchivedBadge => match locale {
            Locale::En => "archived",
            Locale::ZhCn => "已归档",
            Locale::ZhTw => "已封存",
            Locale::Ja => "アーカイブ済み",
            Locale::Ko => "보관됨",
        },
    }
}

/// Formats `Context compacted · X → Y messages` in `locale`.
pub fn fmt_compacted_pill(locale: Locale, before: usize, after: usize) -> String {
    match locale {
        Locale::En => format!("Context compacted · {before} → {after} messages"),
        Locale::ZhCn => format!("上下文已压缩 · {before} → {after} 条消息"),
        Locale::ZhTw => format!("上下文已壓縮 · {before} → {after} 則訊息"),
        Locale::Ja => format!("コンテキスト圧縮済み · {before} → {after} 件"),
        Locale::Ko => format!("컨텍스트 압축됨 · {before} → {after}개 메시지"),
    }
}

/// Formats active budget helper line in Settings → Providers.
pub fn fmt_active_budget(locale: Locale, compact_pct: u32, window_tokens: u32) -> String {
    match locale {
        Locale::En => {
            format!("Active budget: auto-compact at {compact_pct}% of {window_tokens} tokens")
        }
        Locale::ZhCn => {
            format!("当前预算：达到 {window_tokens} tokens 的 {compact_pct}% 时自动压缩")
        }
        Locale::ZhTw => {
            format!("目前預算：達到 {window_tokens} tokens 的 {compact_pct}% 時自動壓縮")
        }
        Locale::Ja => {
            format!("現在の予算：{window_tokens} tokens の {compact_pct}% で自動圧縮")
        }
        Locale::Ko => {
            format!("활성 예산: {window_tokens} tokens의 {compact_pct}% 도달 시 자동 압축")
        }
    }
}

/// Formats `"Auto (System · <native>)"`.
pub fn fmt_follow_system(locale: Locale, detected: Locale) -> String {
    format!(
        "{} ({})",
        t(locale, TextKey::FollowSystem),
        detected.native_name()
    )
}

/// Localized `Retry 1/3 in 2000ms · rate limited` notice for the amber retry bar.
pub fn fmt_retry_notice(
    locale: Locale,
    attempt: u32,
    max_attempts: u32,
    delay_ms: u64,
    reason: &str,
) -> String {
    match locale {
        Locale::En => format!("Retry {attempt}/{max_attempts} in {delay_ms}ms · {reason}"),
        Locale::ZhCn => format!("第 {attempt}/{max_attempts} 次重试，{delay_ms} 毫秒后 · {reason}"),
        Locale::ZhTw => format!("第 {attempt}/{max_attempts} 次重試，{delay_ms} 毫秒後 · {reason}"),
        Locale::Ja => {
            format!("{attempt}/{max_attempts} 回目の再試行まで {delay_ms} ミリ秒 · {reason}")
        }
        Locale::Ko => {
            format!("{max_attempts}회 중 {attempt}번째 재시도, {delay_ms}ms 후 · {reason}")
        }
    }
}

/// Formats `<source> → <base>: N file(s)` for a completed merge.
pub fn fmt_merged_into(
    locale: Locale,
    source_branch: &str,
    base_branch: &str,
    changed_files: usize,
) -> String {
    match locale {
        Locale::En => {
            format!("Merged {source_branch} into {base_branch}: {changed_files} file(s), commit ")
        }
        Locale::ZhCn => {
            format!("已将 {source_branch} 合并到 {base_branch}：{changed_files} 个文件，提交 ")
        }
        Locale::ZhTw => {
            format!("已將 {source_branch} 合併到 {base_branch}：{changed_files} 個檔案，提交 ")
        }
        Locale::Ja => format!(
            "{source_branch} を {base_branch} にマージしました: {changed_files} ファイル、コミット "
        ),
        Locale::Ko => format!(
            "{source_branch}을(를) {base_branch}에 병합했습니다: 파일 {changed_files}개, 커밋 "
        ),
    }
}

/// Formats the "main workspace is dirty" merge blocker.
pub fn fmt_main_dirty(locale: Locale, path: &str) -> String {
    match locale {
        Locale::En => format!("{path} has uncommitted changes — commit or stash them first:"),
        Locale::ZhCn => format!("{path} 有未提交的更改 — 请先提交或暂存："),
        Locale::ZhTw => format!("{path} 有未提交的變更 — 請先提交或暫存："),
        Locale::Ja => {
            format!("{path} に未コミットの変更があります — 先にコミットかスタッシュしてください:")
        }
        Locale::Ko => {
            format!("{path}에 커밋되지 않은 변경 사항이 있습니다 — 먼저 커밋하거나 스태시하세요:")
        }
    }
}

/// Formats the "worktree still has uncommitted changes" merge blocker.
pub fn fmt_source_dirty(locale: Locale, path: &str) -> String {
    match locale {
        Locale::En => format!(
            "worktree {path} has uncommitted changes — enable auto-commit or commit them first:"
        ),
        Locale::ZhCn => {
            format!("Worktree {path} 有未提交的更改 — 请开启合并前自动提交，或先手动提交：")
        }
        Locale::ZhTw => {
            format!("Worktree {path} 有未提交的變更 — 請開啟合併前自動提交，或先手動提交：")
        }
        Locale::Ja => format!(
            "Worktree {path} に未コミットの変更があります — マージ前の自動コミットを有効にするか、先にコミットしてください:"
        ),
        Locale::Ko => format!(
            "Worktree {path}에 커밋되지 않은 변경 사항이 있습니다 — 병합 전 자동 커밋을 켜거나 먼저 커밋하세요:"
        ),
    }
}

/// Formats the merge-conflict notice.
pub fn fmt_merge_conflict(
    locale: Locale,
    branch: &str,
    base_branch: &str,
    conflicts: usize,
) -> String {
    match locale {
        Locale::En => format!(
            "Conflict merging {branch} into {base_branch} (aborted cleanly): {conflicts} file(s)"
        ),
        Locale::ZhCn => {
            format!("合并 {branch} 到 {base_branch} 时发生冲突（已安全中止）：{conflicts} 个文件")
        }
        Locale::ZhTw => {
            format!("合併 {branch} 到 {base_branch} 時發生衝突（已安全中止）：{conflicts} 個檔案")
        }
        Locale::Ja => format!(
            "{branch} を {base_branch} にマージ中に競合しました（安全に中止済み）: {conflicts} ファイル"
        ),
        Locale::Ko => format!(
            "{branch}을(를) {base_branch}에 병합하는 중 충돌했습니다(안전하게 중단됨): 파일 {conflicts}개"
        ),
    }
}

/// Formats the one-line worktree diff summary, e.g. `2 个文件 · +41 −7`.
pub fn fmt_diff_summary(
    locale: Locale,
    files: usize,
    insertions: usize,
    deletions: usize,
) -> String {
    match locale {
        Locale::En => format!("{files} file(s) · +{insertions} −{deletions}"),
        Locale::ZhCn => format!("{files} 个文件 · +{insertions} −{deletions}"),
        Locale::ZhTw => format!("{files} 個檔案 · +{insertions} −{deletions}"),
        Locale::Ja => format!("{files} ファイル · +{insertions} −{deletions}"),
        Locale::Ko => format!("파일 {files}개 · +{insertions} −{deletions}"),
    }
}

/// Localized label of an agent runtime state.
pub const fn state_label(locale: Locale, state: quench_core::AgentState) -> &'static str {
    use quench_core::AgentState;
    match state {
        AgentState::Idle => t(locale, TextKey::StateIdle),
        AgentState::Thinking => t(locale, TextKey::StateThinking),
        AgentState::AwaitingApproval => t(locale, TextKey::StateAwaitingApproval),
        AgentState::ExecutingTool => t(locale, TextKey::StateExecutingTool),
        AgentState::Cancelling => t(locale, TextKey::StateCancelling),
    }
}

/// Formats the `turn N cancelled` system notice.
pub fn fmt_turn_cancelled(locale: Locale, turn_id: u64) -> String {
    match locale {
        Locale::En => format!("turn {turn_id} cancelled"),
        Locale::ZhCn => format!("第 {turn_id} 轮已取消"),
        Locale::ZhTw => format!("第 {turn_id} 輪已取消"),
        Locale::Ja => format!("ターン {turn_id} をキャンセルしました"),
        Locale::Ko => format!("턴 {turn_id} 취소됨"),
    }
}

/// Formats the `turn N: <message>` system notice for a turn-scoped error.
pub fn fmt_turn_error(locale: Locale, turn_id: u64, message: &str) -> String {
    match locale {
        Locale::En => format!("turn {turn_id}: {message}"),
        Locale::ZhCn => format!("第 {turn_id} 轮：{message}"),
        Locale::ZhTw => format!("第 {turn_id} 輪：{message}"),
        Locale::Ja => format!("ターン {turn_id}: {message}"),
        Locale::Ko => format!("턴 {turn_id}: {message}"),
    }
}

/// Formats the drawer's diff-query failure line.
pub fn fmt_diff_failed(locale: Locale, message: &str) -> String {
    match locale {
        Locale::En => format!("could not read the diff: {message}"),
        Locale::ZhCn => format!("无法读取变更：{message}"),
        Locale::ZhTw => format!("無法讀取變更：{message}"),
        Locale::Ja => format!("差分を取得できません: {message}"),
        Locale::Ko => format!("변경 사항을 읽을 수 없습니다: {message}"),
    }
}
/// Formats the approval header detail for a command run, e.g.
/// `运行 `cargo test` 于 D:\repo`. The tool layer produces an English
/// `Run `cmd` in dir` summary, so the UI rebuilds it in the active language.
///
/// `cwd` is optional because `run_command` treats a missing `cwd` as the workspace
/// root (`.`). In that case the directory suffix is dropped rather than rendered as
/// a bare `于 .`, which reads as noise in every language.
pub fn fmt_run_command_summary(locale: Locale, command: &str, cwd: Option<&str>) -> String {
    let dir = cwd.filter(|dir| !dir.is_empty() && *dir != ".");
    match (locale, dir) {
        (Locale::En, Some(dir)) => format!("Run `{command}` in {dir}"),
        (Locale::En, None) => format!("Run `{command}`"),
        (Locale::ZhCn, Some(dir)) => format!("运行 `{command}` 于 {dir}"),
        (Locale::ZhCn, None) => format!("运行 `{command}`"),
        (Locale::ZhTw, Some(dir)) => format!("執行 `{command}` 於 {dir}"),
        (Locale::ZhTw, None) => format!("執行 `{command}`"),
        (Locale::Ja, Some(dir)) => format!("{dir} で `{command}` を実行"),
        (Locale::Ja, None) => format!("`{command}` を実行"),
        (Locale::Ko, Some(dir)) => format!("{dir} 에서 `{command}` 실행"),
        (Locale::Ko, None) => format!("`{command}` 실행"),
    }
}

/// Formats the trailing "N more diff lines omitted" marker of an approval card.
pub fn fmt_diff_omitted(locale: Locale, omitted: usize) -> String {
    match locale {
        Locale::En => format!("… {omitted} more diff lines omitted"),
        Locale::ZhCn => format!("… 另有 {omitted} 行差异未显示"),
        Locale::ZhTw => format!("… 另有 {omitted} 行差異未顯示"),
        Locale::Ja => format!("… 残り {omitted} 行の差分は省略"),
        Locale::Ko => format!("… 나머지 {omitted} 행 차이 생략됨"),
    }
}

/// Formats the notice announcing a plan artifact written by a read-only mode.
pub fn fmt_plan_artifact(locale: Locale, display: &str, truncated: bool) -> String {
    let head = format!("{} `{display}`", t(locale, TextKey::PlanArtifactSaved));
    if truncated {
        format!("{head} {}", t(locale, TextKey::DisplayTruncated))
    } else {
        head
    }
}

/// Formats the `done/total` counter in the todo strip header.
pub fn fmt_todo_summary(locale: Locale, done: usize, total: usize) -> String {
    match locale {
        Locale::En => format!("{done}/{total} done"),
        Locale::ZhCn => format!("已完成 {done}/{total}"),
        Locale::ZhTw => format!("已完成 {done}/{total}"),
        Locale::Ja => format!("完了 {done}/{total}"),
        Locale::Ko => format!("완료 {done}/{total}"),
    }
}

/// Formats the "+N more" tail of the todo strip when items do not fit.
pub fn fmt_todo_hidden(locale: Locale, hidden: usize) -> String {
    match locale {
        Locale::En => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::ZhCn => format!("还有 {hidden} 项{}", t(locale, TextKey::TodoHidden)),
        Locale::ZhTw => format!("還有 {hidden} 項{}", t(locale, TextKey::TodoHidden)),
        Locale::Ja => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::Ko => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
    }
}

/// Localizes the placeholder title of a session that has no messages yet.
///
/// `quench-core` persists the untranslated `New Session` default, so the sidebar
/// would otherwise leak that English string into a localized UI. Titles the user
/// has edited are returned unchanged.
pub fn session_title(locale: Locale, title: &str) -> &str {
    let trimmed = title.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("new session")
        || trimmed.eq_ignore_ascii_case("new chat")
        || trimmed == "新会话"
        || trimmed == "新工作階段"
        || trimmed == "新しいセッション"
        || trimmed == "새 세션"
    {
        return t(locale, TextKey::SessionPlaceholderTitle);
    }
    title
}

#[test]
fn session_placeholder_title_is_localized_but_user_titles_survive() {
    // `quench-core` persists the untranslated default, so the sidebar must translate it.
    for locale in ALL_LOCALES {
        let localized = t(locale, TextKey::SessionPlaceholderTitle);
        for placeholder in ["New Session", "new session", "  New Session  ", "New chat"] {
            assert_eq!(
                session_title(locale, placeholder),
                localized,
                "{locale:?} must localize the {placeholder:?} placeholder"
            );
        }
        // A real title must pass through untouched.
        assert_eq!(session_title(locale, "Fix the parser"), "Fix the parser");
    }
    assert_eq!(session_title(Locale::ZhCn, "New Session"), "新会话");
    assert_eq!(session_title(Locale::En, "New Session"), "New Session");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_locale_handles_bcp47_and_posix_variants() {
        assert_eq!(resolve_locale("zh-CN"), Locale::ZhCn);
        assert_eq!(resolve_locale("zh_CN.UTF-8"), Locale::ZhCn);
        assert_eq!(resolve_locale("zh-Hans-CN"), Locale::ZhCn);
        assert_eq!(resolve_locale("zh-SG"), Locale::ZhCn);
        assert_eq!(resolve_locale("zh-TW"), Locale::ZhTw);
        assert_eq!(resolve_locale("zh_HK.UTF-8"), Locale::ZhTw);
        assert_eq!(resolve_locale("zh-Hant-TW"), Locale::ZhTw);
        assert_eq!(resolve_locale("ja-JP"), Locale::Ja);
        assert_eq!(resolve_locale("ko_KR"), Locale::Ko);
        assert_eq!(resolve_locale("en-US"), Locale::En);
        assert_eq!(resolve_locale("fr-FR"), Locale::En);
        assert_eq!(resolve_locale(""), Locale::En);
    }

    #[test]
    fn language_setting_round_trips_persistable_values() {
        assert_eq!(LanguageSetting::from_setting(None), LanguageSetting::Auto);
        assert_eq!(
            LanguageSetting::from_setting(Some("auto")),
            LanguageSetting::Auto
        );
        assert_eq!(
            LanguageSetting::from_setting(Some("zh-CN")),
            LanguageSetting::Fixed(Locale::ZhCn)
        );
        assert_eq!(LanguageSetting::Fixed(Locale::Ja).as_str(), "ja");
        assert_eq!(LanguageSetting::Auto.as_str(), "auto");
    }

    #[test]
    fn every_locale_provides_non_empty_core_strings() {
        let sample_keys = [
            TextKey::WelcomeTitle,
            TextKey::NewChat,
            TextKey::ComposerPlaceholder,
            TextKey::ModeAgent,
            TextKey::ModePlan,
            TextKey::ModeGoal,
            TextKey::PermAsk,
            TextKey::PermAcceptEdits,
            TextKey::PermAuto,
            TextKey::Allow,
            TextKey::Deny,
            TextKey::Settings,
            TextKey::FollowSystem,
        ];
        for locale in ALL_LOCALES {
            assert!(!locale.native_name().is_empty());
            for key in sample_keys {
                assert!(!t(locale, key).trim().is_empty(), "{locale:?} / {key:?}");
            }
        }
    }
}

#[test]
fn every_text_key_is_localized_in_every_locale() {
    // `ALL_TEXT_KEYS` is kept exhaustive by the `match` in `t`; iterating it here
    // proves no locale silently falls back to an empty string.
    for locale in ALL_LOCALES {
        for key in ALL_TEXT_KEYS {
            let text = t(locale, *key);
            assert!(
                !text.trim().is_empty(),
                "{locale:?} / {key:?} must not be empty"
            );
        }
    }
}

#[test]
fn run_command_summary_is_rebuilt_in_every_locale() {
    // The tool layer emits an English `Run \`cmd\` in dir` summary; the approval
    // header must not leak it into a localized UI.
    for locale in ALL_LOCALES {
        let text = fmt_run_command_summary(locale, "cargo test", Some("D:\\repo"));
        assert!(
            text.contains("cargo test") && text.contains("D:\\repo"),
            "{locale:?} must keep the command and the directory: {text}"
        );
        if locale != Locale::En {
            assert!(
                !text.starts_with("Run "),
                "{locale:?} must not fall back to English: {text}"
            );
        }
    }
}

#[test]
fn run_command_summary_drops_the_workspace_root_suffix() {
    // `run_command` defaults a missing `cwd` to the workspace root, so the header
    // must not render a bare `于 .` / `in .` suffix.
    for locale in ALL_LOCALES {
        for cwd in [None, Some("."), Some("")] {
            let text = fmt_run_command_summary(locale, "cargo test", cwd);
            assert!(
                text.contains("cargo test"),
                "{locale:?} must keep the command for cwd {cwd:?}: {text}"
            );
            assert!(
                !text.contains('`') || text.matches('`').count() == 2,
                "{locale:?} must keep exactly one code span: {text}"
            );
            assert!(
                !text.ends_with(" .") && !text.ends_with(" .`") && !text.contains("in ."),
                "{locale:?} must drop a bare root suffix for cwd {cwd:?}: {text}"
            );
        }
    }
}

#[test]
fn diff_omitted_marker_is_localized() {
    for locale in ALL_LOCALES {
        let text = fmt_diff_omitted(locale, 12);
        assert!(
            text.contains("12"),
            "{locale:?} must keep the count: {text}"
        );
    }
}
