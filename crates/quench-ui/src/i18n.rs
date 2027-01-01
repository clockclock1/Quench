//! Internationalization (i18n) catalog and automatic OS locale detection.
//!
//! Keeps all user-facing desktop strings in a single compile-time checked match
//! across nine shipped languages (`English`, `简体中文`, `繁體中文`, `日本語`,
//! `한국어`, `Deutsch`, `Español`, `Français`, `Português (Brasil)`), defaulting to
//! [`LanguageSetting::Auto`] resolved from the host OS.

/// Text shared by model capabilities, composer and global defaults.
pub(crate) const fn thinking_level_key(level: quench_core::ThinkingLevel) -> TextKey {
    use quench_core::ThinkingLevel::*;
    match level {
        Off => TextKey::ThinkingOff,
        Minimal => TextKey::ThinkingMinimal,
        Low => TextKey::ThinkingLow,
        Medium => TextKey::ThinkingMedium,
        High => TextKey::ThinkingHigh,
        XHigh => TextKey::ThinkingXHigh,
        Max => TextKey::ThinkingMax,
    }
}

/// Supported desktop UI languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    En,
    ZhCn,
    ZhTw,
    Ja,
    Ko,
    De,
    Es,
    Fr,
    PtBr,
}

/// Every shipped UI language in display order.
pub const ALL_LOCALES: [Locale; 9] = [
    Locale::En,
    Locale::ZhCn,
    Locale::ZhTw,
    Locale::Ja,
    Locale::Ko,
    Locale::De,
    Locale::Es,
    Locale::Fr,
    Locale::PtBr,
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
            Self::De => "de",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::PtBr => "pt-BR",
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
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::PtBr => "Português (Brasil)",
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

/// Maps a BCP-47 or POSIX locale tag (e.g. `zh-CN`, `zh_TW.UTF-8`, `ja-JP`, `pt_BR`) to [`Locale`].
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
    if cleaned == "de" || cleaned.starts_with("de-") {
        return Locale::De;
    }
    if cleaned == "es" || cleaned.starts_with("es-") {
        return Locale::Es;
    }
    if cleaned == "fr" || cleaned.starts_with("fr-") {
        return Locale::Fr;
    }
    if cleaned == "pt" || cleaned.starts_with("pt-") {
        return Locale::PtBr;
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
    WelcomeStartDraft,
    WelcomeInsertDraft,
    WelcomeDraftInProgress,
    WelcomeConfigureModel,
    WelcomeConfigureHelp,
    ChipExplain,
    ChipTests,
    ChipGitDiff,

    // Top bar & popovers
    ToggleSidebarTip,
    SearchCommandsTip,
    ToggleDrawerTip,
    ContextWindowTitle,
    ContextInspectorClose,
    SessionLifetimeTokens,
    SessionTimings,
    SessionTokenUsage,
    SessionCacheHit,
    SessionUncachedInput,
    SessionCacheRead,
    SessionOutput,
    SessionStatistics,
    SessionTurnsSteps,
    SessionModelTime,
    SessionToolTime,
    SessionTtft,
    SessionTps,
    SessionEstimate,
    SessionPartial,
    ConfiguredContextBudget,
    ExitWhileRunning,
    ContextUsedSuffix,
    ContextPromptTokens,
    ContextCompletionTokens,
    ContextTotalTurnUsage,
    ContextAutoCompactTrigger,
    ContextCompressionPolicy,
    ContextAdaptiveCompression,
    ContextFixedCompression,
    ContextHighPressure,
    ContextCompressionFallback,
    ContextEmergencyPressure,
    ContextAdaptiveCompressionHint,
    ContextCompressionFallbackPct,
    ContextCompactNow,

    // Sidebar
    NewChat,
    /// Placeholder title of a session that has no messages yet.
    SessionPlaceholderTitle,
    NewWorktreeTip,
    Pinned,
    Recents,
    NoConversationsYet,
    FilterProjectsPlaceholder,
    NoMatchingProjects,
    NoProjectsInSidebar,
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
    NextMessageModel,
    SendTip,
    QueuePromptTip,
    StopTip,
    EscToStop,
    ManageModelsInSettings,
    NoSavedProfilesYet,
    QueuedPromptsLabel,
    MoveQueuedUpTip,
    EditQueuedTip,
    EditQueuedDraftNotEmpty,
    RemoveQueuedTip,
    MoveQueuedDownTip,
    TurnSupplement,
    SendSupplementTip,
    SupplementPending,
    SupplementHeld,
    SupplementUnavailable,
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
    NewSessionPermissionScope,
    PermAcceptEdits,
    PermAcceptEditsDesc,
    PermAuto,
    PermAutoDesc,
    PermPlanReadOnly,
    PermGoalPolicy,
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
    /// Sidebar button that imports a transcript file as a new session.
    ImportSession,
    /// Approval button that grants the same tool for the rest of the session.
    AllowForSession,

    // Mentions
    MentionFilesHeader,
    MentionNoMatches,
    /// `Tab to accept · Esc to ignore` hint under the composer autocomplete panel.
    SuggestionHint,

    // Timeline
    PromptExpand,
    PromptCollapse,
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
    BrowserNavigateTitle,
    ActivateToolsTitle,
    StopTurnTip,
    RejectFeedbackPlaceholder,
    Deny,
    Allow,

    WorktreeTab,
    FilesTab,
    /// Built-in terminal tab title inside the right drawer.
    TerminalTab,
    /// Browser tab title inside the right drawer.
    BrowserTab,
    /// Back button in the browser panel.
    BrowserBack,
    /// Forward button in the browser panel.
    BrowserForward,
    /// Reload button in the browser panel.
    BrowserReload,
    /// Button that loads the typed address.
    BrowserOpen,
    /// Hint shown under the browser panel before a page is loaded.
    BrowserTabHint,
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
    SwitchMergeStrategy,
    TouchRead,
    TouchEdit,
    TouchWrite,
    TouchSearch,
    TouchRun,
    TouchTool,
    CloseTip,
    DisplayTruncated,
    TodoStripTitle,
    TodoHidden,
    ConsoleLimitReached,

    // Search & Command Palette
    SearchPlaceholder,
    CommandsSection,
    ConversationsSection,
    FilesSection,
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
    ProviderSetupDetails,
    ProviderSetupSave,
    ProviderSetupHelp,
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
    McpServersLabel,
    Delete,
    UseThisProfile,
    SaveAndApply,
    LanguageSection,
    FollowSystem,
    ThemePaletteSection,
    TemperedSteelDarkName,
    TemperedSteelLightName,
    PiDarkName,
    PiLightName,
    WarmDarkName,
    WarmLightName,
    PureBlackName,
    PureWhiteName,
    LoadingConversation,
    MoreActionsTip,
    TurnChangesTitle,
    EditTurn,
    AttachmentRejected,
    RegenerateTip,
    ComposerFindModel,
    ComposerNoModels,
    ComposerRecentModels,
    ComposerReasoningUnavailable,
    ThinkingLabel,
    ThinkingOff,
    ThinkingMinimal,
    ThinkingLow,
    ThinkingMedium,
    ThinkingHigh,
    ThinkingXHigh,
    ThinkingMax,
    ThinkingActive,
    ThinkingDoneLabel,
    ShowThinkingLabel,
    ShowThinkingDesc,
    AskSubmit,
    AskCustomPlaceholder,
    AskSingle,
    AskMultiple,
    AskRetry,
    PlanReadyBanner,
    PlanExecuteNow,
    PlanEditInComposer,
    GoalActiveBanner,
    GoalSwitchToAgent,
    FetchModels,
    FetchingModels,
    FetchedModelsEmpty,
    ProviderModelsLabel,
    ReviewTab,
    ChangesEmpty,
    RevertFile,
    WorkspaceFilesSection,
    SessionFilesSection,
    RefreshTip,
    McpTab,
    SkillsTab,
    AddMcpServer,
    McpNameLabel,
    McpCommandOrUrlLabel,
    McpArgsLabel,
    McpEmptyState,
    McpRawJsonToggle,
    SkillsEmptyState,
    CreateSkillTitle,
    SkillNameLabel,
    SkillDescLabel,
    SkillBodyLabel,
    SaveSkill,
    EnabledLabel,
    DisabledLabel,
    ImagePreviewTitle,
    ImagePreviewFailed,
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
    ShortcutRecord,
    ShortcutRecording,
    ShortcutReset,
    ShortcutInvalid,
    ShortcutConflict,
    ShortcutsEditableHint,
    StateIdle,
    StateThinking,
    StateAwaitingApproval,
    StateExecutingTool,
    StateCancelling,
    StatusIdle,
    StatusCompleted,
    StatusRunning,
    StatusError,
    RuntimeDisconnected,
    RuntimeNotRunning,
    ChooseWorkspaceTitle,
    ShortcutsGroupSession,
    ShortcutsGroupNavigation,
    ShortcutsGroupComposer,
    ShortcutFullscreen,
    ShortcutUnbind,
    ShortcutUnbound,
    ShortcutReserved,
    ShortcutEscapeAlways,
    ShortcutShowShortcuts,
    ShortcutAttachImage,
    ShortcutToggleDrawer,
    ShortcutPasteImage,
    ShortcutsHint,
    TabTools,
    ComputerUseLabel,
    ComputerUseHint,
    ComputerUseOn,
    ComputerUseOff,
    ToolsPermissionsTitle,
    ToolsSubagentDepthTitle,
    PermissionAsk,
    PreviewClose,
    PreviewLoading,
    PreviewTruncated,
    PreviewImageHint,
    PreviewBinary,
    WorkerBadge,
    ArchivedBadge,
    /// Sidebar section listing worktrees no session owns any more.
    OrphansTitle,
    /// Action label: rebuild a session on an orphaned worktree.
    OrphanRestore,
    /// Action label: remove an orphaned worktree checkout.
    OrphanCleanup,
    /// Action label: remove an orphaned worktree that still has uncommitted changes.
    OrphanForceCleanup,
    // Batch 1 parity keys
    SubagentsTab,
    ImportExternalMcp,
    DeleteLabel,
    EditLabel,
    BackgroundTasksTitle,
    RunBgPlaceholder,
    SlashBgDesc,
    TranscriptMatchesSection,
    EstimatedCostLabel,
    ReviewAllTurns,
    StorageCleanupTitle,
    ClearArchivedButton,
    PreviewMermaid,
    AddSubagent,
    SubagentModelLabel,
    SubagentFallbackLabel,
    SubagentEmptyState,
    InspectWorkerLabel,
    // Batch 2 parity keys
    ProjectsTab,
    ModesTab,
    ModeEditorMetadata,
    ModeEditorPrompt,
    ModeGroupBuiltIn,
    ModeGroupWorkspace,
    ModeGroupUser,
    NetworkSyncTab,
    ProjectInstructionsTitle,
    ProjectMemoryTitle,
    GlobalInstructionsLabel,
    GlobalInstructionsHelp,
    SaveMemory,
    ModesEmptyState,
    CreateModeTitle,
    ModeReadOnlyLabel,
    ModeToolsLabel,
    SaveMode,
    ActivateMode,
    NetworkProxyTitle,
    ProxyUrlLabel,
    ProxyBypassLabel,
    SaveProxy,
    CredentialVaultTitle,
    CredentialVaultDesc,
    EncryptedSyncTitle,
    SyncPathLabel,
    SyncPassphraseLabel,
    SyncPushButton,
    SyncPullButton,
    // Batch 3 parity keys
    AutomationRemoteTab,
    ScheduledTasksTitle,
    ScheduledEmptyState,
    IntervalMinutesLabel,
    AddScheduledTask,
    RunNowLabel,
    LanWebUiTitle,
    WebUiPortLabel,
    WebUiAllowLan,
    WebUiAllowLanHint,
    WebUiLocalOnly,
    WebUiLanEnabled,
    WebUiRotateCode,
    WebUiOpenLocal,
    WebUiRevokeDevice,
    WebUiCanApprove,
    WebUiReadOnly,
    WebUiPasswordLabel,
    WebUiPasswordHint,
    WebUiPasswordSave,
    WebUiPasswordClear,
    WebUiPasswordSetBadge,
    StartWebUi,
    StopWebUi,
    CopyPairingUrl,
    RemoteHostsTitle,
    RemoteEmptyState,
    RemoteHostLabel,
    RemoteUserLabel,
    RemotePortLabel,
    AddRemoteHost,
    TestSshLabel,
    SlashImagineDesc,
    SlashVoiceDesc,
    VoiceTranscribeTip,
    PreviewWidgetLabel,
    // Batch 4 parity keys
    NotificationsTitle,
    NotificationsDesc,
    TestNotificationBtn,
    AgentGuideOpen,
    AgentGuideTitle,
    AgentGuideCopy,
    AgentGuideReview,
    AgentGuideApply,
    AgentGuideDefaultModelScope,
    AgentGuideScope,
    AgentGuideHint,
    AgentGuideRead,
    GuideCopyPath,
    UpdatesTitle,
    CheckUpdatesBtn,
    UpToDateBadge,
    UpdateAvailableBadge,
    OpenReleasePageBtn,
    UpdateChecking,
    UpdateAutoHint,
    UpdateMirrorOnly,
    UpdateCheckFailed,
    UpdateNoPackage,
    UpdateInstall,
    UpdateGetPackage,
    UpdateDownloading,
    UpdateVerifyHint,
    UpdateVerifying,
    UpdateShowPackage,
    UpdateManualPackageHint,
    UpdateResume,
    UpdateSavedProgress,
    UpdateRetryInstall,
    UpdateCachedReady,
    UpdateInstallNotConfirmed,
    UpdateExitInstall,
    UpdateResumeInstall,
    UpdateStageVerify,
    UpdateStageIdle,
    UpdateStageSetup,
    UpdateStageSave,
    UpdateStageExit,
    UpdateSaveFailed,
    UpdateHandoffTimedOut,
    UpdateHandoffCancelled,
    UpdateCancelReturn,
    UpdateLaunching,
    UpdateLaunchHint,
    UpdateInstallReady,
    UpdateInstallBusy,
    UpdateWhenIdle,
    UpdateCancelQueued,
    UpdateQueuedHint,
    UpdateLater,
    UpdateLaunchFallback,
    UpdateOpened,
    UpdateRetry,
    UpdateDownloadFailed,
    UpdateUnsafe,
    UpdateFileFailed,
    UpdateTryAgain,
    // Phase 2A Settings Studio keys
    BackToApp,
    SettingsSearchPlaceholder,
    SettingsGroupPreferences,
    SettingsGroupAgent,
    SettingsGroupWorkspace,
    SettingsGroupSystem,
    SettingsConversation,
    SettingsInterface,
    SettingsDisplay,
    SettingsInterfaceTextSize,
    SettingsPromptTextSize,
    SettingsSidebarRecentCount,
    SettingsSidebarModules,
    SettingsReplyFontFamily,
    SettingsCodeFontFamily,
    SettingsContextRemaining,
    SettingsContextDisplay,
    DialogueRunningProcess,
    DialogueRunningProcessHelp,
    DialogueFollowLiveItems,
    DialogueFollowLiveItemsHelp,
    DialogueToolDurations,
    DialogueToolDurationsHelp,
    DialogueChangedFiles,
    DialogueChangedFilesHelp,
    DialogueTurnStats,
    DialogueTurnStatsHelp,
    SettingsTranscriptDisplay,
    SettingsTranscriptDisplayHelp,
    SettingsTranscriptCommandFirst,
    SettingsTranscriptFullyFolded,
    SettingsTranscriptLinkTarget,
    SettingsTranscriptLinkEmbedded,
    SettingsTranscriptLinkExternal,
    ContextRemainingSuffix,
    SettingsSidebarModuleNewTask,
    SettingsSidebarModuleScheduled,
    SettingsSidebarModulePinned,
    SettingsSidebarModuleRecent,
    SettingsSidebarModuleRecentSort,
    SettingsSidebarModuleRecentNew,
    SettingsSidebarModuleProjects,
    SettingsModelsHeading,
    SettingsProjectsHeading,
    SettingsMcpHeading,
    CatalogNewSubagent,
    CatalogSearchSkills,
    CatalogSearchMcp,
    CatalogSearchSubagents,
    CatalogAddProject,
    ScheduledPageTitle,
    ScheduledPageCreate,
    ScheduledPageEmpty,
    DrawerHomeReview,
    DrawerHomeFiles,
    DrawerCloseTab,
    SettingsSidebarModuleProjectsAdd,
    SettingsSidebarModuleProjectNew,
    SettingsSidebarModuleVersion,
    SettingsSidebarModuleReset,
    SettingsSidebarLoadMore,
    SettingsSidebarRunningBadge,
    SettingsVoiceEnableBeforeRecording,
    SettingsVoiceMissingProvider,
    SettingsInput,
    SettingsSidebar,
    SettingsSidebarIndicators,
    SettingsSidebarTimestamps,
    SettingsInterfaceFont,
    SettingsReplySize,
    SettingsAutoCollapseThinking,
    SettingsContextUsage,
    SettingsEnterToSend,
    SettingsEnterToSendHelp,
    SettingsResetAllShortcuts,
    SettingsVoiceMicrophone,
    SettingsVoiceMicrophoneHelp,
    SettingsVoiceProvider,
    SettingsVoiceActiveProvider,
    SettingsVoice,
    SettingsBehavior,
    SettingsModels,
    SettingsInstructions,
    SettingsSystem,
    SettingsCloudSync,
    SettingsRemoteHosts,
    SettingsInfo,
    SettingsSchedules,
    SettingsGroupExtensions,
    CloseSettings,
    SettingsExperimental,
    TabAi,
    DefaultModelTitle,
    AiServicesTitle,
    AddService,
    DefaultBadge,
    SetAsDefault,
    MoveUp,
    MoveDown,
    ModelsConfiguredSuffix,
    EditServiceTitle,
    CapabilityReasoning,
    AvailableModelsSection,
    AiAgentDefaultsTitle,
    DefaultAgentModeLabel,
    AgentDefaultPermissionHelp,
    SessionAutoArchiveLabel,
    SessionAutoArchiveHelp,
    DefaultThinkingLabel,
    WebSearchTitle,
    WebSearchBackendLabel,
    WebSearchEndpointLabel,
    ToolBudgetTitle,
    ToolBudgetEnabledLabel,
    ToolBudgetMaxLabel,
    ImageGenTitle,
    ImageGenModelLabel,
    ImageGenSizeLabel,
    ImageGenQualityLabel,
    VoiceTitle,
    VoiceSttModelLabel,
    VoiceLanguageLabel,
    VoiceUseLocalLabel,
    VoiceLocalBinLabel,
    VoiceLocalModelLabel,
    CloseToTrayLabel,
    CloseToTrayDesc,
    KeepAwakeLabel,
    KeepAwakeDesc,
    TurnCeilingTitle,
    TurnCeilingReadOnly,
    TurnCeilingAllowEdits,
    TurnCeilingFull,
    ExternalGrantsTitle,
    ExternalGrantsEmpty,
    AddPathGrantLabel,
    TaskPromptLabel,
    VoiceRecordStartTip,
    VoiceRecordStopTip,
    PreviewRendered,
    PreviewSource,
    PromptCancel,
    PromptChooseFolder,
    WorkspaceUnavailableTitle,
    DeleteFileTitle,
    DeleteFileConfirm,
    DeleteUntrackedTitle,
    DeleteUntrackedConfirm,
    DiscardChangesTitle,
    DiscardChangesConfirm,
    TrayShowQuench,
    TrayQuit,
}

/// Every [`TextKey`] variant, so exhaustive coverage can be asserted in tests.
pub const ALL_TEXT_KEYS: &[TextKey] = &[
    TextKey::WelcomeTitle,
    TextKey::WelcomeStartDraft,
    TextKey::WelcomeInsertDraft,
    TextKey::WelcomeDraftInProgress,
    TextKey::WelcomeConfigureModel,
    TextKey::WelcomeConfigureHelp,
    TextKey::ChipExplain,
    TextKey::ChipTests,
    TextKey::ChipGitDiff,
    TextKey::ToggleSidebarTip,
    TextKey::SearchCommandsTip,
    TextKey::ToggleDrawerTip,
    TextKey::ContextWindowTitle,
    TextKey::ContextInspectorClose,
    TextKey::SessionLifetimeTokens,
    TextKey::SessionTimings,
    TextKey::SessionTokenUsage,
    TextKey::SessionCacheHit,
    TextKey::SessionUncachedInput,
    TextKey::SessionCacheRead,
    TextKey::SessionOutput,
    TextKey::SessionStatistics,
    TextKey::SessionTurnsSteps,
    TextKey::SessionModelTime,
    TextKey::SessionToolTime,
    TextKey::SessionTtft,
    TextKey::SessionTps,
    TextKey::SessionEstimate,
    TextKey::SessionPartial,
    TextKey::ConfiguredContextBudget,
    TextKey::ExitWhileRunning,
    TextKey::ContextUsedSuffix,
    TextKey::ContextPromptTokens,
    TextKey::ContextCompletionTokens,
    TextKey::ContextTotalTurnUsage,
    TextKey::ContextAutoCompactTrigger,
    TextKey::ContextCompressionPolicy,
    TextKey::ContextAdaptiveCompression,
    TextKey::ContextFixedCompression,
    TextKey::ContextHighPressure,
    TextKey::ContextCompressionFallback,
    TextKey::ContextEmergencyPressure,
    TextKey::ContextAdaptiveCompressionHint,
    TextKey::ContextCompressionFallbackPct,
    TextKey::ContextCompactNow,
    TextKey::NewChat,
    TextKey::SessionPlaceholderTitle,
    TextKey::NewWorktreeTip,
    TextKey::Pinned,
    TextKey::Recents,
    TextKey::NoConversationsYet,
    TextKey::FilterProjectsPlaceholder,
    TextKey::NoMatchingProjects,
    TextKey::NoProjectsInSidebar,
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
    TextKey::NextMessageModel,
    TextKey::SendTip,
    TextKey::QueuePromptTip,
    TextKey::StopTip,
    TextKey::EscToStop,
    TextKey::ManageModelsInSettings,
    TextKey::NoSavedProfilesYet,
    TextKey::QueuedPromptsLabel,
    TextKey::MoveQueuedUpTip,
    TextKey::EditQueuedTip,
    TextKey::EditQueuedDraftNotEmpty,
    TextKey::RemoveQueuedTip,
    TextKey::MoveQueuedDownTip,
    TextKey::TurnSupplement,
    TextKey::SendSupplementTip,
    TextKey::SupplementPending,
    TextKey::SupplementHeld,
    TextKey::SupplementUnavailable,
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
    TextKey::NewSessionPermissionScope,
    TextKey::PermAcceptEdits,
    TextKey::PermAcceptEditsDesc,
    TextKey::PermAuto,
    TextKey::PermAutoDesc,
    TextKey::PermPlanReadOnly,
    TextKey::PermGoalPolicy,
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
    TextKey::ImportSession,
    TextKey::MentionFilesHeader,
    TextKey::MentionNoMatches,
    TextKey::SuggestionHint,
    TextKey::PromptExpand,
    TextKey::PromptCollapse,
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
    TextKey::TodoStripTitle,
    TextKey::TodoHidden,
    TextKey::ConsoleLimitReached,
    TextKey::EditFileTitle,
    TextKey::CreateFileTitle,
    TextKey::RunCommandTitle,
    TextKey::ConfirmMergeHint,
    TextKey::MergedWorktreeRemoved,
    TextKey::ExecuteToolTitle,
    TextKey::BrowserNavigateTitle,
    TextKey::ActivateToolsTitle,
    TextKey::StopTurnTip,
    TextKey::RejectFeedbackPlaceholder,
    TextKey::Deny,
    TextKey::Allow,
    TextKey::AllowForSession,
    TextKey::WorktreeTab,
    TextKey::BrowserBack,
    TextKey::BrowserForward,
    TextKey::BrowserReload,
    TextKey::BrowserOpen,
    TextKey::FilesTab,
    TextKey::TerminalTab,
    TextKey::BrowserTab,
    TextKey::BrowserTabHint,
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
    TextKey::SwitchMergeStrategy,
    TextKey::TouchRead,
    TextKey::TouchEdit,
    TextKey::TouchWrite,
    TextKey::SearchPlaceholder,
    TextKey::CommandsSection,
    TextKey::ConversationsSection,
    TextKey::FilesSection,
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
    TextKey::ProviderSetupDetails,
    TextKey::ProviderSetupSave,
    TextKey::ProviderSetupHelp,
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
    TextKey::Delete,
    TextKey::UseThisProfile,
    TextKey::SaveAndApply,
    TextKey::LanguageSection,
    TextKey::FollowSystem,
    TextKey::ThemePaletteSection,
    TextKey::TemperedSteelDarkName,
    TextKey::TemperedSteelLightName,
    TextKey::PiDarkName,
    TextKey::PiLightName,
    TextKey::WarmDarkName,
    TextKey::WarmLightName,
    TextKey::PureBlackName,
    TextKey::PureWhiteName,
    TextKey::LoadingConversation,
    TextKey::MoreActionsTip,
    TextKey::TurnChangesTitle,
    TextKey::EditTurn,
    TextKey::AttachmentRejected,
    TextKey::RegenerateTip,
    TextKey::ComposerFindModel,
    TextKey::ComposerNoModels,
    TextKey::ComposerRecentModels,
    TextKey::ComposerReasoningUnavailable,
    TextKey::ThinkingLabel,
    TextKey::ThinkingOff,
    TextKey::ThinkingMinimal,
    TextKey::ThinkingLow,
    TextKey::ThinkingMedium,
    TextKey::ThinkingHigh,
    TextKey::ThinkingXHigh,
    TextKey::ThinkingMax,
    TextKey::ThinkingActive,
    TextKey::ThinkingDoneLabel,
    TextKey::ShowThinkingLabel,
    TextKey::ShowThinkingDesc,
    TextKey::AskSubmit,
    TextKey::AskCustomPlaceholder,
    TextKey::AskSingle,
    TextKey::AskMultiple,
    TextKey::AskRetry,
    TextKey::PlanReadyBanner,
    TextKey::PlanExecuteNow,
    TextKey::PlanEditInComposer,
    TextKey::GoalActiveBanner,
    TextKey::GoalSwitchToAgent,
    TextKey::FetchModels,
    TextKey::FetchingModels,
    TextKey::FetchedModelsEmpty,
    TextKey::ProviderModelsLabel,
    TextKey::ReviewTab,
    TextKey::ChangesEmpty,
    TextKey::RevertFile,
    TextKey::WorkspaceFilesSection,
    TextKey::SessionFilesSection,
    TextKey::RefreshTip,
    TextKey::McpTab,
    TextKey::SkillsTab,
    TextKey::AddMcpServer,
    TextKey::McpNameLabel,
    TextKey::McpCommandOrUrlLabel,
    TextKey::McpArgsLabel,
    TextKey::McpEmptyState,
    TextKey::McpRawJsonToggle,
    TextKey::SkillsEmptyState,
    TextKey::CreateSkillTitle,
    TextKey::SkillNameLabel,
    TextKey::SkillDescLabel,
    TextKey::SkillBodyLabel,
    TextKey::SaveSkill,
    TextKey::EnabledLabel,
    TextKey::DisabledLabel,
    TextKey::ImagePreviewTitle,
    TextKey::ImagePreviewFailed,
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
    TextKey::ShortcutRecord,
    TextKey::ShortcutRecording,
    TextKey::ShortcutReset,
    TextKey::ShortcutInvalid,
    TextKey::ShortcutConflict,
    TextKey::ShortcutsEditableHint,
    TextKey::StateIdle,
    TextKey::StateThinking,
    TextKey::StateAwaitingApproval,
    TextKey::StateExecutingTool,
    TextKey::StateCancelling,
    TextKey::StatusIdle,
    TextKey::StatusCompleted,
    TextKey::StatusRunning,
    TextKey::StatusError,
    TextKey::RuntimeDisconnected,
    TextKey::RuntimeNotRunning,
    TextKey::ChooseWorkspaceTitle,
    TextKey::ShortcutsGroupSession,
    TextKey::ShortcutsGroupNavigation,
    TextKey::ShortcutsGroupComposer,
    TextKey::ShortcutFullscreen,
    TextKey::ShortcutUnbind,
    TextKey::ShortcutUnbound,
    TextKey::ShortcutReserved,
    TextKey::ShortcutEscapeAlways,
    TextKey::ShortcutShowShortcuts,
    TextKey::ShortcutAttachImage,
    TextKey::ShortcutToggleDrawer,
    TextKey::ShortcutPasteImage,
    TextKey::ShortcutsHint,
    TextKey::TabTools,
    TextKey::ComputerUseLabel,
    TextKey::ComputerUseHint,
    TextKey::ComputerUseOn,
    TextKey::ComputerUseOff,
    TextKey::ToolsPermissionsTitle,
    TextKey::ToolsSubagentDepthTitle,
    TextKey::PermissionAsk,
    TextKey::WorkerBadge,
    TextKey::ArchivedBadge,
    TextKey::PreviewClose,
    TextKey::PreviewLoading,
    TextKey::PreviewTruncated,
    TextKey::PreviewImageHint,
    TextKey::PreviewBinary,
    TextKey::OrphansTitle,
    TextKey::OrphanRestore,
    TextKey::OrphanCleanup,
    TextKey::OrphanForceCleanup,
    TextKey::SubagentsTab,
    TextKey::ImportExternalMcp,
    TextKey::DeleteLabel,
    TextKey::EditLabel,
    TextKey::BackgroundTasksTitle,
    TextKey::RunBgPlaceholder,
    TextKey::SlashBgDesc,
    TextKey::TranscriptMatchesSection,
    TextKey::EstimatedCostLabel,
    TextKey::ReviewAllTurns,
    TextKey::StorageCleanupTitle,
    TextKey::ClearArchivedButton,
    TextKey::PreviewMermaid,
    TextKey::AddSubagent,
    TextKey::SubagentModelLabel,
    TextKey::SubagentFallbackLabel,
    TextKey::SubagentEmptyState,
    TextKey::InspectWorkerLabel,
    TextKey::ProjectsTab,
    TextKey::ModesTab,
    TextKey::ModeEditorMetadata,
    TextKey::ModeEditorPrompt,
    TextKey::ModeGroupBuiltIn,
    TextKey::ModeGroupWorkspace,
    TextKey::ModeGroupUser,
    TextKey::NetworkSyncTab,
    TextKey::ProjectInstructionsTitle,
    TextKey::ProjectMemoryTitle,
    TextKey::GlobalInstructionsLabel,
    TextKey::GlobalInstructionsHelp,
    TextKey::SaveMemory,
    TextKey::ModesEmptyState,
    TextKey::CreateModeTitle,
    TextKey::ModeReadOnlyLabel,
    TextKey::ModeToolsLabel,
    TextKey::SaveMode,
    TextKey::ActivateMode,
    TextKey::NetworkProxyTitle,
    TextKey::ProxyUrlLabel,
    TextKey::ProxyBypassLabel,
    TextKey::SaveProxy,
    TextKey::CredentialVaultTitle,
    TextKey::CredentialVaultDesc,
    TextKey::EncryptedSyncTitle,
    TextKey::SyncPathLabel,
    TextKey::SyncPassphraseLabel,
    TextKey::SyncPushButton,
    TextKey::SyncPullButton,
    TextKey::AutomationRemoteTab,
    TextKey::ScheduledTasksTitle,
    TextKey::ScheduledEmptyState,
    TextKey::IntervalMinutesLabel,
    TextKey::AddScheduledTask,
    TextKey::RunNowLabel,
    TextKey::LanWebUiTitle,
    TextKey::WebUiPortLabel,
    TextKey::WebUiAllowLan,
    TextKey::WebUiAllowLanHint,
    TextKey::WebUiLocalOnly,
    TextKey::WebUiLanEnabled,
    TextKey::WebUiRotateCode,
    TextKey::WebUiOpenLocal,
    TextKey::WebUiRevokeDevice,
    TextKey::WebUiCanApprove,
    TextKey::WebUiReadOnly,
    TextKey::WebUiPasswordLabel,
    TextKey::WebUiPasswordHint,
    TextKey::WebUiPasswordSave,
    TextKey::WebUiPasswordClear,
    TextKey::WebUiPasswordSetBadge,
    TextKey::StartWebUi,
    TextKey::StopWebUi,
    TextKey::CopyPairingUrl,
    TextKey::RemoteHostsTitle,
    TextKey::RemoteEmptyState,
    TextKey::RemoteHostLabel,
    TextKey::RemoteUserLabel,
    TextKey::RemotePortLabel,
    TextKey::AddRemoteHost,
    TextKey::TestSshLabel,
    TextKey::SlashImagineDesc,
    TextKey::SlashVoiceDesc,
    TextKey::VoiceTranscribeTip,
    TextKey::PreviewWidgetLabel,
    TextKey::NotificationsTitle,
    TextKey::NotificationsDesc,
    TextKey::TestNotificationBtn,
    TextKey::AgentGuideOpen,
    TextKey::AgentGuideTitle,
    TextKey::AgentGuideCopy,
    TextKey::AgentGuideReview,
    TextKey::AgentGuideApply,
    TextKey::AgentGuideDefaultModelScope,
    TextKey::AgentGuideScope,
    TextKey::AgentGuideHint,
    TextKey::AgentGuideRead,
    TextKey::GuideCopyPath,
    TextKey::UpdatesTitle,
    TextKey::CheckUpdatesBtn,
    TextKey::UpToDateBadge,
    TextKey::UpdateAvailableBadge,
    TextKey::OpenReleasePageBtn,
    TextKey::UpdateChecking,
    TextKey::UpdateAutoHint,
    TextKey::UpdateMirrorOnly,
    TextKey::UpdateCheckFailed,
    TextKey::UpdateNoPackage,
    TextKey::UpdateInstall,
    TextKey::UpdateGetPackage,
    TextKey::UpdateDownloading,
    TextKey::UpdateVerifyHint,
    TextKey::UpdateVerifying,
    TextKey::UpdateShowPackage,
    TextKey::UpdateManualPackageHint,
    TextKey::UpdateResume,
    TextKey::UpdateSavedProgress,
    TextKey::UpdateRetryInstall,
    TextKey::UpdateCachedReady,
    TextKey::UpdateInstallNotConfirmed,
    TextKey::UpdateExitInstall,
    TextKey::UpdateResumeInstall,
    TextKey::UpdateStageVerify,
    TextKey::UpdateStageIdle,
    TextKey::UpdateStageSetup,
    TextKey::UpdateStageSave,
    TextKey::UpdateStageExit,
    TextKey::UpdateSaveFailed,
    TextKey::UpdateHandoffTimedOut,
    TextKey::UpdateHandoffCancelled,
    TextKey::UpdateCancelReturn,
    TextKey::UpdateLaunching,
    TextKey::UpdateLaunchHint,
    TextKey::UpdateInstallReady,
    TextKey::UpdateInstallBusy,
    TextKey::UpdateWhenIdle,
    TextKey::UpdateCancelQueued,
    TextKey::UpdateQueuedHint,
    TextKey::UpdateLater,
    TextKey::UpdateLaunchFallback,
    TextKey::UpdateOpened,
    TextKey::UpdateRetry,
    TextKey::UpdateDownloadFailed,
    TextKey::UpdateUnsafe,
    TextKey::UpdateFileFailed,
    TextKey::UpdateTryAgain,
    TextKey::BackToApp,
    TextKey::SettingsSearchPlaceholder,
    TextKey::SettingsGroupPreferences,
    TextKey::SettingsGroupAgent,
    TextKey::SettingsGroupWorkspace,
    TextKey::SettingsGroupSystem,
    TextKey::SettingsConversation,
    TextKey::SettingsInterface,
    TextKey::SettingsDisplay,
    TextKey::SettingsInterfaceTextSize,
    TextKey::SettingsPromptTextSize,
    TextKey::SettingsSidebarRecentCount,
    TextKey::SettingsSidebarModules,
    TextKey::SettingsReplyFontFamily,
    TextKey::SettingsCodeFontFamily,
    TextKey::SettingsContextRemaining,
    TextKey::SettingsContextDisplay,
    TextKey::DialogueRunningProcess,
    TextKey::DialogueRunningProcessHelp,
    TextKey::DialogueFollowLiveItems,
    TextKey::DialogueFollowLiveItemsHelp,
    TextKey::DialogueToolDurations,
    TextKey::DialogueToolDurationsHelp,
    TextKey::DialogueChangedFiles,
    TextKey::DialogueChangedFilesHelp,
    TextKey::DialogueTurnStats,
    TextKey::DialogueTurnStatsHelp,
    TextKey::SettingsTranscriptDisplay,
    TextKey::SettingsTranscriptDisplayHelp,
    TextKey::SettingsTranscriptCommandFirst,
    TextKey::SettingsTranscriptFullyFolded,
    TextKey::SettingsTranscriptLinkTarget,
    TextKey::SettingsTranscriptLinkEmbedded,
    TextKey::SettingsTranscriptLinkExternal,
    TextKey::ContextRemainingSuffix,
    TextKey::SettingsSidebarModuleNewTask,
    TextKey::SettingsSidebarModuleScheduled,
    TextKey::SettingsSidebarModulePinned,
    TextKey::SettingsSidebarModuleRecent,
    TextKey::SettingsSidebarModuleRecentSort,
    TextKey::SettingsSidebarModuleRecentNew,
    TextKey::SettingsSidebarModuleProjects,
    TextKey::SettingsModelsHeading,
    TextKey::SettingsProjectsHeading,
    TextKey::SettingsMcpHeading,
    TextKey::CatalogNewSubagent,
    TextKey::CatalogSearchSkills,
    TextKey::CatalogSearchMcp,
    TextKey::CatalogSearchSubagents,
    TextKey::CatalogAddProject,
    TextKey::ScheduledPageTitle,
    TextKey::ScheduledPageCreate,
    TextKey::ScheduledPageEmpty,
    TextKey::DrawerHomeReview,
    TextKey::DrawerHomeFiles,
    TextKey::DrawerCloseTab,
    TextKey::SettingsSidebarModuleProjectsAdd,
    TextKey::SettingsSidebarModuleProjectNew,
    TextKey::SettingsSidebarModuleVersion,
    TextKey::SettingsSidebarModuleReset,
    TextKey::SettingsSidebarLoadMore,
    TextKey::SettingsSidebarRunningBadge,
    TextKey::SettingsVoiceEnableBeforeRecording,
    TextKey::SettingsVoiceMissingProvider,
    TextKey::SettingsInput,
    TextKey::SettingsSidebar,
    TextKey::SettingsSidebarIndicators,
    TextKey::SettingsSidebarTimestamps,
    TextKey::SettingsInterfaceFont,
    TextKey::SettingsReplySize,
    TextKey::SettingsAutoCollapseThinking,
    TextKey::SettingsContextUsage,
    TextKey::SettingsEnterToSend,
    TextKey::SettingsEnterToSendHelp,
    TextKey::SettingsResetAllShortcuts,
    TextKey::SettingsVoiceMicrophone,
    TextKey::SettingsVoiceMicrophoneHelp,
    TextKey::SettingsVoiceProvider,
    TextKey::SettingsVoiceActiveProvider,
    TextKey::SettingsVoice,
    TextKey::SettingsBehavior,
    TextKey::SettingsModels,
    TextKey::SettingsInstructions,
    TextKey::SettingsSystem,
    TextKey::SettingsCloudSync,
    TextKey::SettingsRemoteHosts,
    TextKey::SettingsInfo,
    TextKey::SettingsSchedules,
    TextKey::SettingsGroupExtensions,
    TextKey::CloseSettings,
    TextKey::SettingsExperimental,
    TextKey::TabAi,
    TextKey::DefaultModelTitle,
    TextKey::AiServicesTitle,
    TextKey::AddService,
    TextKey::DefaultBadge,
    TextKey::SetAsDefault,
    TextKey::MoveUp,
    TextKey::MoveDown,
    TextKey::ModelsConfiguredSuffix,
    TextKey::EditServiceTitle,
    TextKey::CapabilityReasoning,
    TextKey::AvailableModelsSection,
    TextKey::AiAgentDefaultsTitle,
    TextKey::DefaultAgentModeLabel,
    TextKey::AgentDefaultPermissionHelp,
    TextKey::SessionAutoArchiveLabel,
    TextKey::SessionAutoArchiveHelp,
    TextKey::DefaultThinkingLabel,
    TextKey::WebSearchTitle,
    TextKey::WebSearchBackendLabel,
    TextKey::WebSearchEndpointLabel,
    TextKey::ToolBudgetTitle,
    TextKey::ToolBudgetEnabledLabel,
    TextKey::ToolBudgetMaxLabel,
    TextKey::ImageGenTitle,
    TextKey::ImageGenModelLabel,
    TextKey::ImageGenSizeLabel,
    TextKey::ImageGenQualityLabel,
    TextKey::VoiceTitle,
    TextKey::VoiceSttModelLabel,
    TextKey::VoiceLanguageLabel,
    TextKey::VoiceUseLocalLabel,
    TextKey::VoiceLocalBinLabel,
    TextKey::VoiceLocalModelLabel,
    TextKey::CloseToTrayLabel,
    TextKey::CloseToTrayDesc,
    TextKey::KeepAwakeLabel,
    TextKey::KeepAwakeDesc,
    TextKey::TurnCeilingTitle,
    TextKey::TurnCeilingReadOnly,
    TextKey::TurnCeilingAllowEdits,
    TextKey::TurnCeilingFull,
    TextKey::ExternalGrantsTitle,
    TextKey::ExternalGrantsEmpty,
    TextKey::AddPathGrantLabel,
    TextKey::TaskPromptLabel,
    TextKey::VoiceRecordStartTip,
    TextKey::VoiceRecordStopTip,
    TextKey::PreviewRendered,
    TextKey::PreviewSource,
    TextKey::PromptCancel,
    TextKey::PromptChooseFolder,
    TextKey::WorkspaceUnavailableTitle,
    TextKey::DeleteFileTitle,
    TextKey::DeleteFileConfirm,
    TextKey::DeleteUntrackedTitle,
    TextKey::DeleteUntrackedConfirm,
    TextKey::DiscardChangesTitle,
    TextKey::DiscardChangesConfirm,
    TextKey::TrayShowQuench,
    TextKey::TrayQuit,
];

/// Returns the localized UI string for `locale` and `key`.
pub const fn t(locale: Locale, key: TextKey) -> &'static str {
    match key {
        TextKey::WelcomeTitle => match locale {
            Locale::En => "What would you like to work on?",
            Locale::ZhCn => "今天想做点什么？",
            Locale::ZhTw => "今天想做點什麼？",
            Locale::Ja => "今日は何に取り組みますか？",
            Locale::Ko => "오늘 어떤 작업을 도와드릴까요?",
            Locale::De => "Woran möchtest du arbeiten?",
            Locale::Es => "¿En qué quieres trabajar?",
            Locale::Fr => "Sur quoi voulez-vous travailler ?",
            Locale::PtBr => "No que você quer trabalhar?",
        },
        TextKey::WelcomeStartDraft => match locale {
            Locale::En => "Start with an example, or write your own.",
            Locale::ZhCn => "从一个示例开始，或写下你想做的事。",
            Locale::ZhTw => "從一個範例開始，或寫下你想做的事。",
            Locale::Ja => "例から始めるか、やりたいことを書いてください。",
            Locale::Ko => "예시로 시작하거나 원하는 작업을 적어 보세요.",
            Locale::De => "Wähle ein Beispiel oder schreibe eine eigene Anfrage.",
            Locale::Es => "Empieza con un ejemplo o escribe tu propia solicitud.",
            Locale::Fr => "Pars d’un exemple ou rédige ta propre demande.",
            Locale::PtBr => "Comece com um exemplo ou escreva seu próprio pedido.",
        },
        TextKey::WelcomeInsertDraft => match locale {
            Locale::En => "Insert as a draft without sending",
            Locale::ZhCn => "填入输入框，不会发送",
            Locale::ZhTw => "填入輸入框，不會傳送",
            Locale::Ja => "送信せずに下書きへ入力",
            Locale::Ko => "전송하지 않고 초안에 넣기",
            Locale::De => "Als Entwurf einfügen, ohne zu senden",
            Locale::Es => "Insertar como borrador sin enviar",
            Locale::Fr => "Insérer dans le brouillon sans envoyer",
            Locale::PtBr => "Inserir no rascunho sem enviar",
        },
        TextKey::WelcomeDraftInProgress => match locale {
            Locale::En => "You already have a draft",
            Locale::ZhCn => "输入框里已有草稿",
            Locale::ZhTw => "輸入框裡已有草稿",
            Locale::Ja => "入力中の下書きがあります",
            Locale::Ko => "작성 중인 초안이 있습니다",
            Locale::De => "Es gibt bereits einen Entwurf",
            Locale::Es => "Ya tienes un borrador",
            Locale::Fr => "Tu as déjà un brouillon",
            Locale::PtBr => "Você já tem um rascunho",
        },
        TextKey::WelcomeConfigureModel => match locale {
            Locale::En => "Set up a model",
            Locale::ZhCn => "配置模型",
            Locale::ZhTw => "設定模型",
            Locale::Ja => "モデルを設定",
            Locale::Ko => "모델 설정",
            Locale::De => "Modell einrichten",
            Locale::Es => "Configurar un modelo",
            Locale::Fr => "Configurer un modèle",
            Locale::PtBr => "Configurar um modelo",
        },
        TextKey::WelcomeConfigureHelp => match locale {
            Locale::En => "You can write a draft now. Set up a model before sending.",
            Locale::ZhCn => "现在可以写草稿，配置模型后再发送。",
            Locale::ZhTw => "現在可以寫草稿，設定模型後再傳送。",
            Locale::Ja => "下書きは今すぐ作成できます。送信にはモデルの設定が必要です。",
            Locale::Ko => "지금 초안을 작성할 수 있어요. 보내려면 모델을 설정하세요.",
            Locale::De => {
                "Du kannst jetzt einen Entwurf schreiben. Richte vor dem Senden ein Modell ein."
            }
            Locale::Es => "Ya puedes escribir un borrador. Configura un modelo antes de enviarlo.",
            Locale::Fr => {
                "Tu peux déjà rédiger un brouillon. Configure un modèle avant de l’envoyer."
            }
            Locale::PtBr => {
                "Você já pode escrever um rascunho. Configure um modelo antes de enviar."
            }
        },
        TextKey::ChipExplain => match locale {
            Locale::En => "Explain this codebase",
            Locale::ZhCn => "解释这个代码库结构",
            Locale::ZhTw => "解釋這個程式碼庫結構",
            Locale::Ja => "このコードベースを説明",
            Locale::Ko => "이 코드베이스 설명",
            Locale::De => "Dieses Projekt erklären",
            Locale::Es => "Explicar este código",
            Locale::Fr => "Expliquer ce code",
            Locale::PtBr => "Explicar este código",
        },
        TextKey::ChipTests => match locale {
            Locale::En => "Run tests & fix failures",
            Locale::ZhCn => "运行测试并修复失败项",
            Locale::ZhTw => "執行測試並修復失敗項目",
            Locale::Ja => "テスト実行と失敗の修正",
            Locale::Ko => "테스트 실행 및 오류 수정",
            Locale::De => "Tests ausführen & Fehler beheben",
            Locale::Es => "Ejecutar tests y corregir fallos",
            Locale::Fr => "Lancer les tests et corriger",
            Locale::PtBr => "Rodar testes e corrigir falhas",
        },
        TextKey::ChipGitDiff => match locale {
            Locale::En => "Review git diff",
            Locale::ZhCn => "审查当前 git diff",
            Locale::ZhTw => "審查目前 git diff",
            Locale::Ja => "git diff をレビュー",
            Locale::Ko => "git diff 리뷰",
            Locale::De => "git diff prüfen",
            Locale::Es => "Revisar el git diff",
            Locale::Fr => "Relire le git diff",
            Locale::PtBr => "Revisar o git diff",
        },
        TextKey::ToggleSidebarTip => match locale {
            Locale::En => "Toggle sidebar (Ctrl+B)",
            Locale::ZhCn => "切换侧边栏 (Ctrl+B)",
            Locale::ZhTw => "切換側邊欄 (Ctrl+B)",
            Locale::Ja => "サイドバー切替 (Ctrl+B)",
            Locale::Ko => "사이드바 전환 (Ctrl+B)",
            Locale::De => "Seitenleiste umschalten (Ctrl+B)",
            Locale::Es => "Alternar barra lateral (Ctrl+B)",
            Locale::Fr => "Afficher/masquer la barre latérale (Ctrl+B)",
            Locale::PtBr => "Alternar barra lateral (Ctrl+B)",
        },
        TextKey::SearchCommandsTip => match locale {
            Locale::En => "Search & Commands (Ctrl+K)",
            Locale::ZhCn => "搜索与命令面板 (Ctrl+K)",
            Locale::ZhTw => "搜尋與命令面板 (Ctrl+K)",
            Locale::Ja => "検索・コマンド (Ctrl+K)",
            Locale::Ko => "검색 및 명령 팔레트 (Ctrl+K)",
            Locale::De => "Suche & Befehle (Ctrl+K)",
            Locale::Es => "Búsqueda y comandos (Ctrl+K)",
            Locale::Fr => "Recherche et commandes (Ctrl+K)",
            Locale::PtBr => "Busca e comandos (Ctrl+K)",
        },
        TextKey::ToggleDrawerTip => match locale {
            Locale::En => "Toggle Worktree & Files drawer",
            Locale::ZhCn => "切换 Worktree 与文件抽屉",
            Locale::ZhTw => "切換 Worktree 與檔案抽屜",
            Locale::Ja => "Worktree・ファイルドロワー切替",
            Locale::Ko => "Worktree 및 파일 서랍 전환",
            Locale::De => "Worktree- & Dateien-Leiste umschalten",
            Locale::Es => "Alternar panel Worktree y archivos",
            Locale::Fr => "Afficher/masquer le panneau Worktree et fichiers",
            Locale::PtBr => "Alternar painel Worktree e arquivos",
        },
        TextKey::ConfiguredContextBudget => match locale {
            Locale::En => "Configured budget (model limit applies)",
            Locale::ZhCn => "设置预算（受模型容量限制）",
            Locale::ZhTw => "設定預算（受模型容量限制）",
            Locale::Ja => "設定した上限（モデル制限を適用）",
            Locale::Ko => "설정한 한도(모델 한도 적용)",
            Locale::De => "Konfiguriertes Budget (Modelllimit gilt)",
            Locale::Es => "Presupuesto configurado (límite del modelo)",
            Locale::Fr => "Budget configuré (limite du modèle)",
            Locale::PtBr => "Orçamento configurado (limite do modelo)",
        },
        TextKey::ExitWhileRunning => match locale {
            Locale::En => "Tasks are still running. Quit Quench and stop them?",
            Locale::ZhCn => "仍有任务正在运行。要退出 Quench 并中断这些任务吗？",
            Locale::ZhTw => "仍有工作正在執行。要結束 Quench 並中斷這些工作嗎？",
            Locale::Ja => "実行中のタスクがあります。タスクを停止して Quench を終了しますか？",
            Locale::Ko => "실행 중인 작업이 있습니다. 작업을 중단하고 Quench를 종료할까요?",
            Locale::De => "Aufgaben laufen noch. Quench beenden und diese Aufgaben stoppen?",
            Locale::Es => "Hay tareas en curso. ¿Salir de Quench y detenerlas?",
            Locale::Fr => "Des tâches sont en cours. Quitter Quench et les arrêter ?",
            Locale::PtBr => "Há tarefas em execução. Sair do Quench e interrompê-las?",
        },
        TextKey::ContextInspectorClose => match locale {
            Locale::En => "Close context window",
            Locale::ZhCn => "关闭上下文窗口",
            Locale::ZhTw => "關閉上下文視窗",
            Locale::Ja => "コンテキストウィンドウを閉じる",
            Locale::Ko => "컨텍스트 창 닫기",
            Locale::De => "Kontextfenster schließen",
            Locale::Es => "Cerrar ventana de contexto",
            Locale::Fr => "Fermer la fenêtre de contexte",
            Locale::PtBr => "Fechar janela de contexto",
        },
        TextKey::SessionLifetimeTokens => match locale {
            Locale::En => "Session total",
            Locale::ZhCn => "会话累计用量",
            Locale::ZhTw => "對話累計用量",
            Locale::Ja => "会話の累計",
            Locale::Ko => "대화 누적 사용량",
            Locale::De => "Sitzung gesamt",
            Locale::Es => "Total de sesión",
            Locale::Fr => "Total de session",
            Locale::PtBr => "Total da sessão",
        },
        TextKey::SessionTimings => match locale {
            Locale::En => "Timing details",
            Locale::ZhCn => "耗时明细",
            Locale::ZhTw => "耗時明細",
            Locale::Ja => "所要時間",
            Locale::Ko => "시간 내역",
            Locale::De => "Zeitdetails",
            Locale::Es => "Tiempos",
            Locale::Fr => "Détail des durées",
            Locale::PtBr => "Detalhes de tempo",
        },
        TextKey::SessionTokenUsage => match locale {
            Locale::En => "Token usage",
            Locale::ZhCn => "Token 用量",
            Locale::ZhTw => "Token 用量",
            Locale::Ja => "トークン使用量",
            Locale::Ko => "토큰 사용량",
            Locale::De => "Tokenverbrauch",
            Locale::Es => "Uso de tokens",
            Locale::Fr => "Tokens utilisés",
            Locale::PtBr => "Uso de tokens",
        },
        TextKey::SessionCacheHit => match locale {
            Locale::En => "Cache hit rate",
            Locale::ZhCn => "缓存命中率",
            Locale::ZhTw => "快取命中率",
            Locale::Ja => "キャッシュヒット率",
            Locale::Ko => "캐시 적중률",
            Locale::De => "Cache-Trefferquote",
            Locale::Es => "Aciertos de caché",
            Locale::Fr => "Taux de cache",
            Locale::PtBr => "Acerto de cache",
        },
        TextKey::SessionUncachedInput => match locale {
            Locale::En => "Uncached input",
            Locale::ZhCn => "未缓存输入",
            Locale::ZhTw => "未快取輸入",
            Locale::Ja => "未キャッシュ入力",
            Locale::Ko => "캐시되지 않은 입력",
            Locale::De => "Ungecachte Eingabe",
            Locale::Es => "Entrada sin caché",
            Locale::Fr => "Entrée hors cache",
            Locale::PtBr => "Entrada sem cache",
        },
        TextKey::SessionCacheRead => match locale {
            Locale::En => "Cache read",
            Locale::ZhCn => "缓存读取",
            Locale::ZhTw => "快取讀取",
            Locale::Ja => "キャッシュ読み取り",
            Locale::Ko => "캐시 읽기",
            Locale::De => "Aus Cache gelesen",
            Locale::Es => "Lectura de caché",
            Locale::Fr => "Lecture du cache",
            Locale::PtBr => "Leitura do cache",
        },
        TextKey::SessionOutput => match locale {
            Locale::En => "Output",
            Locale::ZhCn => "输出",
            Locale::ZhTw => "輸出",
            Locale::Ja => "出力",
            Locale::Ko => "출력",
            Locale::De => "Ausgabe",
            Locale::Es => "Salida",
            Locale::Fr => "Sortie",
            Locale::PtBr => "Saída",
        },
        TextKey::SessionStatistics => match locale {
            Locale::En => "Session statistics",
            Locale::ZhCn => "会话统计",
            Locale::ZhTw => "工作階段統計",
            Locale::Ja => "セッション統計",
            Locale::Ko => "세션 통계",
            Locale::De => "Sitzungsstatistik",
            Locale::Es => "Estadísticas de sesión",
            Locale::Fr => "Statistiques de session",
            Locale::PtBr => "Estatísticas da sessão",
        },
        TextKey::SessionTurnsSteps => match locale {
            Locale::En => "Turns: {t} · Steps: {s}",
            Locale::ZhCn => "{t} 轮 · {s} 步",
            Locale::ZhTw => "{t} 輪 · {s} 步",
            Locale::Ja => "{t} ターン · {s} ステップ",
            Locale::Ko => "{t}턴 · {s}단계",
            Locale::De => "Runden: {t} · Schritte: {s}",
            Locale::Es => "Turnos: {t} · Pasos: {s}",
            Locale::Fr => "Tours : {t} · Étapes : {s}",
            Locale::PtBr => "Turnos: {t} · Passos: {s}",
        },
        TextKey::SessionModelTime => match locale {
            Locale::En => "Model time",
            Locale::ZhCn => "模型用时",
            Locale::ZhTw => "模型用時",
            Locale::Ja => "モデル時間",
            Locale::Ko => "모델 시간",
            Locale::De => "Modellzeit",
            Locale::Es => "Tiempo del modelo",
            Locale::Fr => "Temps du modèle",
            Locale::PtBr => "Tempo do modelo",
        },
        TextKey::SessionToolTime => match locale {
            Locale::En => "Tool time",
            Locale::ZhCn => "工具调用用时",
            Locale::ZhTw => "工具呼叫用時",
            Locale::Ja => "ツール実行時間",
            Locale::Ko => "도구 실행 시간",
            Locale::De => "Werkzeugzeit",
            Locale::Es => "Tiempo de herramientas",
            Locale::Fr => "Temps des outils",
            Locale::PtBr => "Tempo das ferramentas",
        },
        TextKey::SessionTtft => match locale {
            Locale::En => "Avg. first token (TTFT)",
            Locale::ZhCn => "首 token 平均 (TTFT)",
            Locale::ZhTw => "首 token 平均 (TTFT)",
            Locale::Ja => "平均初回トークン (TTFT)",
            Locale::Ko => "평균 첫 토큰 (TTFT)",
            Locale::De => "Ø erster Token (TTFT)",
            Locale::Es => "Primer token medio (TTFT)",
            Locale::Fr => "Premier token moyen (TTFT)",
            Locale::PtBr => "Média até o 1º token (TTFT)",
        },
        TextKey::SessionTps => match locale {
            Locale::En => "Output speed (TPS)",
            Locale::ZhCn => "输出速度 (TPS)",
            Locale::ZhTw => "輸出速度 (TPS)",
            Locale::Ja => "出力速度 (TPS)",
            Locale::Ko => "출력 속도 (TPS)",
            Locale::De => "Ausgabetempo (TPS)",
            Locale::Es => "Velocidad de salida (TPS)",
            Locale::Fr => "Débit de sortie (TPS)",
            Locale::PtBr => "Velocidade de saída (TPS)",
        },
        TextKey::SessionEstimate => match locale {
            Locale::En => "Est. cost at current model rates",
            Locale::ZhCn => "按当前模型估算费用",
            Locale::ZhTw => "按目前模型估算費用",
            Locale::Ja => "現モデル料金での概算",
            Locale::Ko => "현재 모델 요금으로 추정",
            Locale::De => "Schätzkosten (aktuelles Modell)",
            Locale::Es => "Coste estimado (modelo actual)",
            Locale::Fr => "Coût estimé (modèle actuel)",
            Locale::PtBr => "Custo estimado (modelo atual)",
        },
        TextKey::SessionPartial => match locale {
            Locale::En => {
                "Partial statistics. Values cover recorded data only; — means unavailable."
            }
            Locale::ZhCn => "部分统计：数值仅含已记录的数据；— 表示无数据。",
            Locale::ZhTw => "部分統計：數值僅含已記錄的資料；— 表示無資料。",
            Locale::Ja => "一部の統計のみ。記録された値を表示。— はデータなし。",
            Locale::Ko => "일부 통계입니다. 기록된 값만 표시하며 —는 데이터 없음을 뜻합니다.",
            Locale::De => "Teilstatistik. Nur erfasste Daten; — bedeutet nicht verfügbar.",
            Locale::Es => "Estadísticas parciales. Solo datos registrados; — indica sin datos.",
            Locale::Fr => {
                "Statistiques partielles. Données enregistrées uniquement ; — indique une valeur indisponible."
            }
            Locale::PtBr => {
                "Estatísticas parciais. Apenas dados registrados; — indica indisponível."
            }
        },
        TextKey::ContextWindowTitle => match locale {
            Locale::En => "Context Window",
            Locale::ZhCn => "上下文窗口",
            Locale::ZhTw => "上下文視窗",
            Locale::Ja => "コンテキストウィンドウ",
            Locale::Ko => "컨텍스트 창",
            Locale::De => "Kontextfenster",
            Locale::Es => "Ventana de contexto",
            Locale::Fr => "Fenêtre de contexte",
            Locale::PtBr => "Janela de contexto",
        },
        TextKey::ContextUsedSuffix => match locale {
            Locale::En => "used",
            Locale::ZhCn => "已占用",
            Locale::ZhTw => "已佔用",
            Locale::Ja => "使用中",
            Locale::Ko => "사용됨",
            Locale::De => "belegt",
            Locale::Es => "usado",
            Locale::Fr => "utilisé",
            Locale::PtBr => "usado",
        },
        TextKey::ContextPromptTokens => match locale {
            Locale::En => "Prompt tokens",
            Locale::ZhCn => "输入 Token",
            Locale::ZhTw => "輸入 Token",
            Locale::Ja => "入力トークン",
            Locale::Ko => "프롬프트 토큰",
            Locale::De => "Prompt-Token",
            Locale::Es => "Tokens de prompt",
            Locale::Fr => "Tokens de prompt",
            Locale::PtBr => "Tokens do prompt",
        },
        TextKey::ContextCompletionTokens => match locale {
            Locale::En => "Completion tokens",
            Locale::ZhCn => "输出 Token",
            Locale::ZhTw => "輸出 Token",
            Locale::Ja => "出力トークン",
            Locale::Ko => "완료 토큰",
            Locale::De => "Antwort-Token",
            Locale::Es => "Tokens de salida",
            Locale::Fr => "Tokens de réponse",
            Locale::PtBr => "Tokens de conclusão",
        },
        TextKey::ContextTotalTurnUsage => match locale {
            Locale::En => "Total turn usage",
            Locale::ZhCn => "本轮总消耗",
            Locale::ZhTw => "本輪總消耗",
            Locale::Ja => "ターン合計",
            Locale::Ko => "총 턴 사용량",
            Locale::De => "Gesamt im Turn",
            Locale::Es => "Total del turno",
            Locale::Fr => "Total du tour",
            Locale::PtBr => "Total do turno",
        },
        TextKey::ContextCompressionPolicy => match locale {
            Locale::En => "Compression strategy",
            Locale::ZhCn => "压缩策略",
            Locale::ZhTw => "壓縮策略",
            Locale::Ja => "圧縮方式",
            Locale::Ko => "압축 방식",
            Locale::De => "Komprimierungsstrategie",
            Locale::Es => "Estrategia de compresión",
            Locale::Fr => "Stratégie de compression",
            Locale::PtBr => "Estratégia de compactação",
        },
        TextKey::ContextAdaptiveCompression => match locale {
            Locale::En => "ACP · Adaptive",
            Locale::ZhCn => "ACP · 分层动态压缩",
            Locale::ZhTw => "ACP · 分層動態壓縮",
            Locale::Ja => "ACP · 適応型",
            Locale::Ko => "ACP · 적응형",
            Locale::De => "ACP · adaptiv",
            Locale::Es => "ACP · adaptativa",
            Locale::Fr => "ACP · adaptative",
            Locale::PtBr => "ACP · adaptativa",
        },
        TextKey::ContextFixedCompression => match locale {
            Locale::En => "Fixed · ACP off",
            Locale::ZhCn => "固定阈值 · ACP 关闭",
            Locale::ZhTw => "固定閾值 · ACP 關閉",
            Locale::Ja => "固定 · ACP オフ",
            Locale::Ko => "고정 임계값 · ACP 끔",
            Locale::De => "Fest · ACP aus",
            Locale::Es => "Fija · ACP desactivado",
            Locale::Fr => "Fixe · ACP désactivé",
            Locale::PtBr => "Fixa · ACP desativado",
        },
        TextKey::ContextHighPressure => match locale {
            Locale::En => "High pressure",
            Locale::ZhCn => "高压力",
            Locale::ZhTw => "高壓力",
            Locale::Ja => "高負荷",
            Locale::Ko => "높은 압력",
            Locale::De => "Hohe Auslastung",
            Locale::Es => "Presión alta",
            Locale::Fr => "Forte pression",
            Locale::PtBr => "Pressão alta",
        },
        TextKey::ContextCompressionFallback => match locale {
            Locale::En => "Fallback compaction",
            Locale::ZhCn => "兜底压缩",
            Locale::ZhTw => "備援壓縮",
            Locale::Ja => "代替圧縮",
            Locale::Ko => "대체 압축",
            Locale::De => "Ersatzkomprimierung",
            Locale::Es => "Compresión de respaldo",
            Locale::Fr => "Compression de secours",
            Locale::PtBr => "Compactação de contingência",
        },
        TextKey::ContextEmergencyPressure => match locale {
            Locale::En => "Emergency pressure",
            Locale::ZhCn => "紧急压力",
            Locale::ZhTw => "緊急壓力",
            Locale::Ja => "緊急負荷",
            Locale::Ko => "긴급 압력",
            Locale::De => "Kritische Auslastung",
            Locale::Es => "Presión crítica",
            Locale::Fr => "Pression critique",
            Locale::PtBr => "Pressão crítica",
        },
        TextKey::ContextAdaptiveCompressionHint => match locale {
            Locale::En => "ACP chooses compression tiers based on context growth and pressure.",
            Locale::ZhCn => "ACP 根据上下文增长与压力选择压缩层级，并非只在固定阈值执行。",
            Locale::ZhTw => "ACP 依上下文成長與壓力選擇壓縮層級，不限於固定閾值。",
            Locale::Ja => "ACP はコンテキストの増加と負荷に応じて圧縮段階を選びます。",
            Locale::Ko => "ACP는 컨텍스트 증가량과 압력에 따라 압축 단계를 선택합니다.",
            Locale::De => "ACP wählt Komprimierungsstufen nach Kontextwachstum und Auslastung.",
            Locale::Es => {
                "ACP elige el nivel de compresión según el crecimiento y la presión del contexto."
            }
            Locale::Fr => {
                "ACP choisit le niveau de compression selon la croissance et la pression du contexte."
            }
            Locale::PtBr => {
                "O ACP escolhe o nível de compactação conforme o crescimento e a pressão do contexto."
            }
        },
        TextKey::ContextCompressionFallbackPct => match locale {
            Locale::En => "Fallback threshold (%)",
            Locale::ZhCn => "兜底压缩阈值（%）",
            Locale::ZhTw => "備援壓縮閾值（%）",
            Locale::Ja => "代替圧縮のしきい値 (%)",
            Locale::Ko => "대체 압축 임계값 (%)",
            Locale::De => "Ersatzschwelle (%)",
            Locale::Es => "Umbral de respaldo (%)",
            Locale::Fr => "Seuil de secours (%)",
            Locale::PtBr => "Limite de contingência (%)",
        },
        TextKey::ContextAutoCompactTrigger => match locale {
            Locale::En => "Auto-compact trigger",
            Locale::ZhCn => "自动压缩阈值",
            Locale::ZhTw => "自動壓縮閾值",
            Locale::Ja => "自動圧縮しきい値",
            Locale::Ko => "자동 압축 임계값",
            Locale::De => "Auto-Kompakt-Schwelle",
            Locale::Es => "Umbral de autocompactación",
            Locale::Fr => "Seuil d'auto-compactage",
            Locale::PtBr => "Limite de compactação automática",
        },
        TextKey::ContextCompactNow => match locale {
            Locale::En => "Compact conversation now",
            Locale::ZhCn => "立即压缩对话上下文",
            Locale::ZhTw => "立即壓縮對話上下文",
            Locale::Ja => "今すぐコンテキストを圧縮",
            Locale::Ko => "지금 대화 컨텍스트 압축",
            Locale::De => "Konversation jetzt komprimieren",
            Locale::Es => "Compactar la conversación ahora",
            Locale::Fr => "Compacter la conversation maintenant",
            Locale::PtBr => "Compactar a conversa agora",
        },
        TextKey::NewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
            Locale::De => "Neuer Chat",
            Locale::Es => "Nuevo chat",
            Locale::Fr => "Nouveau chat",
            Locale::PtBr => "Novo chat",
        },
        TextKey::SessionPlaceholderTitle => match locale {
            Locale::En => "New Session",
            Locale::ZhCn => "新会话",
            Locale::ZhTw => "新工作階段",
            Locale::Ja => "新しいセッション",
            Locale::Ko => "새 세션",
            Locale::De => "Neue Sitzung",
            Locale::Es => "Nueva sesión",
            Locale::Fr => "Nouvelle session",
            Locale::PtBr => "Nova sessão",
        },
        TextKey::NewWorktreeTip => match locale {
            Locale::En => "New isolated Worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "新規 Worktree 分離セッション",
            Locale::Ko => "새 격리 Worktree 세션",
            Locale::De => "Neue isolierte Worktree-Sitzung",
            Locale::Es => "Nueva sesión Worktree aislada",
            Locale::Fr => "Nouvelle session Worktree isolée",
            Locale::PtBr => "Nova sessão Worktree isolada",
        },
        TextKey::Pinned => match locale {
            Locale::En => "Pinned",
            Locale::ZhCn => "已置顶",
            Locale::ZhTw => "已釘選",
            Locale::Ja => "ピン留め",
            Locale::Ko => "고정됨",
            Locale::De => "Angeheftet",
            Locale::Es => "Fijados",
            Locale::Fr => "Épinglés",
            Locale::PtBr => "Fixados",
        },
        TextKey::Recents => match locale {
            Locale::En => "Recents",
            Locale::ZhCn => "最近会话",
            Locale::ZhTw => "最近對話",
            Locale::Ja => "最近の履歴",
            Locale::Ko => "최근 대화",
            Locale::De => "Zuletzt",
            Locale::Es => "Recientes",
            Locale::Fr => "Récents",
            Locale::PtBr => "Recentes",
        },
        TextKey::NoConversationsYet => match locale {
            Locale::En => "No conversations yet",
            Locale::ZhCn => "暂无会话记录",
            Locale::ZhTw => "尚無對話紀錄",
            Locale::Ja => "まだ会話がありません",
            Locale::Ko => "아직 대화가 없습니다",
            Locale::De => "Noch keine Unterhaltungen",
            Locale::Es => "Aún no hay conversaciones",
            Locale::Fr => "Aucune conversation pour l'instant",
            Locale::PtBr => "Nenhuma conversa ainda",
        },
        TextKey::FilterProjectsPlaceholder => match locale {
            Locale::En => "Filter projects…",
            Locale::ZhCn => "筛选项目…",
            Locale::ZhTw => "篩選專案…",
            Locale::Ja => "プロジェクトを絞り込む…",
            Locale::Ko => "프로젝트 필터링…",
            Locale::De => "Projekte filtern…",
            Locale::Es => "Filtrar proyectos…",
            Locale::Fr => "Filtrer les projets…",
            Locale::PtBr => "Filtrar projetos…",
        },
        TextKey::NoMatchingProjects => match locale {
            Locale::En => "No matching projects",
            Locale::ZhCn => "没有匹配的项目",
            Locale::ZhTw => "沒有符合的專案",
            Locale::Ja => "該当するプロジェクトはありません",
            Locale::Ko => "일치하는 프로젝트가 없습니다",
            Locale::De => "Keine passenden Projekte",
            Locale::Es => "No hay proyectos coincidentes",
            Locale::Fr => "Aucun projet correspondant",
            Locale::PtBr => "Nenhum projeto correspondente",
        },
        TextKey::NoProjectsInSidebar => match locale {
            Locale::En => "No projects yet",
            Locale::ZhCn => "暂无项目",
            Locale::ZhTw => "尚無專案",
            Locale::Ja => "プロジェクトはまだありません",
            Locale::Ko => "아직 프로젝트가 없습니다",
            Locale::De => "Noch keine Projekte",
            Locale::Es => "Aún no hay proyectos",
            Locale::Fr => "Aucun projet pour le moment",
            Locale::PtBr => "Ainda não há projetos",
        },
        TextKey::Settings => match locale {
            Locale::En => "Settings",
            Locale::ZhCn => "设置",
            Locale::ZhTw => "設定",
            Locale::Ja => "設定",
            Locale::Ko => "설정",
            Locale::De => "Einstellungen",
            Locale::Es => "Ajustes",
            Locale::Fr => "Paramètres",
            Locale::PtBr => "Configurações",
        },
        TextKey::RenameChatTip => match locale {
            Locale::En => "Rename",
            Locale::ZhCn => "重命名",
            Locale::ZhTw => "重新命名",
            Locale::Ja => "名前変更",
            Locale::Ko => "이름 바꾸기",
            Locale::De => "Umbenennen",
            Locale::Es => "Renombrar",
            Locale::Fr => "Renommer",
            Locale::PtBr => "Renomear",
        },
        TextKey::DeleteChatTip => match locale {
            Locale::En => "Delete",
            Locale::ZhCn => "删除",
            Locale::ZhTw => "刪除",
            Locale::Ja => "削除",
            Locale::Ko => "삭제",
            Locale::De => "Löschen",
            Locale::Es => "Eliminar",
            Locale::Fr => "Supprimer",
            Locale::PtBr => "Excluir",
        },
        TextKey::PinChatTip => match locale {
            Locale::En => "Pin session",
            Locale::ZhCn => "置顶会话",
            Locale::ZhTw => "釘選對話",
            Locale::Ja => "ピン留め",
            Locale::Ko => "세션 고정",
            Locale::De => "Sitzung anheften",
            Locale::Es => "Fijar sesión",
            Locale::Fr => "Épingler la session",
            Locale::PtBr => "Fixar sessão",
        },
        TextKey::UnpinChatTip => match locale {
            Locale::En => "Unpin session",
            Locale::ZhCn => "取消置顶",
            Locale::ZhTw => "取消釘選",
            Locale::Ja => "ピン解除",
            Locale::Ko => "고정 해제",
            Locale::De => "Sitzung lösen",
            Locale::Es => "Soltar sesión",
            Locale::Fr => "Désépingler la session",
            Locale::PtBr => "Desafixar sessão",
        },
        TextKey::ArchiveChatTip => match locale {
            Locale::En => "Archive session",
            Locale::ZhCn => "归档会话",
            Locale::ZhTw => "封存對話",
            Locale::Ja => "セッションをアーカイブ",
            Locale::Ko => "세션 보관",
            Locale::De => "Sitzung archivieren",
            Locale::Es => "Archivar sesión",
            Locale::Fr => "Archiver la session",
            Locale::PtBr => "Arquivar sessão",
        },
        TextKey::UnarchiveChatTip => match locale {
            Locale::En => "Unarchive session",
            Locale::ZhCn => "取消归档",
            Locale::ZhTw => "取消封存",
            Locale::Ja => "アーカイブを解除",
            Locale::Ko => "보관 취소",
            Locale::De => "Archivierung aufheben",
            Locale::Es => "Desarchivar sesión",
            Locale::Fr => "Désarchiver la session",
            Locale::PtBr => "Desarquivar sessão",
        },
        TextKey::AttachImageTip => match locale {
            Locale::En => "Attach an image",
            Locale::ZhCn => "附加图片",
            Locale::ZhTw => "附加圖片",
            Locale::Ja => "画像を添付",
            Locale::Ko => "이미지 첨부",
            Locale::De => "Bild anhängen",
            Locale::Es => "Adjuntar una imagen",
            Locale::Fr => "Joindre une image",
            Locale::PtBr => "Anexar uma imagem",
        },
        TextKey::AttachImageTitle => match locale {
            Locale::En => "Choose images",
            Locale::ZhCn => "选择图片",
            Locale::ZhTw => "選擇圖片",
            Locale::Ja => "画像を選択",
            Locale::Ko => "이미지 선택",
            Locale::De => "Bilder auswählen",
            Locale::Es => "Elegir imágenes",
            Locale::Fr => "Choisir des images",
            Locale::PtBr => "Escolher imagens",
        },
        TextKey::AttachImageFailed => match locale {
            Locale::En => "That image could not be attached (empty or too large)",
            Locale::ZhCn => "无法附加该图片（为空或超出大小限制）",
            Locale::ZhTw => "無法附加該圖片（為空或超出大小限制）",
            Locale::Ja => "画像を添付できませんでした（空、またはサイズ超過）",
            Locale::Ko => "이미지를 첨부할 수 없습니다(비었거나 너무 큼)",
            Locale::De => "Bild konnte nicht angehängt werden (leer oder zu groß)",
            Locale::Es => "No se pudo adjuntar la imagen (vacía o demasiado grande)",
            Locale::Fr => "Impossible de joindre l'image (vide ou trop volumineuse)",
            Locale::PtBr => "Não foi possível anexar a imagem (vazia ou grande demais)",
        },
        TextKey::AttachImageLimitReached => match locale {
            Locale::En => "Too many images in one message",
            Locale::ZhCn => "单条消息的图片数量已达上限",
            Locale::ZhTw => "單條訊息的圖片數量已達上限",
            Locale::Ja => "1 通に添付できる画像の上限に達しました",
            Locale::Ko => "한 메시지에 첨부할 수 있는 이미지 수를 초과했습니다",
            Locale::De => "Zu viele Bilder in einer Nachricht",
            Locale::Es => "Demasiadas imágenes en un mensaje",
            Locale::Fr => "Trop d'images dans un seul message",
            Locale::PtBr => "Imagens demais em uma mensagem",
        },
        TextKey::AttachImageCount => match locale {
            Locale::En => "images",
            Locale::ZhCn => "张图片",
            Locale::ZhTw => "張圖片",
            Locale::Ja => "枚の画像",
            Locale::Ko => "개 이미지",
            Locale::De => "Bilder",
            Locale::Es => "imágenes",
            Locale::Fr => "images",
            Locale::PtBr => "imagens",
        },
        TextKey::AttachImageUnsupported => match locale {
            Locale::En => "This model does not accept images",
            Locale::ZhCn => "当前模型不支持图片输入",
            Locale::ZhTw => "目前模型不支援圖片輸入",
            Locale::Ja => "このモデルは画像入力に対応していません",
            Locale::Ko => "이 모델은 이미지 입력을 지원하지 않습니다",
            Locale::De => "Dieses Modell akzeptiert keine Bilder",
            Locale::Es => "Este modelo no acepta imágenes",
            Locale::Fr => "Ce modèle n'accepte pas les images",
            Locale::PtBr => "Este modelo não aceita imagens",
        },
        TextKey::ForkChatTip => match locale {
            Locale::En => "Fork session",
            Locale::ZhCn => "派生会话",
            Locale::ZhTw => "分岔對話",
            Locale::Ja => "セッションを分岐",
            Locale::Ko => "세션 분기",
            Locale::De => "Sitzung forken",
            Locale::Es => "Bifurcar sesión",
            Locale::Fr => "Dupliquer la session",
            Locale::PtBr => "Bifurcar sessão",
        },
        TextKey::SaveTitleTip => match locale {
            Locale::En => "Save title",
            Locale::ZhCn => "保存标题",
            Locale::ZhTw => "儲存標題",
            Locale::Ja => "タイトルを保存",
            Locale::Ko => "제목 저장",
            Locale::De => "Titel speichern",
            Locale::Es => "Guardar título",
            Locale::Fr => "Enregistrer le titre",
            Locale::PtBr => "Salvar título",
        },
        TextKey::CancelRenameTip => match locale {
            Locale::En => "Cancel rename",
            Locale::ZhCn => "取消重命名",
            Locale::ZhTw => "取消重新命名",
            Locale::Ja => "名前変更をキャンセル",
            Locale::Ko => "이름 바꾸기 취소",
            Locale::De => "Umbenennen abbrechen",
            Locale::Es => "Cancelar renombrado",
            Locale::Fr => "Annuler le renommage",
            Locale::PtBr => "Cancelar renomeação",
        },
        TextKey::DirtyWorktreeTitle => match locale {
            Locale::En => "Uncommitted worktree changes",
            Locale::ZhCn => "Worktree 有未提交改动",
            Locale::ZhTw => "Worktree 有未提交變更",
            Locale::Ja => "未コミットの変更があります",
            Locale::Ko => "커밋되지 않은 변경 사항이 있습니다",
            Locale::De => "Nicht committete Worktree-Änderungen",
            Locale::Es => "Cambios sin confirmar en el worktree",
            Locale::Fr => "Modifications non validées du worktree",
            Locale::PtBr => "Alterações não commitadas no worktree",
        },
        TextKey::ForceDelete => match locale {
            Locale::En => "Force delete",
            Locale::ZhCn => "强制删除",
            Locale::ZhTw => "強制刪除",
            Locale::Ja => "強制削除",
            Locale::Ko => "강제 삭제",
            Locale::De => "Endgültig löschen",
            Locale::Es => "Forzar eliminación",
            Locale::Fr => "Supprimer de force",
            Locale::PtBr => "Forçar exclusão",
        },
        TextKey::Cancel => match locale {
            Locale::En => "Cancel",
            Locale::ZhCn => "取消",
            Locale::ZhTw => "取消",
            Locale::Ja => "キャンセル",
            Locale::Ko => "취소",
            Locale::De => "Abbrechen",
            Locale::Es => "Cancelar",
            Locale::Fr => "Annuler",
            Locale::PtBr => "Cancelar",
        },
        TextKey::ComposerPlaceholder => match locale {
            Locale::En => "Ask Quench, @mention files, or type / commands...",
            Locale::ZhCn => "输入指令、@ 引用工作区文件或输入 / 命令…",
            Locale::ZhTw => "輸入指令、@ 引用工作區檔案或輸入 / 命令…",
            Locale::Ja => "指示を入力、@ でファイル参照、/ でコマンド…",
            Locale::Ko => "메시지 입력, @로 파일 참조, /로 명령어…",
            Locale::De => "Frag Quench, @-erwähne Dateien oder tippe / Befehle…",
            Locale::Es => "Pregunta a Quench, usa @archivos o escribe / comandos…",
            Locale::Fr => {
                "Demandez à Quench, @mentionnez des fichiers ou tapez / pour les commandes…"
            }
            Locale::PtBr => "Pergunte ao Quench, @mencione arquivos ou digite / para comandos…",
        },
        TextKey::ComposerPlaceholderBusy => match locale {
            Locale::En => "Type a follow-up to queue while Quench works...",
            Locale::ZhCn => "运行中可继续输入，按 Enter 加入待发送队列…",
            Locale::ZhTw => "執行中可繼續輸入，按 Enter 加入佇列…",
            Locale::Ja => "実行中に追加入力してキューに追加できます…",
            Locale::Ko => "실행 중 후속 메시지를 입력해 대기열에 추가…",
            Locale::De => "Folgenachricht eingeben, um sie einzuplanen…",
            Locale::Es => "Escribe un seguimiento para encolar mientras Quench trabaja…",
            Locale::Fr => "Écrivez un suivi à mettre en file pendant que Quench travaille…",
            Locale::PtBr => "Digite um acompanhamento para enfileirar enquanto o Quench trabalha…",
        },
        TextKey::ComposerPlaceholderHint => match locale {
            Locale::En => "Type / for commands · @ for files",
            Locale::ZhCn => "输入 / 查看命令 · @ 引用文件",
            Locale::ZhTw => "輸入 / 查看指令 · @ 引用檔案",
            Locale::Ja => "/ でコマンド · @ でファイル参照",
            Locale::Ko => "/ 로 명령어 · @ 로 파일 참조",
            Locale::De => "/ für Befehle · @ für Dateien",
            Locale::Es => "/ para comandos · @ para archivos",
            Locale::Fr => "/ pour les commandes · @ pour les fichiers",
            Locale::PtBr => "/ para comandos · @ para arquivos",
        },
        TextKey::ComposerPlaceholderShortcut => match locale {
            Locale::En => "Shift+Enter for newline · Send to submit",
            Locale::ZhCn => "Shift+Enter 换行 · 点击发送提交",
            Locale::ZhTw => "Shift+Enter 換行 · 點擊傳送提交",
            Locale::Ja => "Shift+Enter で改行 · 送信で実行",
            Locale::Ko => "Shift+Enter 줄바꿈 · 전송으로 제출",
            Locale::De => "Shift+Enter für Zeilenumbruch · Senden zum Abschicken",
            Locale::Es => "Shift+Enter para salto de línea · Enviar para enviar",
            Locale::Fr => "Maj+Entrée pour un saut de ligne · Envoyer pour valider",
            Locale::PtBr => "Shift+Enter para nova linha · Enviar para enviar",
        },
        TextKey::AttachFilesTip => match locale {
            Locale::En => "Attach workspace files",
            Locale::ZhCn => "附加工作区文件",
            Locale::ZhTw => "附加工作區檔案",
            Locale::Ja => "ワークスペースファイルを添付",
            Locale::Ko => "워크스페이스 파일 첨부",
            Locale::De => "Workspace-Dateien anhängen",
            Locale::Es => "Adjuntar archivos del workspace",
            Locale::Fr => "Joindre des fichiers du workspace",
            Locale::PtBr => "Anexar arquivos do workspace",
        },
        TextKey::SwitchWorkspaceTip => match locale {
            Locale::En => "Switch workspace folder",
            Locale::ZhCn => "切换工作区目录",
            Locale::ZhTw => "切換工作區目錄",
            Locale::Ja => "ワークスペースフォルダ切替",
            Locale::Ko => "워크스페이스 폴더 전환",
            Locale::De => "Workspace-Ordner wechseln",
            Locale::Es => "Cambiar carpeta del workspace",
            Locale::Fr => "Changer de dossier de travail",
            Locale::PtBr => "Trocar a pasta do workspace",
        },
        TextKey::NextMessageModel => match locale {
            Locale::En => "Model for next message",
            Locale::ZhCn => "下次发送使用的模型",
            Locale::ZhTw => "下次傳送使用的模型",
            Locale::Ja => "次のメッセージのモデル",
            Locale::Ko => "다음 메시지에 사용할 모델",
            Locale::De => "Modell für die nächste Nachricht",
            Locale::Es => "Modelo del próximo mensaje",
            Locale::Fr => "Modèle du prochain message",
            Locale::PtBr => "Modelo da próxima mensagem",
        },
        TextKey::SelectModelTip => match locale {
            Locale::En => "Switch active provider / model",
            Locale::ZhCn => "切换当前模型配置",
            Locale::ZhTw => "切換目前模型設定",
            Locale::Ja => "モデル・プロファイルを切替",
            Locale::Ko => "활성 모델 프로필 전환",
            Locale::De => "Aktiven Provider / Modell wechseln",
            Locale::Es => "Cambiar proveedor / modelo activo",
            Locale::Fr => "Changer de fournisseur / modèle actif",
            Locale::PtBr => "Trocar provedor / modelo ativo",
        },
        TextKey::SendTip => match locale {
            Locale::En => "Send message (Enter)",
            Locale::ZhCn => "发送消息 (Enter)",
            Locale::ZhTw => "傳送訊息 (Enter)",
            Locale::Ja => "送信 (Enter)",
            Locale::Ko => "보내기 (Enter)",
            Locale::De => "Nachricht senden (Enter)",
            Locale::Es => "Enviar mensaje (Enter)",
            Locale::Fr => "Envoyer le message (Entrée)",
            Locale::PtBr => "Enviar mensagem (Enter)",
        },
        TextKey::QueuePromptTip => match locale {
            Locale::En => "Queue follow-up message (Enter)",
            Locale::ZhCn => "加入发送队列 (Enter)",
            Locale::ZhTw => "加入傳送佇列 (Enter)",
            Locale::Ja => "キューに追加 (Enter)",
            Locale::Ko => "대기열에 추가 (Enter)",
            Locale::De => "Folgenachricht einreihen (Enter)",
            Locale::Es => "Encolar mensaje de seguimiento (Enter)",
            Locale::Fr => "Mettre le suivi en file (Entrée)",
            Locale::PtBr => "Enfileirar mensagem de acompanhamento (Enter)",
        },
        TextKey::StopTip => match locale {
            Locale::En => "Stop turn (Esc)",
            Locale::ZhCn => "立即停止当前轮次 (Esc)",
            Locale::ZhTw => "立即停止目前輪次 (Esc)",
            Locale::Ja => "実行を停止 (Esc)",
            Locale::Ko => "현재 턴 중지 (Esc)",
            Locale::De => "Turn stoppen (Esc)",
            Locale::Es => "Detener turno (Esc)",
            Locale::Fr => "Arrêter le tour (Échap)",
            Locale::PtBr => "Parar turno (Esc)",
        },
        TextKey::EscToStop => match locale {
            Locale::En => "Esc to stop",
            Locale::ZhCn => "按 Esc 停止",
            Locale::ZhTw => "按 Esc 停止",
            Locale::Ja => "Esc で停止",
            Locale::Ko => "Esc로 중지",
            Locale::De => "Esc zum Stoppen",
            Locale::Es => "Esc para detener",
            Locale::Fr => "Échap pour arrêter",
            Locale::PtBr => "Esc para parar",
        },
        TextKey::ManageModelsInSettings => match locale {
            Locale::En => "Manage models in Settings...",
            Locale::ZhCn => "在设置中管理模型配置…",
            Locale::ZhTw => "在設定中管理模型設定…",
            Locale::Ja => "設定でモデルを管理…",
            Locale::Ko => "설정에서 모델 관리…",
            Locale::De => "Modelle in den Einstellungen verwalten…",
            Locale::Es => "Gestiona los modelos en Ajustes…",
            Locale::Fr => "Gérer les modèles dans les paramètres…",
            Locale::PtBr => "Gerenciar modelos nas Configurações…",
        },
        TextKey::NoSavedProfilesYet => match locale {
            Locale::En => "No saved profiles yet",
            Locale::ZhCn => "尚未保存模型配置",
            Locale::ZhTw => "尚未儲存模型設定",
            Locale::Ja => "保存済みプロファイルがありません",
            Locale::Ko => "저장된 프로필이 없습니다",
            Locale::De => "Noch keine Profile gespeichert",
            Locale::Es => "Aún no hay perfiles guardados",
            Locale::Fr => "Aucun profil enregistré",
            Locale::PtBr => "Nenhum perfil salvo ainda",
        },
        TextKey::QueuedPromptsLabel => match locale {
            Locale::En => "Queued",
            Locale::ZhCn => "待发送队列",
            Locale::ZhTw => "待傳送佇列",
            Locale::Ja => "待機中",
            Locale::Ko => "대기열",
            Locale::De => "In Warteschlange",
            Locale::Es => "En cola",
            Locale::Fr => "En file",
            Locale::PtBr => "Na fila",
        },
        TextKey::MoveQueuedUpTip => match locale {
            Locale::En => "Move up in queue",
            Locale::ZhCn => "上移优先级",
            Locale::ZhTw => "上移優先順序",
            Locale::Ja => "上へ移動",
            Locale::Ko => "위로 이동",
            Locale::De => "In der Warteschlange nach oben",
            Locale::Es => "Subir en la cola",
            Locale::Fr => "Monter dans la file",
            Locale::PtBr => "Subir na fila",
        },
        TextKey::EditQueuedTip => match locale {
            Locale::En => "Edit in composer",
            Locale::ZhCn => "放回输入框编辑",
            Locale::ZhTw => "放回輸入框編輯",
            Locale::Ja => "入力欄へ戻して編集",
            Locale::Ko => "입력창으로 가져와 편집",
            Locale::De => "Im Eingabefeld bearbeiten",
            Locale::Es => "Editar en el compositor",
            Locale::Fr => "Modifier dans le composeur",
            Locale::PtBr => "Editar no compositor",
        },
        TextKey::EditQueuedDraftNotEmpty => match locale {
            Locale::En => {
                "Send or clear the current draft and attachments before editing a queued prompt."
            }
            Locale::ZhCn => "请先发送或清空当前草稿及附件，再编辑排队消息。",
            Locale::ZhTw => "請先傳送或清空目前的草稿和附件，再編輯佇列訊息。",
            Locale::Ja => {
                "待機中のメッセージを編集する前に、現在の下書きと添付を送信するか消去してください。"
            }
            Locale::Ko => {
                "대기 중인 메시지를 편집하려면 먼저 현재 초안과 첨부 파일을 보내거나 지우세요."
            }
            Locale::De => "Sende oder leere zuerst den aktuellen Entwurf mit seinen Anhängen.",
            Locale::Es => {
                "Envía o borra el borrador actual y sus adjuntos antes de editar un mensaje en cola."
            }
            Locale::Fr => {
                "Envoyez ou effacez le brouillon actuel et ses pièces jointes avant de modifier un message en attente."
            }
            Locale::PtBr => {
                "Envie ou limpe o rascunho atual e os anexos antes de editar uma mensagem na fila."
            }
        },
        TextKey::RemoveQueuedTip => match locale {
            Locale::En => "Remove from queue",
            Locale::ZhCn => "移出队列",
            Locale::ZhTw => "移出佇列",
            Locale::Ja => "キューから削除",
            Locale::Ko => "대기열에서 제거",
            Locale::De => "Aus der Warteschlange entfernen",
            Locale::Es => "Quitar de la cola",
            Locale::Fr => "Retirer de la file",
            Locale::PtBr => "Remover da fila",
        },
        TextKey::MoveQueuedDownTip => match locale {
            Locale::En => "Move down in queue",
            Locale::ZhCn => "下移优先级",
            Locale::ZhTw => "下移優先順序",
            Locale::Ja => "下へ移動",
            Locale::Ko => "아래로 이동",
            Locale::De => "In der Warteschlange nach unten",
            Locale::Es => "Bajar en la cola",
            Locale::Fr => "Descendre dans la file",
            Locale::PtBr => "Descer na fila",
        },
        TextKey::TurnSupplement => match locale {
            Locale::En => "Supplement",
            Locale::ZhCn => "补充",
            Locale::ZhTw => "補充",
            Locale::Ja => "補足",
            Locale::Ko => "추가 지시",
            Locale::De => "Ergänzung",
            Locale::Es => "Indicación adicional",
            Locale::Fr => "Complément",
            Locale::PtBr => "Complemento",
        },
        TextKey::SendSupplementTip => match locale {
            Locale::En => "Supplement current turn without stopping it",
            Locale::ZhCn => "补充到当前轮次，不中断运行",
            Locale::ZhTw => "補充到目前輪次，不中斷執行",
            Locale::Ja => "実行中のターンを中断せずに補足",
            Locale::Ko => "실행 중인 턴에 중단 없이 추가",
            Locale::De => "Laufenden Durchgang ohne Unterbrechung ergänzen",
            Locale::Es => "Añadir al turno actual sin interrumpirlo",
            Locale::Fr => "Compléter le tour en cours sans l’interrompre",
            Locale::PtBr => "Complementar o turno atual sem interromper",
        },
        TextKey::SupplementPending => match locale {
            Locale::En => "Waiting for the next model step",
            Locale::ZhCn => "等候当前步骤结束后补充",
            Locale::ZhTw => "等候目前步驟結束後補充",
            Locale::Ja => "次のステップで反映",
            Locale::Ko => "다음 단계에서 반영 대기 중",
            Locale::De => "Wartet auf den nächsten Modellschritt",
            Locale::Es => "Esperando el siguiente paso del modelo",
            Locale::Fr => "En attente de la prochaine étape du modèle",
            Locale::PtBr => "Aguardando a próxima etapa do modelo",
        },
        TextKey::SupplementHeld => match locale {
            Locale::En => "Not sent",
            Locale::ZhCn => "未发送",
            Locale::ZhTw => "未傳送",
            Locale::Ja => "未送信",
            Locale::Ko => "전송되지 않음",
            Locale::De => "Nicht gesendet",
            Locale::Es => "Sin enviar",
            Locale::Fr => "Non envoyé",
            Locale::PtBr => "Não enviado",
        },
        TextKey::SupplementUnavailable => match locale {
            Locale::En => "No active turn ready for a supplement; your message was kept.",
            Locale::ZhCn => "当前轮次暂不能接收补充，消息已保留。",
            Locale::ZhTw => "目前輪次暫時無法接收補充，訊息已保留。",
            Locale::Ja => "補足できる実行中のターンがありません。メッセージを保持しました。",
            Locale::Ko => "추가 가능한 턴이 없습니다. 메시지를 보관했습니다.",
            Locale::De => "Kein laufender Durchgang bereit; Nachricht beibehalten.",
            Locale::Es => "Ningún turno acepta la indicación; se conservó el mensaje.",
            Locale::Fr => "Aucun tour ne peut recevoir le complément ; message conservé.",
            Locale::PtBr => "Nenhum turno disponível para complementar; mensagem mantida.",
        },
        TextKey::SendQueuedNowTip => match locale {
            Locale::En => "Send now",
            Locale::ZhCn => "立即发送",
            Locale::ZhTw => "立即傳送",
            Locale::Ja => "今すぐ送信",
            Locale::Ko => "지금 보내기",
            Locale::De => "Jetzt senden",
            Locale::Es => "Enviar ahora",
            Locale::Fr => "Envoyer maintenant",
            Locale::PtBr => "Enviar agora",
        },
        TextKey::EmptyDraftAttachmentLabel => match locale {
            Locale::En => "(attachments only)",
            Locale::ZhCn => "（仅附件）",
            Locale::ZhTw => "（僅附件）",
            Locale::Ja => "（添付のみ）",
            Locale::Ko => "(첨부 파일만)",
            Locale::De => "(nur Anhänge)",
            Locale::Es => "(solo adjuntos)",
            Locale::Fr => "(pièces jointes uniquement)",
            Locale::PtBr => "(somente anexos)",
        },
        TextKey::ModeLabel => match locale {
            Locale::En => "Mode",
            Locale::ZhCn => "模式",
            Locale::ZhTw => "模式",
            Locale::Ja => "モード",
            Locale::Ko => "모드",
            Locale::De => "Modus",
            Locale::Es => "Modo",
            Locale::Fr => "Mode",
            Locale::PtBr => "Modo",
        },
        TextKey::ModeAgent => match locale {
            Locale::En => "Agent",
            Locale::ZhCn => "智能体",
            Locale::ZhTw => "智慧體",
            Locale::Ja => "エージェント",
            Locale::Ko => "에이전트",
            Locale::De => "Agent",
            Locale::Es => "Agente",
            Locale::Fr => "Agent",
            Locale::PtBr => "Agente",
        },
        TextKey::ModeAgentDesc => match locale {
            Locale::En => "Standard coding agent with configured approval rules",
            Locale::ZhCn => "标准编码协作模式，按权限策略执行",
            Locale::ZhTw => "標準編碼協作模式，依權限策略執行",
            Locale::Ja => "通常の開発エージェント（権限ルールに従う）",
            Locale::Ko => "권한 정책을 따르는 표준 코딩 에이전트",
            Locale::De => "Standard-Coding-Agent mit den konfigurierten Freigaberegeln",
            Locale::Es => "Agente de código estándar con las reglas de aprobación configuradas",
            Locale::Fr => "Agent de code standard avec les règles d'approbation configurées",
            Locale::PtBr => "Agente de código padrão com as regras de aprovação configuradas",
        },
        TextKey::ModePlan => match locale {
            Locale::En => "Plan",
            Locale::ZhCn => "规划",
            Locale::ZhTw => "規劃",
            Locale::Ja => "プラン",
            Locale::Ko => "계획",
            Locale::De => "Plan",
            Locale::Es => "Plan",
            Locale::Fr => "Plan",
            Locale::PtBr => "Plano",
        },
        TextKey::ModePlanDesc => match locale {
            Locale::En => "Read-only inspection and planning; blocks edits and shell",
            Locale::ZhCn => "只读分析与规划方案，禁止改写文件与执行命令",
            Locale::ZhTw => "唯讀分析與規劃方案，禁止改寫檔案與執行命令",
            Locale::Ja => "読み取り専用の設計・計画モード（変更・実行を禁止）",
            Locale::Ko => "읽기 전용 분석/계획 모드 (편집 및 명령 차단)",
            Locale::De => "Nur-Lesen-Prüfung und Planung; blockiert Bearbeitungen und Shell",
            Locale::Es => "Inspección y planificación de solo lectura; bloquea ediciones y shell",
            Locale::Fr => {
                "Inspection et planification en lecture seule ; bloque les éditions et le shell"
            }
            Locale::PtBr => "Inspeção e planejamento somente leitura; bloqueia edições e shell",
        },
        TextKey::ModeGoal => match locale {
            Locale::En => "Goal",
            Locale::ZhCn => "目标",
            Locale::ZhTw => "目標",
            Locale::Ja => "ゴール",
            Locale::Ko => "목표",
            Locale::De => "Ziel",
            Locale::Es => "Objetivo",
            Locale::Fr => "Objectif",
            Locale::PtBr => "Objetivo",
        },
        TextKey::ModeGoalDesc => match locale {
            Locale::En => "Autonomous execution with higher step budget until verified",
            Locale::ZhCn => "高步数自主闭环执行，直至目标通过验收",
            Locale::ZhTw => "高步數自主閉環執行，直到目標通過驗收",
            Locale::Ja => "達成・検証まで自律的に完遂（ステップ上限拡張）",
            Locale::Ko => "목표 검증까지 자율 연속 실행 (스텝 확장)",
            Locale::De => "Autonome Ausführung mit höherem Schrittbudget bis zur Verifikation",
            Locale::Es => "Ejecución autónoma con más pasos hasta verificar el resultado",
            Locale::Fr => {
                "Exécution autonome avec un budget d'étapes plus élevé jusqu'à vérification"
            }
            Locale::PtBr => "Execução autônoma com orçamento de passos maior até a verificação",
        },
        TextKey::PermissionLabel => match locale {
            Locale::En => "Permissions",
            Locale::ZhCn => "权限",
            Locale::ZhTw => "權限",
            Locale::Ja => "権限",
            Locale::Ko => "권한",
            Locale::De => "Berechtigungen",
            Locale::Es => "Permisos",
            Locale::Fr => "Autorisations",
            Locale::PtBr => "Permissões",
        },
        TextKey::NewSessionPermissionScope => match locale {
            Locale::En => {
                "Applies only to new desktop chats. Existing chats keep their permissions. Plan mode stays read-only."
            }
            Locale::ZhCn => "仅对新建桌面会话生效，已有会话的权限不变。规划模式仍为只读。",
            Locale::ZhTw => "僅套用到新建的桌面對話，現有對話的權限不變。規劃模式仍為唯讀。",
            Locale::Ja => {
                "新しいデスクトップチャットにのみ適用されます。既存のチャットの権限は変わりません。プランモードは読み取り専用のままです。"
            }
            Locale::Ko => {
                "새 데스크톱 대화에만 적용됩니다. 기존 대화의 권한은 바뀌지 않으며 계획 모드는 계속 읽기 전용입니다."
            }
            Locale::De => {
                "Gilt nur für neue Desktop-Chats. Bestehende Chats behalten ihre Berechtigungen. Der Planmodus bleibt schreibgeschützt."
            }
            Locale::Es => {
                "Solo se aplica a los nuevos chats de escritorio. Los chats existentes conservan sus permisos. El modo Plan sigue siendo de solo lectura."
            }
            Locale::Fr => {
                "S’applique uniquement aux nouvelles conversations sur ordinateur. Les conversations existantes conservent leurs autorisations. Le mode Plan reste en lecture seule."
            }
            Locale::PtBr => {
                "Aplica-se apenas a novas conversas no aplicativo para computador. As conversas existentes mantêm as permissões. O modo Plano continua somente leitura."
            }
        },
        TextKey::PermAsk => match locale {
            Locale::En => "Ask",
            Locale::ZhCn => "每次询问",
            Locale::ZhTw => "每次詢問",
            Locale::Ja => "確認する",
            Locale::Ko => "확인",
            Locale::De => "Nachfragen",
            Locale::Es => "Preguntar",
            Locale::Fr => "Demander",
            Locale::PtBr => "Perguntar",
        },
        TextKey::PermAskDesc => match locale {
            Locale::En => "Ask before edits, commands and web requests unless already approved.",
            Locale::ZhCn => "编辑、执行命令和联网请求前先询问，已有授权除外。",
            Locale::ZhTw => "編輯、執行命令和連網請求前先詢問，已有授權除外。",
            Locale::Ja => {
                "事前に許可したものを除き、編集・コマンド・ウェブへのアクセス前に確認します。"
            }
            Locale::Ko => "미리 허용한 경우를 제외하고 편집, 명령 실행, 웹 요청 전에 확인합니다.",
            Locale::De => {
                "Vor Änderungen, Befehlen und Webanfragen nachfragen, sofern sie nicht bereits genehmigt sind."
            }
            Locale::Es => {
                "Preguntar antes de editar, ejecutar comandos o acceder a la web, salvo que ya se haya autorizado."
            }
            Locale::Fr => {
                "Demander avant toute modification, commande ou requête web, sauf autorisation préalable."
            }
            Locale::PtBr => {
                "Perguntar antes de editar, executar comandos ou acessar a web, salvo autorização prévia."
            }
        },
        TextKey::PermAcceptEdits => match locale {
            Locale::En => "Accept Edits",
            Locale::ZhCn => "允许编辑",
            Locale::ZhTw => "允許編輯",
            Locale::Ja => "編集を自動許可",
            Locale::Ko => "편집 자동 허용",
            Locale::De => "Änderungen annehmen",
            Locale::Es => "Aceptar ediciones",
            Locale::Fr => "Accepter les éditions",
            Locale::PtBr => "Aceitar edições",
        },
        TextKey::PermAcceptEditsDesc => match locale {
            Locale::En => {
                "Apply permitted edits automatically. Ask before commands and web requests unless already approved."
            }
            Locale::ZhCn => "自动应用允许的编辑；执行命令和联网请求前仍询问，已有授权除外。",
            Locale::ZhTw => "自動套用允許的編輯；執行命令和連網請求前仍會詢問，已有授權除外。",
            Locale::Ja => {
                "許可された編集は自動で適用します。コマンドやウェブへのアクセスは事前許可がない限り確認します。"
            }
            Locale::Ko => {
                "허용된 편집은 자동 적용합니다. 미리 허용하지 않은 명령 실행과 웹 요청은 확인합니다."
            }
            Locale::De => {
                "Erlaubte Änderungen automatisch anwenden. Bei Befehlen und Webanfragen ohne vorherige Genehmigung nachfragen."
            }
            Locale::Es => {
                "Aplicar las ediciones permitidas. Preguntar antes de ejecutar comandos o acceder a la web si no hay autorización previa."
            }
            Locale::Fr => {
                "Appliquer les modifications permises. Demander avant les commandes et les requêtes web sans autorisation préalable."
            }
            Locale::PtBr => {
                "Aplicar as edições permitidas. Perguntar antes de executar comandos ou acessar a web se não houver autorização prévia."
            }
        },
        TextKey::PermAuto => match locale {
            Locale::En => "Auto",
            Locale::ZhCn => "全自动",
            Locale::ZhTw => "全自動",
            Locale::Ja => "すべて自動",
            Locale::Ko => "모두 자동",
            Locale::De => "Automatisch",
            Locale::Es => "Automático",
            Locale::Fr => "Auto",
            Locale::PtBr => "Automático",
        },
        TextKey::PermAutoDesc => match locale {
            Locale::En => {
                "Permitted edits, commands and web tools run without asking, including metered searches and regenerated calls. Deny rules and sandbox limits still apply. Switching does not approve requests already waiting for review."
            }
            Locale::ZhCn => {
                "允许的编辑、命令和联网工具无需询问即可执行，包括可能收费的搜索及重新生成的调用。禁用规则和沙箱限制仍然有效。切换权限不会批准已在等待确认的请求。"
            }
            Locale::ZhTw => {
                "允許的編輯、命令和連網工具無須詢問即可執行，包括可能收費的搜尋及重新產生的呼叫。停用規則與沙箱限制仍然有效。切換權限不會核准已在等待確認的要求。"
            }
            Locale::Ja => {
                "許可された編集・コマンド・ネットワークツールは確認なしで実行されます。従量課金の検索や再生成された呼び出しも対象です。禁止ルールとサンドボックス制限は有効なままです。確認待ちの操作は自動承認されません。"
            }
            Locale::Ko => {
                "허용된 편집, 명령 및 웹 도구는 확인 없이 실행됩니다. 유료 검색과 다시 생성된 호출도 포함됩니다. 차단 규칙과 샌드박스 제한은 유지되며, 확인 대기 중인 요청은 자동으로 승인되지 않습니다."
            }
            Locale::De => {
                "Erlaubte Änderungen, Befehle und Webtools laufen ohne Nachfrage, auch kostenpflichtige Suchen und neu generierte Aufrufe. Verbote und Sandbox-Grenzen gelten weiterhin. Bereits wartende Anfragen werden nicht genehmigt."
            }
            Locale::Es => {
                "Las ediciones, los comandos y las herramientas web permitidos se ejecutan sin preguntar, incluidas las búsquedas de pago y las llamadas regeneradas. Se mantienen los bloqueos y los límites del entorno aislado. Las solicitudes pendientes no se aprueban al cambiar de modo."
            }
            Locale::Fr => {
                "Les modifications, commandes et outils web autorisés s’exécutent sans confirmation, y compris les recherches payantes et les appels régénérés. Les interdictions et les limites du bac à sable restent en vigueur. Les demandes en attente ne sont pas approuvées lors du changement."
            }
            Locale::PtBr => {
                "Edições, comandos e ferramentas web permitidos são executados sem confirmação, inclusive pesquisas pagas e chamadas geradas novamente. Os bloqueios e limites do ambiente isolado continuam valendo. A troca não aprova solicitações pendentes."
            }
        },
        TextKey::PermPlanReadOnly => match locale {
            Locale::En => {
                "Plan is read-only: edits and commands are blocked. Web requests can still need approval."
            }
            Locale::ZhCn => "规划模式只读：不能编辑文件或执行命令。联网请求仍可能需要批准。",
            Locale::ZhTw => "規劃模式唯讀：不能編輯檔案或執行命令。連網請求仍可能需要核准。",
            Locale::Ja => {
                "プランモードは読み取り専用です。編集とコマンドは禁止され、ウェブへのアクセスには確認が必要な場合があります。"
            }
            Locale::Ko => {
                "계획 모드는 읽기 전용입니다. 편집과 명령 실행은 차단되며 웹 요청에는 승인이 필요할 수 있습니다."
            }
            Locale::De => {
                "Der Planmodus ist schreibgeschützt: Änderungen und Befehle sind gesperrt. Webanfragen können weiterhin eine Genehmigung erfordern."
            }
            Locale::Es => {
                "El modo Plan es de solo lectura: no permite ediciones ni comandos. Las solicitudes web pueden requerir confirmación."
            }
            Locale::Fr => {
                "Le mode Plan est en lecture seule : les modifications et les commandes sont bloquées. Les requêtes web peuvent nécessiter une confirmation."
            }
            Locale::PtBr => {
                "O modo Plano é somente leitura: edições e comandos estão bloqueados. Solicitações web ainda podem exigir aprovação."
            }
        },
        TextKey::PermGoalPolicy => match locale {
            Locale::En => "Goal policy",
            Locale::ZhCn => "目标权限",
            Locale::ZhTw => "目標權限",
            Locale::Ja => "ゴールの権限",
            Locale::Ko => "목표 모드 권한",
            Locale::De => "Ziel-Regel",
            Locale::Es => "Permisos de Objetivo",
            Locale::Fr => "Règle Objectif",
            Locale::PtBr => "Regra do Objetivo",
        },
        TextKey::PermLockedInGoal => match locale {
            Locale::En => {
                "Goal automatically approves permitted edits and commands. Web requests still ask unless already authorized."
            }
            Locale::ZhCn => {
                "目标模式会自动批准允许的编辑和命令。联网请求仍须单独批准，已有授权除外。"
            }
            Locale::ZhTw => {
                "目標模式會自動核准允許的編輯和命令。連網請求仍須單獨核准，已有授權除外。"
            }
            Locale::Ja => {
                "ゴールモードは許可された編集とコマンドを自動承認します。ウェブアクセスは事前の許可がない限り個別に確認します。"
            }
            Locale::Ko => {
                "목표 모드는 허용된 편집과 명령을 자동 승인합니다. 웹 요청은 미리 허용하지 않았다면 별도로 확인합니다."
            }
            Locale::De => {
                "Der Ziel-Modus genehmigt erlaubte Änderungen und Befehle automatisch. Webanfragen erfordern weiterhin eine eigene Genehmigung, sofern noch keine vorliegt."
            }
            Locale::Es => {
                "El modo Objetivo aprueba las ediciones y los comandos permitidos. Las solicitudes web se confirman por separado, salvo autorización previa."
            }
            Locale::Fr => {
                "Le mode Objectif approuve les modifications et commandes permises. Les requêtes web nécessitent une confirmation distincte, sauf autorisation préalable."
            }
            Locale::PtBr => {
                "O modo Objetivo aprova as edições e os comandos permitidos. Solicitações web exigem confirmação separada, salvo autorização prévia."
            }
        },
        TextKey::SlashCompactDesc => match locale {
            Locale::En => "Summarize older turns to free context budget",
            Locale::ZhCn => "摘要较早对话以释放上下文额度",
            Locale::ZhTw => "摘要較早對話以釋放上下文額度",
            Locale::Ja => "古い会話を要約してコンテキストを節約",
            Locale::Ko => "이전 대화를 요약하여 컨텍스트 확보",
            Locale::De => "Ältere Turns zusammenfassen, um Kontextbudget freizugeben",
            Locale::Es => "Resumir turnos antiguos para liberar contexto",
            Locale::Fr => "Résumer les tours anciens pour libérer du contexte",
            Locale::PtBr => "Resumir turnos antigos para liberar o contexto",
        },
        TextKey::SlashNewDesc => match locale {
            Locale::En => "Start a new chat session",
            Locale::ZhCn => "新建普通会话",
            Locale::ZhTw => "新增一般對話",
            Locale::Ja => "新しいチャットを開始",
            Locale::Ko => "새 채팅 세션 시작",
            Locale::De => "Neue Chat-Sitzung starten",
            Locale::Es => "Iniciar una nueva sesión de chat",
            Locale::Fr => "Démarrer une nouvelle session de chat",
            Locale::PtBr => "Iniciar uma nova sessão de chat",
        },
        TextKey::SlashWorktreeDesc => match locale {
            Locale::En => "Start an isolated git worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "分離された Git Worktree セッションを開始",
            Locale::Ko => "격리된 Git Worktree 세션 시작",
            Locale::De => "Isolierte git-Worktree-Sitzung starten",
            Locale::Es => "Iniciar una sesión aislada en git worktree",
            Locale::Fr => "Démarrer une session git worktree isolée",
            Locale::PtBr => "Iniciar uma sessão git worktree isolada",
        },
        TextKey::SlashDrawerDesc => match locale {
            Locale::En => "Toggle the right Worktree & Files drawer",
            Locale::ZhCn => "展开或收起右侧 Worktree 与文件抽屉",
            Locale::ZhTw => "展開或收合右側 Worktree 與檔案抽屜",
            Locale::Ja => "右側の Worktree・ファイルドロワーを切替",
            Locale::Ko => "오른쪽 Worktree 및 파일 서랍 토글",
            Locale::De => "Rechte Worktree- & Dateien-Leiste umschalten",
            Locale::Es => "Alternar el panel derecho Worktree y archivos",
            Locale::Fr => "Afficher/masquer le panneau Worktree et fichiers",
            Locale::PtBr => "Alternar o painel direito Worktree e arquivos",
        },
        TextKey::SlashThemeDesc => match locale {
            Locale::En => "Toggle dark / light theme for the current style",
            Locale::ZhCn => "切换当前风格的深色 / 浅色主题",
            Locale::ZhTw => "切換目前風格的深色 / 淺色主題",
            Locale::Ja => "現在のスタイルのダーク / ライトテーマを切替",
            Locale::Ko => "현재 스타일의 다크 / 라이트 테마 전환",
            Locale::De => "Dunkles / helles Design für den aktuellen Stil wechseln",
            Locale::Es => "Alternar tema oscuro / claro del estilo actual",
            Locale::Fr => "Basculer entre thème sombre et clair du style actuel",
            Locale::PtBr => "Alternar tema escuro / claro do estilo atual",
        },
        TextKey::SlashExportDesc => match locale {
            Locale::En => "Copy conversation transcript as Markdown",
            Locale::ZhCn => "将当前对话导出并复制为 Markdown",
            Locale::ZhTw => "將目前對話匯出並複製為 Markdown",
            Locale::Ja => "会話を Markdown としてコピー",
            Locale::Ko => "대화를 Markdown으로 복사",
            Locale::De => "Konversation als Markdown kopieren",
            Locale::Es => "Copiar la conversación como Markdown",
            Locale::Fr => "Copier la conversation en Markdown",
            Locale::PtBr => "Copiar a conversa como Markdown",
        },
        TextKey::SlashSettingsDesc => match locale {
            Locale::En => "Open Settings modal",
            Locale::ZhCn => "打开设置面板",
            Locale::ZhTw => "開啟設定面板",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
            Locale::De => "Einstellungen öffnen",
            Locale::Es => "Abrir Ajustes",
            Locale::Fr => "Ouvrir les paramètres",
            Locale::PtBr => "Abrir as Configurações",
        },
        TextKey::SlashClearDesc => match locale {
            Locale::En => "Clear the composer draft",
            Locale::ZhCn => "清空当前输入草稿",
            Locale::ZhTw => "清空目前輸入草稿",
            Locale::Ja => "入力中の下書きを消去",
            Locale::Ko => "입력 초안 지우기",
            Locale::De => "Eingabefeld leeren",
            Locale::Es => "Borrar el borrador del compositor",
            Locale::Fr => "Vider le brouillon du composeur",
            Locale::PtBr => "Limpar o rascunho do compositor",
        },
        TextKey::SlashRevokeDesc => match locale {
            Locale::En => "Revoke approvals granted for this session",
            Locale::ZhCn => "撤销本会话内已授予的许可",
            Locale::ZhTw => "撤銷本工作階段內已授予的許可",
            Locale::Ja => "このセッションで許可した内容を取り消す",
            Locale::Ko => "이 세션에서 허용한 항목 취소",
            Locale::De => "Für diese Sitzung erteilte Freigaben widerrufen",
            Locale::Es => "Revocar las aprobaciones dadas en esta sesión",
            Locale::Fr => "Révoquer les approbations accordées à cette session",
            Locale::PtBr => "Revogar as aprovações concedidas nesta sessão",
        },
        TextKey::SlashRevokeNone => match locale {
            Locale::En => "No session-wide approvals to revoke",
            Locale::ZhCn => "当前没有可撤销的会话内许可",
            Locale::ZhTw => "目前沒有可撤銷的工作階段內許可",
            Locale::Ja => "取り消せるセッション許可はありません",
            Locale::Ko => "취소할 세션 허용이 없습니다",
            Locale::De => "Keine sitzungsweiten Freigaben zu widerrufen",
            Locale::Es => "No hay aprobaciones de sesión que revocar",
            Locale::Fr => "Aucune approbation de session à révoquer",
            Locale::PtBr => "Nenhuma aprovação de sessão para revogar",
        },
        TextKey::SlashImportDesc => match locale {
            Locale::En => "Import a transcript file as a new session",
            Locale::ZhCn => "导入会话记录文件为新会话",
            Locale::ZhTw => "匯入對話記錄檔為新工作階段",
            Locale::Ja => "記録ファイルを新しいセッションとして取り込む",
            Locale::Ko => "기록 파일을 새 세션으로 가져오기",
            Locale::De => "Transkriptdatei als neue Sitzung importieren",
            Locale::Es => "Importar un archivo de transcripción como sesión nueva",
            Locale::Fr => "Importer un fichier de transcription comme nouvelle session",
            Locale::PtBr => "Importar um arquivo de transcrição como nova sessão",
        },
        TextKey::ImportTranscriptTitle => match locale {
            Locale::En => "Import a transcript",
            Locale::ZhCn => "导入会话记录",
            Locale::ZhTw => "匯入對話記錄",
            Locale::Ja => "記録を取り込む",
            Locale::Ko => "기록 가져오기",
            Locale::De => "Transkript importieren",
            Locale::Es => "Importar una transcripción",
            Locale::Fr => "Importer une transcription",
            Locale::PtBr => "Importar uma transcrição",
        },
        TextKey::ImportTranscriptFailed => match locale {
            Locale::En => "Import failed",
            Locale::ZhCn => "导入失败",
            Locale::ZhTw => "匯入失敗",
            Locale::Ja => "取り込みに失敗しました",
            Locale::Ko => "가져오기 실패",
            Locale::De => "Import fehlgeschlagen",
            Locale::Es => "Error al importar",
            Locale::Fr => "Échec de l'import",
            Locale::PtBr => "Falha na importação",
        },
        TextKey::ImportTranscriptEmpty => match locale {
            Locale::En => "The file contains no messages to import",
            Locale::ZhCn => "文件中没有可导入的消息",
            Locale::ZhTw => "檔案中沒有可匯入的訊息",
            Locale::Ja => "取り込めるメッセージがありません",
            Locale::Ko => "가져올 메시지가 없습니다",
            Locale::De => "Die Datei enthält keine Nachrichten",
            Locale::Es => "El archivo no contiene mensajes",
            Locale::Fr => "Le fichier ne contient aucun message",
            Locale::PtBr => "O arquivo não contém mensagens",
        },
        TextKey::ImportSession => match locale {
            Locale::En => "Import session",
            Locale::ZhCn => "导入会话",
            Locale::ZhTw => "匯入工作階段",
            Locale::Ja => "セッションを取り込む",
            Locale::Ko => "세션 가져오기",
            Locale::De => "Sitzung importieren",
            Locale::Es => "Importar sesión",
            Locale::Fr => "Importer une session",
            Locale::PtBr => "Importar sessão",
        },
        TextKey::MentionFilesHeader => match locale {
            Locale::En => "Files and conversations",
            Locale::ZhCn => "文件和历史会话",
            Locale::ZhTw => "檔案與歷史對話",
            Locale::Ja => "ファイルと過去の会話",
            Locale::Ko => "파일 및 이전 대화",
            Locale::De => "Dateien und Unterhaltungen",
            Locale::Es => "Archivos y conversaciones",
            Locale::Fr => "Fichiers et conversations",
            Locale::PtBr => "Arquivos e conversas",
        },
        TextKey::MentionNoMatches => match locale {
            Locale::En => "No matching files or conversations",
            Locale::ZhCn => "没有匹配的文件或会话",
            Locale::ZhTw => "沒有相符的檔案或對話",
            Locale::Ja => "該当するファイルや会話はありません",
            Locale::Ko => "일치하는 파일 또는 대화 없음",
            Locale::De => "Keine passenden Dateien oder Unterhaltungen",
            Locale::Es => "No hay archivos ni conversaciones coincidentes",
            Locale::Fr => "Aucun fichier ni conversation correspondants",
            Locale::PtBr => "Nenhum arquivo ou conversa correspondente",
        },
        TextKey::SuggestionHint => match locale {
            Locale::En => "Tab to accept · Esc to ignore",
            Locale::ZhCn => "Tab 采纳 · Esc 忽略",
            Locale::ZhTw => "Tab 採用 · Esc 忽略",
            Locale::Ja => "Tab で確定 · Esc で閉じる",
            Locale::Ko => "Tab으로 선택 · Esc로 닫기",
            Locale::De => "Tab zum Übernehmen · Esc zum Verwerfen",
            Locale::Es => "Tab para aceptar · Esc para ignorar",
            Locale::Fr => "Tab pour accepter · Échap pour ignorer",
            Locale::PtBr => "Tab para aceitar · Esc para ignorar",
        },
        TextKey::PromptExpand => match locale {
            Locale::En => "Expand full prompt",
            Locale::ZhCn => "展开完整输入",
            Locale::ZhTw => "展開完整輸入",
            Locale::Ja => "入力をすべて表示",
            Locale::Ko => "입력 전체 펼치기",
            Locale::De => "Eingabe ausklappen",
            Locale::Es => "Mostrar la entrada completa",
            Locale::Fr => "Afficher le message entier",
            Locale::PtBr => "Expandir a mensagem",
        },
        TextKey::PromptCollapse => match locale {
            Locale::En => "Collapse prompt",
            Locale::ZhCn => "收起输入",
            Locale::ZhTw => "收合輸入",
            Locale::Ja => "入力を折りたたむ",
            Locale::Ko => "입력 접기",
            Locale::De => "Eingabe einklappen",
            Locale::Es => "Contraer la entrada",
            Locale::Fr => "Replier le message",
            Locale::PtBr => "Recolher a mensagem",
        },
        TextKey::Copy => match locale {
            Locale::En => "Copy",
            Locale::ZhCn => "复制",
            Locale::ZhTw => "複製",
            Locale::Ja => "コピー",
            Locale::Ko => "복사",
            Locale::De => "Kopieren",
            Locale::Es => "Copiar",
            Locale::Fr => "Copier",
            Locale::PtBr => "Copiar",
        },
        TextKey::Copied => match locale {
            Locale::En => "Copied",
            Locale::ZhCn => "已复制",
            Locale::ZhTw => "已複製",
            Locale::Ja => "コピー済み",
            Locale::Ko => "복사됨",
            Locale::De => "Kopiert",
            Locale::Es => "Copiado",
            Locale::Fr => "Copié",
            Locale::PtBr => "Copiado",
        },
        TextKey::ScrollToBottom => match locale {
            Locale::En => "Scroll to bottom",
            Locale::ZhCn => "回到底部",
            Locale::ZhTw => "捲動到底部",
            Locale::Ja => "最下部へ",
            Locale::Ko => "맨 아래로",
            Locale::De => "Nach unten scrollen",
            Locale::Es => "Ir al final",
            Locale::Fr => "Aller en bas",
            Locale::PtBr => "Ir para o fim",
        },
        TextKey::StreamingLabel => match locale {
            Locale::En => "Streaming…",
            Locale::ZhCn => "正在输出…",
            Locale::ZhTw => "正在輸出…",
            Locale::Ja => "出力中…",
            Locale::Ko => "출력 중…",
            Locale::De => "Empfängt…",
            Locale::Es => "Recibiendo…",
            Locale::Fr => "Réception…",
            Locale::PtBr => "Recebendo…",
        },
        TextKey::LiveOutputLabel => match locale {
            Locale::En => "Live output (last 12 lines)",
            Locale::ZhCn => "实时输出（最近 12 行）",
            Locale::ZhTw => "即時輸出（最近 12 行）",
            Locale::Ja => "ライブ出力（直近12行）",
            Locale::Ko => "실시간 출력 (최근 12줄)",
            Locale::De => "Live-Ausgabe (letzte 12 Zeilen)",
            Locale::Es => "Salida en vivo (últimas 12 líneas)",
            Locale::Fr => "Sortie en direct (12 dernières lignes)",
            Locale::PtBr => "Saída ao vivo (últimas 12 linhas)",
        },
        TextKey::ArgumentsLabel => match locale {
            Locale::En => "Arguments",
            Locale::ZhCn => "参数",
            Locale::ZhTw => "參數",
            Locale::Ja => "引数",
            Locale::Ko => "인수",
            Locale::De => "Argumente",
            Locale::Es => "Argumentos",
            Locale::Fr => "Arguments",
            Locale::PtBr => "Argumentos",
        },
        TextKey::ConsoleLabel => match locale {
            Locale::En => "Console",
            Locale::ZhCn => "控制台输出",
            Locale::ZhTw => "主控台輸出",
            Locale::Ja => "コンソール",
            Locale::Ko => "콘솔",
            Locale::De => "Konsole",
            Locale::Es => "Consola",
            Locale::Fr => "Console",
            Locale::PtBr => "Console",
        },
        TextKey::OutputLabel => match locale {
            Locale::En => "Output",
            Locale::ZhCn => "返回结果",
            Locale::ZhTw => "回傳結果",
            Locale::Ja => "出力結果",
            Locale::Ko => "출력",
            Locale::De => "Ausgabe",
            Locale::Es => "Salida",
            Locale::Fr => "Sortie",
            Locale::PtBr => "Saída",
        },
        TextKey::OpenInEditor => match locale {
            Locale::En => "Open in Editor",
            Locale::ZhCn => "在编辑器中打开",
            Locale::ZhTw => "在編輯器中開啟",
            Locale::Ja => "エディタで開く",
            Locale::Ko => "에디터에서 열기",
            Locale::De => "Im Editor öffnen",
            Locale::Es => "Abrir en el editor",
            Locale::Fr => "Ouvrir dans l'éditeur",
            Locale::PtBr => "Abrir no editor",
        },
        TextKey::ContextCompactedLabel => match locale {
            Locale::En => "Context compacted",
            Locale::ZhCn => "上下文已压缩",
            Locale::ZhTw => "上下文已壓縮",
            Locale::Ja => "コンテキスト圧縮済み",
            Locale::Ko => "컨텍스트 압축됨",
            Locale::De => "Kontext komprimiert",
            Locale::Es => "Contexto compactado",
            Locale::Fr => "Contexte compacté",
            Locale::PtBr => "Contexto compactado",
        },
        TextKey::CloseTip => match locale {
            Locale::En => "Close (Esc)",
            Locale::ZhCn => "关闭 (Esc)",
            Locale::ZhTw => "關閉 (Esc)",
            Locale::Ja => "閉じる (Esc)",
            Locale::Ko => "닫기 (Esc)",
            Locale::De => "Schließen (Esc)",
            Locale::Es => "Cerrar (Esc)",
            Locale::Fr => "Fermer (Échap)",
            Locale::PtBr => "Fechar (Esc)",
        },
        TextKey::DisplayTruncated => match locale {
            Locale::En => "[display truncated]",
            Locale::ZhCn => "[显示已截断]",
            Locale::ZhTw => "[顯示已截斷]",
            Locale::Ja => "[表示を省略]",
            Locale::Ko => "[표시 생략됨]",
            Locale::De => "[Anzeige gekürzt]",
            Locale::Es => "[visualización truncada]",
            Locale::Fr => "[affichage tronqué]",
            Locale::PtBr => "[exibição truncada]",
        },
        TextKey::TodoStripTitle => match locale {
            Locale::En => "Plan checklist",
            Locale::ZhCn => "计划清单",
            Locale::ZhTw => "計畫清單",
            Locale::Ja => "計画チェックリスト",
            Locale::Ko => "계획 체크리스트",
            Locale::De => "Plan-Checkliste",
            Locale::Es => "Lista del plan",
            Locale::Fr => "Liste du plan",
            Locale::PtBr => "Lista do plano",
        },
        TextKey::TodoHidden => match locale {
            Locale::En => "more",
            Locale::ZhCn => "更多",
            Locale::ZhTw => "更多",
            Locale::Ja => "件を省略",
            Locale::Ko => "개 더",
            Locale::De => "weitere",
            Locale::Es => "más",
            Locale::Fr => "de plus",
            Locale::PtBr => "mais",
        },
        TextKey::ConsoleLimitReached => match locale {
            Locale::En => "[console output limit reached]",
            Locale::ZhCn => "[已达控制台输出上限]",
            Locale::ZhTw => "[已達主控台輸出上限]",
            Locale::Ja => "[コンソール出力の上限に達しました]",
            Locale::Ko => "[콘솔 출력 한도에 도달했습니다]",
            Locale::De => "[Konsolen-Ausgabelimit erreicht]",
            Locale::Es => "[límite de salida de consola alcanzado]",
            Locale::Fr => "[limite de sortie console atteinte]",
            Locale::PtBr => "[limite de saída do console atingido]",
        },
        TextKey::EditFileTitle => match locale {
            Locale::En => "Edit file",
            Locale::ZhCn => "修改文件",
            Locale::ZhTw => "修改檔案",
            Locale::Ja => "ファイル編集",
            Locale::Ko => "파일 편집",
            Locale::De => "Datei bearbeiten",
            Locale::Es => "Editar archivo",
            Locale::Fr => "Modifier le fichier",
            Locale::PtBr => "Editar arquivo",
        },
        TextKey::CreateFileTitle => match locale {
            Locale::En => "Create file",
            Locale::ZhCn => "新建文件",
            Locale::ZhTw => "新增檔案",
            Locale::Ja => "ファイル作成",
            Locale::Ko => "파일 생성",
            Locale::De => "Datei erstellen",
            Locale::Es => "Crear archivo",
            Locale::Fr => "Créer un fichier",
            Locale::PtBr => "Criar arquivo",
        },
        TextKey::RunCommandTitle => match locale {
            Locale::En => "Run command",
            Locale::ZhCn => "执行命令",
            Locale::ZhTw => "執行命令",
            Locale::Ja => "コマンド実行",
            Locale::Ko => "명령 실행",
            Locale::De => "Befehl ausführen",
            Locale::Es => "Ejecutar comando",
            Locale::Fr => "Exécuter une commande",
            Locale::PtBr => "Executar comando",
        },
        TextKey::ConfirmMergeHint => match locale {
            Locale::En => "Click Confirm to merge back into base branch.",
            Locale::ZhCn => "点击确认以合并回基础分支。",
            Locale::ZhTw => "點擊確認以合併回基礎分支。",
            Locale::Ja => "確認をクリックしてベースブランチにマージします。",
            Locale::Ko => "확인을 클릭해 기본 브랜치로 병합하세요.",
            Locale::De => "Zum Zurückmergen in den Basisbranch auf Bestätigen klicken.",
            Locale::Es => "Pulsa Confirmar para fusionar en la rama base.",
            Locale::Fr => "Cliquez sur Confirmer pour fusionner dans la branche de base.",
            Locale::PtBr => "Clique em Confirmar para mesclar na branch base.",
        },
        TextKey::MergedWorktreeRemoved => match locale {
            Locale::En => " (worktree removed)",
            Locale::ZhCn => "（worktree 已删除）",
            Locale::ZhTw => "（worktree 已刪除）",
            Locale::Ja => "（worktree を削除しました）",
            Locale::Ko => " (worktree 제거됨)",
            Locale::De => " (Worktree entfernt)",
            Locale::Es => " (worktree eliminado)",
            Locale::Fr => " (worktree supprimé)",
            Locale::PtBr => " (worktree removido)",
        },
        TextKey::BrowserNavigateTitle => match locale {
            Locale::En => "Open web page",
            Locale::ZhCn => "打开网页",
            Locale::ZhTw => "開啟網頁",
            Locale::Ja => "ウェブページを開く",
            Locale::Ko => "웹페이지 열기",
            Locale::De => "Webseite öffnen",
            Locale::Es => "Abrir página web",
            Locale::Fr => "Ouvrir la page web",
            Locale::PtBr => "Abrir página da web",
        },
        TextKey::ActivateToolsTitle => match locale {
            Locale::En => "Prepare tools",
            Locale::ZhCn => "准备工具",
            Locale::ZhTw => "準備工具",
            Locale::Ja => "ツールを準備",
            Locale::Ko => "도구 준비",
            Locale::De => "Werkzeuge vorbereiten",
            Locale::Es => "Preparar herramientas",
            Locale::Fr => "Préparer les outils",
            Locale::PtBr => "Preparar ferramentas",
        },
        TextKey::ExecuteToolTitle => match locale {
            Locale::En => "Execute tool",
            Locale::ZhCn => "执行工具",
            Locale::ZhTw => "執行工具",
            Locale::Ja => "ツール実行",
            Locale::Ko => "도구 실행",
            Locale::De => "Tool ausführen",
            Locale::Es => "Ejecutar herramienta",
            Locale::Fr => "Exécuter l'outil",
            Locale::PtBr => "Executar ferramenta",
        },
        TextKey::StopTurnTip => match locale {
            Locale::En => "Stop turn (Esc)",
            Locale::ZhCn => "终止本轮（Esc）",
            Locale::ZhTw => "終止本輪（Esc）",
            Locale::Ja => "このターンを停止 (Esc)",
            Locale::Ko => "이 턴 중지 (Esc)",
            Locale::De => "Turn stoppen (Esc)",
            Locale::Es => "Detener turno (Esc)",
            Locale::Fr => "Arrêter le tour (Échap)",
            Locale::PtBr => "Parar turno (Esc)",
        },
        TextKey::RejectFeedbackPlaceholder => match locale {
            Locale::En => "Reject with feedback (optional)...",
            Locale::ZhCn => "输入拒绝理由（可选）…",
            Locale::ZhTw => "輸入拒絕理由（可選）…",
            Locale::Ja => "却下理由を入力（任意）…",
            Locale::Ko => "거절 사유 입력 (선택 사항)…",
            Locale::De => "Mit Feedback ablehnen (optional)…",
            Locale::Es => "Rechazar con comentarios (opcional)…",
            Locale::Fr => "Refuser avec un commentaire (facultatif)…",
            Locale::PtBr => "Rejeitar com comentário (opcional)…",
        },
        TextKey::Deny => match locale {
            Locale::En => "Deny",
            Locale::ZhCn => "拒绝",
            Locale::ZhTw => "拒絕",
            Locale::Ja => "拒否",
            Locale::Ko => "거절",
            Locale::De => "Ablehnen",
            Locale::Es => "Denegar",
            Locale::Fr => "Refuser",
            Locale::PtBr => "Negar",
        },
        TextKey::Allow => match locale {
            Locale::En => "Allow",
            Locale::ZhCn => "允许",
            Locale::ZhTw => "允許",
            Locale::Ja => "許可",
            Locale::Ko => "허용",
            Locale::De => "Zulassen",
            Locale::Es => "Permitir",
            Locale::Fr => "Autoriser",
            Locale::PtBr => "Permitir",
        },
        TextKey::AllowForSession => match locale {
            Locale::En => "Allow for session",
            Locale::ZhCn => "本会话内允许",
            Locale::ZhTw => "本工作階段內允許",
            Locale::Ja => "このセッションで許可",
            Locale::Ko => "이 세션에서 허용",
            Locale::De => "Für Sitzung zulassen",
            Locale::Es => "Permitir en la sesión",
            Locale::Fr => "Autoriser pour la session",
            Locale::PtBr => "Permitir nesta sessão",
        },
        TextKey::WorktreeTab => match locale {
            Locale::En => "Worktree",
            Locale::ZhCn => "分支隔离",
            Locale::ZhTw => "分支隔離",
            Locale::Ja => "Worktree",
            Locale::Ko => "Worktree",
            Locale::De => "Worktree",
            Locale::Es => "Worktree",
            Locale::Fr => "Worktree",
            Locale::PtBr => "Worktree",
        },
        TextKey::FilesTab => match locale {
            Locale::En => "Files",
            Locale::ZhCn => "文件",
            Locale::ZhTw => "檔案",
            Locale::Ja => "ファイル",
            Locale::Ko => "파일",
            Locale::De => "Dateien",
            Locale::Es => "Archivos",
            Locale::Fr => "Fichiers",
            Locale::PtBr => "Arquivos",
        },
        TextKey::TerminalTab => match locale {
            Locale::En => "Terminal",
            Locale::ZhCn => "终端",
            Locale::ZhTw => "終端機",
            Locale::Ja => "ターミナル",
            Locale::Ko => "터미널",
            Locale::De => "Terminal",
            Locale::Es => "Terminal",
            Locale::Fr => "Terminal",
            Locale::PtBr => "Terminal",
        },
        TextKey::BrowserTab => match locale {
            Locale::En => "Browser",
            Locale::ZhCn => "浏览器",
            Locale::ZhTw => "瀏覽器",
            Locale::Ja => "ブラウザ",
            Locale::Ko => "브라우저",
            Locale::De => "Browser",
            Locale::Es => "Navegador",
            Locale::Fr => "Navigateur",
            Locale::PtBr => "Navegador",
        },
        TextKey::BrowserBack => match locale {
            Locale::En => "Back",
            Locale::ZhCn => "后退",
            Locale::ZhTw => "上一頁",
            Locale::Ja => "戻る",
            Locale::Ko => "뒤로",
            Locale::De => "Zurück",
            Locale::Es => "Atrás",
            Locale::Fr => "Retour",
            Locale::PtBr => "Voltar",
        },
        TextKey::BrowserForward => match locale {
            Locale::En => "Forward",
            Locale::ZhCn => "前进",
            Locale::ZhTw => "下一頁",
            Locale::Ja => "進む",
            Locale::Ko => "앞으로",
            Locale::De => "Vorwärts",
            Locale::Es => "Adelante",
            Locale::Fr => "Suivant",
            Locale::PtBr => "Avançar",
        },
        TextKey::BrowserReload => match locale {
            Locale::En => "Reload",
            Locale::ZhCn => "刷新",
            Locale::ZhTw => "重新整理",
            Locale::Ja => "再読み込み",
            Locale::Ko => "새로고침",
            Locale::De => "Neu laden",
            Locale::Es => "Recargar",
            Locale::Fr => "Recharger",
            Locale::PtBr => "Recarregar",
        },
        TextKey::BrowserOpen => match locale {
            Locale::En => "Open",
            Locale::ZhCn => "打开",
            Locale::ZhTw => "開啟",
            Locale::Ja => "開く",
            Locale::Ko => "열기",
            Locale::De => "Öffnen",
            Locale::Es => "Abrir",
            Locale::Fr => "Ouvrir",
            Locale::PtBr => "Abrir",
        },
        TextKey::BrowserTabHint => match locale {
            Locale::En => "Type an address above to load it here.",
            Locale::ZhCn => "在上方输入网址，即可在此处打开。",
            Locale::ZhTw => "在上方輸入網址，即可在此處開啟。",
            Locale::Ja => "上のアドレス欄に入力すると、ここに表示されます。",
            Locale::Ko => "위 주소창에 입력하면 여기에서 열립니다.",
            Locale::De => "Gib oben eine Adresse ein, um sie hier zu laden.",
            Locale::Es => "Escribe una dirección arriba para cargarla aquí.",
            Locale::Fr => "Saisissez une adresse ci-dessus pour l'ouvrir ici.",
            Locale::PtBr => "Digite um endereço acima para carregá-lo aqui.",
        },
        TextKey::PrimaryWorkspaceSession => match locale {
            Locale::En => "Primary workspace session",
            Locale::ZhCn => "主工作区会话",
            Locale::ZhTw => "主工作區工作階段",
            Locale::Ja => "メインワークスペース",
            Locale::Ko => "기본 워크스페이스 세션",
            Locale::De => "Haupt-Workspace-Sitzung",
            Locale::Es => "Sesión del workspace principal",
            Locale::Fr => "Session du workspace principal",
            Locale::PtBr => "Sessão do workspace principal",
        },
        TextKey::WorktreeRequiresGit => match locale {
            Locale::En => "Worktree isolation requires a Git repository.",
            Locale::ZhCn => "Worktree 隔离需要当前目录为 Git 仓库。",
            Locale::ZhTw => "Worktree 隔離需要目前目錄為 Git 儲存庫。",
            Locale::Ja => "Worktree 分離には Git リポジトリが必要です。",
            Locale::Ko => "Worktree 격리는 Git 저장소가 필요합니다.",
            Locale::De => "Worktree-Isolation erfordert ein Git-Repository.",
            Locale::Es => "El aislamiento Worktree requiere un repositorio Git.",
            Locale::Fr => "L'isolation Worktree nécessite un dépôt Git.",
            Locale::PtBr => "O isolamento Worktree exige um repositório Git.",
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
            Locale::De => {
                "Dieser Chat läuft direkt in deinem Workspace. Starte eine Worktree-Sitzung, um Änderungen auf einem temporären Branch zu isolieren und danach sicher zurückzumergen."
            }
            Locale::Es => {
                "Este chat se ejecuta directamente en tu workspace. Inicia una sesión Worktree para aislar los cambios en una rama temporal y fusionarlos después de forma segura."
            }
            Locale::Fr => {
                "Ce chat s'exécute directement dans votre workspace. Démarrez une session Worktree pour isoler les modifications sur une branche temporaire, puis les fusionner en toute sécurité."
            }
            Locale::PtBr => {
                "Este chat roda direto no seu workspace. Inicie uma sessão Worktree para isolar as alterações em uma branch temporária e mesclar com segurança depois."
            }
        },
        TextKey::CreateWorktreeSession => match locale {
            Locale::En => "Create Worktree session",
            Locale::ZhCn => "创建 Worktree 会话",
            Locale::ZhTw => "建立 Worktree 工作階段",
            Locale::Ja => "Worktree セッションを作成",
            Locale::Ko => "Worktree 세션 만들기",
            Locale::De => "Worktree-Sitzung erstellen",
            Locale::Es => "Crear sesión Worktree",
            Locale::Fr => "Créer une session Worktree",
            Locale::PtBr => "Criar sessão Worktree",
        },
        TextKey::NoFilesTouchedYet => match locale {
            Locale::En => "Files read or edited in this session will appear here.",
            Locale::ZhCn => "本会话中读取或编辑过的文件会显示在此处。",
            Locale::ZhTw => "本對話中讀取或編輯過的檔案會顯示在此處。",
            Locale::Ja => "このセッションで参照・編集したファイルが表示されます。",
            Locale::Ko => "이 세션에서 읽거나 편집한 파일이 여기에 표시됩니다.",
            Locale::De => "In dieser Sitzung gelesene oder bearbeitete Dateien erscheinen hier.",
            Locale::Es => "Los archivos leídos o editados en esta sesión aparecerán aquí.",
            Locale::Fr => "Les fichiers lus ou modifiés dans cette session apparaîtront ici.",
            Locale::PtBr => "Os arquivos lidos ou editados nesta sessão aparecerão aqui.",
        },
        TextKey::NoFileChangesAhead => match locale {
            Locale::En => "No file changes ahead of base branch",
            Locale::ZhCn => "相对基线分支暂无文件变更",
            Locale::ZhTw => "相對於基準分支尚無檔案變更",
            Locale::Ja => "ベースブランチからの変更はありません",
            Locale::Ko => "기준 브랜치 대비 파일 변경 없음",
            Locale::De => "Keine Änderungen gegenüber dem Basisbranch",
            Locale::Es => "Sin cambios respecto a la rama base",
            Locale::Fr => "Aucune modification par rapport à la branche de base",
            Locale::PtBr => "Nenhuma alteração em relação à branch base",
        },
        TextKey::LoadingDiff => match locale {
            Locale::En => "Loading diff…",
            Locale::ZhCn => "正在加载变更…",
            Locale::ZhTw => "正在載入變更…",
            Locale::Ja => "差分を読み込み中…",
            Locale::Ko => "변경 사항 로딩 중…",
            Locale::De => "Diff wird geladen…",
            Locale::Es => "Cargando diff…",
            Locale::Fr => "Chargement du diff…",
            Locale::PtBr => "Carregando diff…",
        },
        TextKey::DiffPending => match locale {
            Locale::En => "Diff pending",
            Locale::ZhCn => "待刷新变更",
            Locale::ZhTw => "待重新整理變更",
            Locale::Ja => "差分未取得",
            Locale::Ko => "차이 대기 중",
            Locale::De => "Diff ausstehend",
            Locale::Es => "Diff pendiente",
            Locale::Fr => "Diff en attente",
            Locale::PtBr => "Diff pendente",
        },
        TextKey::Refresh => match locale {
            Locale::En => "Refresh",
            Locale::ZhCn => "刷新",
            Locale::ZhTw => "重新整理",
            Locale::Ja => "更新",
            Locale::Ko => "새로고침",
            Locale::De => "Aktualisieren",
            Locale::Es => "Actualizar",
            Locale::Fr => "Actualiser",
            Locale::PtBr => "Atualizar",
        },
        TextKey::SquashIntoOneCommit => match locale {
            Locale::En => "Squash into one commit",
            Locale::ZhCn => "压缩为单次提交 (Squash)",
            Locale::ZhTw => "壓縮為單次提交 (Squash)",
            Locale::Ja => "1コミットに Squash",
            Locale::Ko => "하나의 커밋으로 Squash",
            Locale::De => "Zu einem Commit squashen",
            Locale::Es => "Squash en un solo commit",
            Locale::Fr => "Squasher en un seul commit",
            Locale::PtBr => "Squash em um único commit",
        },
        TextKey::CreateMergeCommit => match locale {
            Locale::En => "Create merge commit",
            Locale::ZhCn => "保留合并提交 (Merge)",
            Locale::ZhTw => "保留合併提交 (Merge)",
            Locale::Ja => "マージコミットを作成",
            Locale::Ko => "병합 커밋 생성",
            Locale::De => "Merge-Commit erstellen",
            Locale::Es => "Crear commit de fusión",
            Locale::Fr => "Créer un commit de fusion",
            Locale::PtBr => "Criar commit de merge",
        },
        TextKey::AutoCommitDirtyWorktree => match locale {
            Locale::En => "Auto-commit dirty worktree",
            Locale::ZhCn => "合并前自动提交 Worktree 改动",
            Locale::ZhTw => "合併前自動提交 Worktree 變更",
            Locale::Ja => "未コミット変更を自動コミット",
            Locale::Ko => "변경 사항 자동 커밋",
            Locale::De => "Änderungen im Worktree automatisch committen",
            Locale::Es => "Confirmar automáticamente el worktree sucio",
            Locale::Fr => "Valider automatiquement le worktree modifié",
            Locale::PtBr => "Commitar automaticamente o worktree sujo",
        },
        TextKey::CleanUpAfterMerge => match locale {
            Locale::En => "Clean up worktree after merge",
            Locale::ZhCn => "合并成功后自动清理 Worktree",
            Locale::ZhTw => "合併成功後自動清理 Worktree",
            Locale::Ja => "マージ後に Worktree を削除",
            Locale::Ko => "병합 후 Worktree 정리",
            Locale::De => "Worktree nach dem Merge aufräumen",
            Locale::Es => "Limpiar el worktree tras la fusión",
            Locale::Fr => "Nettoyer le worktree après la fusion",
            Locale::PtBr => "Limpar o worktree após o merge",
        },
        TextKey::CommitMessage => match locale {
            Locale::En => "Commit message",
            Locale::ZhCn => "提交说明",
            Locale::ZhTw => "提交訊息",
            Locale::Ja => "コミットメッセージ",
            Locale::Ko => "커밋 메시지",
            Locale::De => "Commit-Nachricht",
            Locale::Es => "Mensaje del commit",
            Locale::Fr => "Message de commit",
            Locale::PtBr => "Mensagem do commit",
        },
        TextKey::MergeToBasePrefix => match locale {
            Locale::En => "Merge to",
            Locale::ZhCn => "合并到",
            Locale::ZhTw => "合併到",
            Locale::Ja => "マージ先:",
            Locale::Ko => "병합 대상:",
            Locale::De => "Mergen nach",
            Locale::Es => "Fusionar en",
            Locale::Fr => "Fusionner dans",
            Locale::PtBr => "Mesclar em",
        },
        TextKey::ConfirmMergePrefix => match locale {
            Locale::En => "Confirm merge",
            Locale::ZhCn => "确认合并",
            Locale::ZhTw => "確認合併",
            Locale::Ja => "マージを確定",
            Locale::Ko => "병합 확인",
            Locale::De => "Merge bestätigen",
            Locale::Es => "Confirmar fusión",
            Locale::Fr => "Confirmer la fusion",
            Locale::PtBr => "Confirmar merge",
        },
        TextKey::CopyGitCommand => match locale {
            Locale::En => "Copy git command",
            Locale::ZhCn => "复制 Git 命令",
            Locale::ZhTw => "複製 Git 指令",
            Locale::Ja => "Git コマンドをコピー",
            Locale::Ko => "Git 명령 복사",
            Locale::De => "git-Befehl kopieren",
            Locale::Es => "Copiar comando git",
            Locale::Fr => "Copier la commande git",
            Locale::PtBr => "Copiar comando git",
        },
        TextKey::SwitchMergeStrategy => match locale {
            Locale::En => "Switch merge strategy",
            Locale::ZhCn => "切换合并策略",
            Locale::ZhTw => "切換合併策略",
            Locale::Ja => "マージ戦略を切り替え",
            Locale::Ko => "병합 전략 전환",
            Locale::De => "Merge-Strategie wechseln",
            Locale::Es => "Cambiar estrategia de fusión",
            Locale::Fr => "Changer de stratégie de fusion",
            Locale::PtBr => "Trocar estratégia de merge",
        },
        TextKey::TouchRead => match locale {
            Locale::En => "Read",
            Locale::ZhCn => "读取",
            Locale::ZhTw => "讀取",
            Locale::Ja => "参照",
            Locale::Ko => "읽기",
            Locale::De => "Lesen",
            Locale::Es => "Leer",
            Locale::Fr => "Lecture",
            Locale::PtBr => "Ler",
        },
        TextKey::TouchEdit => match locale {
            Locale::En => "Edit",
            Locale::ZhCn => "编辑",
            Locale::ZhTw => "編輯",
            Locale::Ja => "編集",
            Locale::Ko => "편집",
            Locale::De => "Bearbeiten",
            Locale::Es => "Editar",
            Locale::Fr => "Édition",
            Locale::PtBr => "Editar",
        },
        TextKey::TouchWrite => match locale {
            Locale::En => "Write",
            Locale::ZhCn => "写入",
            Locale::ZhTw => "寫入",
            Locale::Ja => "書き込み",
            Locale::Ko => "쓰기",
            Locale::De => "Schreiben",
            Locale::Es => "Escribir",
            Locale::Fr => "Écriture",
            Locale::PtBr => "Escrever",
        },
        TextKey::TouchSearch => match locale {
            Locale::En => "Search",
            Locale::ZhCn => "搜索",
            Locale::ZhTw => "搜尋",
            Locale::Ja => "検索",
            Locale::Ko => "검색",
            Locale::De => "Suchen",
            Locale::Es => "Buscar",
            Locale::Fr => "Recherche",
            Locale::PtBr => "Buscar",
        },
        TextKey::TouchRun => match locale {
            Locale::En => "Run",
            Locale::ZhCn => "运行",
            Locale::ZhTw => "執行",
            Locale::Ja => "実行",
            Locale::Ko => "실행",
            Locale::De => "Ausführen",
            Locale::Es => "Ejecutar",
            Locale::Fr => "Exécution",
            Locale::PtBr => "Executar",
        },
        TextKey::TouchTool => match locale {
            Locale::En => "Tool",
            Locale::ZhCn => "工具",
            Locale::ZhTw => "工具",
            Locale::Ja => "ツール",
            Locale::Ko => "도구",
            Locale::De => "Tool",
            Locale::Es => "Herramienta",
            Locale::Fr => "Outil",
            Locale::PtBr => "Ferramenta",
        },
        TextKey::SearchPlaceholder => match locale {
            Locale::En => "Search chats, files, commands or settings...",
            Locale::ZhCn => "搜索会话、文件、命令或设置…",
            Locale::ZhTw => "搜尋對話、檔案、命令或設定…",
            Locale::Ja => "会話・ファイル・コマンド・設定を検索…",
            Locale::Ko => "대화, 파일, 명령 또는 설정 검색…",
            Locale::De => "Chats, Dateien, Befehle oder Einstellungen suchen…",
            Locale::Es => "Buscar chats, archivos, comandos o ajustes…",
            Locale::Fr => "Rechercher chats, fichiers, commandes ou paramètres…",
            Locale::PtBr => "Buscar chats, arquivos, comandos ou ajustes…",
        },
        TextKey::CommandsSection => match locale {
            Locale::En => "Commands",
            Locale::ZhCn => "命令",
            Locale::ZhTw => "命令",
            Locale::Ja => "コマンド",
            Locale::Ko => "명령어",
            Locale::De => "Befehle",
            Locale::Es => "Comandos",
            Locale::Fr => "Commandes",
            Locale::PtBr => "Comandos",
        },
        TextKey::FilesSection => match locale {
            Locale::En => "Files",
            Locale::ZhCn => "文件",
            Locale::ZhTw => "檔案",
            Locale::Ja => "ファイル",
            Locale::Ko => "파일",
            Locale::De => "Dateien",
            Locale::Es => "Archivos",
            Locale::Fr => "Fichiers",
            Locale::PtBr => "Arquivos",
        },
        TextKey::ConversationsSection => match locale {
            Locale::En => "Conversations",
            Locale::ZhCn => "会话",
            Locale::ZhTw => "對話",
            Locale::Ja => "会話一覧",
            Locale::Ko => "대화",
            Locale::De => "Unterhaltungen",
            Locale::Es => "Conversaciones",
            Locale::Fr => "Conversations",
            Locale::PtBr => "Conversas",
        },
        TextKey::NoMatchingResults => match locale {
            Locale::En => "No matching conversations or commands",
            Locale::ZhCn => "没有匹配的会话或命令",
            Locale::ZhTw => "沒有符合的對話或命令",
            Locale::Ja => "一致する結果がありません",
            Locale::Ko => "일치하는 대화나 명령이 없습니다",
            Locale::De => "Keine passenden Unterhaltungen oder Befehle",
            Locale::Es => "Sin conversaciones ni comandos coincidentes",
            Locale::Fr => "Aucune conversation ni commande correspondante",
            Locale::PtBr => "Nenhuma conversa ou comando encontrado",
        },
        TextKey::CmdNewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
            Locale::De => "Neuer Chat",
            Locale::Es => "Nuevo chat",
            Locale::Fr => "Nouveau chat",
            Locale::PtBr => "Novo chat",
        },
        TextKey::CmdNewWorktree => match locale {
            Locale::En => "New isolated Worktree session",
            Locale::ZhCn => "新建隔离 Git Worktree 会话",
            Locale::ZhTw => "新增隔離 Git Worktree 工作階段",
            Locale::Ja => "新規 Worktree 分離セッション",
            Locale::Ko => "새 격리 Worktree 세션",
            Locale::De => "Neue isolierte Worktree-Sitzung",
            Locale::Es => "Nueva sesión Worktree aislada",
            Locale::Fr => "Nouvelle session Worktree isolée",
            Locale::PtBr => "Nova sessão Worktree isolada",
        },
        TextKey::CmdToggleSidebar => match locale {
            Locale::En => "Toggle left sidebar",
            Locale::ZhCn => "展开 / 收起左侧边栏",
            Locale::ZhTw => "展開 / 收合左側邊欄",
            Locale::Ja => "左サイドバーを切替",
            Locale::Ko => "왼쪽 사이드바 전환",
            Locale::De => "Linke Seitenleiste umschalten",
            Locale::Es => "Alternar la barra lateral izquierda",
            Locale::Fr => "Afficher/masquer la barre latérale gauche",
            Locale::PtBr => "Alternar a barra lateral esquerda",
        },
        TextKey::CmdToggleDrawer => match locale {
            Locale::En => "Toggle Worktree & Files drawer",
            Locale::ZhCn => "展开 / 收起 Worktree 与文件抽屉",
            Locale::ZhTw => "展開 / 收合 Worktree 與檔案抽屜",
            Locale::Ja => "Worktree・ファイルドロワー切替",
            Locale::Ko => "Worktree 및 파일 서랍 전환",
            Locale::De => "Worktree- & Dateien-Leiste umschalten",
            Locale::Es => "Alternar panel Worktree y archivos",
            Locale::Fr => "Afficher/masquer le panneau Worktree et fichiers",
            Locale::PtBr => "Alternar painel Worktree e arquivos",
        },
        TextKey::CmdCompact => match locale {
            Locale::En => "Compact conversation context",
            Locale::ZhCn => "压缩当前对话上下文",
            Locale::ZhTw => "壓縮目前對話上下文",
            Locale::Ja => "会話コンテキストを圧縮",
            Locale::Ko => "대화 컨텍스트 압축",
            Locale::De => "Kontext der Unterhaltung komprimieren",
            Locale::Es => "Compactar el contexto de la conversación",
            Locale::Fr => "Compacter le contexte de la conversation",
            Locale::PtBr => "Compactar o contexto da conversa",
        },
        TextKey::CmdExportMarkdown => match locale {
            Locale::En => "Export conversation as Markdown",
            Locale::ZhCn => "导出并复制当前对话为 Markdown",
            Locale::ZhTw => "匯出並複製目前對話為 Markdown",
            Locale::Ja => "会話を Markdown としてコピー",
            Locale::Ko => "대화를 Markdown으로 내보내기",
            Locale::De => "Unterhaltung als Markdown exportieren",
            Locale::Es => "Exportar la conversación como Markdown",
            Locale::Fr => "Exporter la conversation en Markdown",
            Locale::PtBr => "Exportar a conversa como Markdown",
        },
        TextKey::CmdToggleTheme => match locale {
            Locale::En => "Toggle Dark / Light theme",
            Locale::ZhCn => "切换深色 / 浅色主题",
            Locale::ZhTw => "切換深色 / 淺色主題",
            Locale::Ja => "ダーク / ライトテーマを切替",
            Locale::Ko => "다크 / 라이트 테마 전환",
            Locale::De => "Dunkles / Helles Design wechseln",
            Locale::Es => "Alternar tema oscuro / claro",
            Locale::Fr => "Basculer thème sombre / clair",
            Locale::PtBr => "Alternar tema escuro / claro",
        },
        TextKey::CmdOpenSettings => match locale {
            Locale::En => "Open Settings",
            Locale::ZhCn => "打开设置",
            Locale::ZhTw => "開啟設定",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
            Locale::De => "Einstellungen öffnen",
            Locale::Es => "Abrir Ajustes",
            Locale::Fr => "Ouvrir les paramètres",
            Locale::PtBr => "Abrir Configurações",
        },
        TextKey::WelcomeConfigureProvider => match locale {
            Locale::En => "Welcome to Quench — configure a provider",
            Locale::ZhCn => "欢迎使用 Quench — 请先配置模型接口",
            Locale::ZhTw => "歡迎使用 Quench — 請先設定模型介面",
            Locale::Ja => "Quench へようこそ — プロバイダーを設定",
            Locale::Ko => "Quench 시작 — 공급자를 설정하세요",
            Locale::De => "Willkommen bei Quench — Provider einrichten",
            Locale::Es => "Bienvenido a Quench — configura un proveedor",
            Locale::Fr => "Bienvenue dans Quench — configurez un fournisseur",
            Locale::PtBr => "Bem-vindo ao Quench — configure um provedor",
        },
        TextKey::ProviderSetupDetails => match locale {
            Locale::En => "Connection details",
            Locale::ZhCn => "连接信息",
            Locale::ZhTw => "連線資訊",
            Locale::Ja => "接続情報",
            Locale::Ko => "연결 정보",
            Locale::De => "Verbindungsdaten",
            Locale::Es => "Datos de conexión",
            Locale::Fr => "Informations de connexion",
            Locale::PtBr => "Dados da conexão",
        },
        TextKey::ProviderSetupSave => match locale {
            Locale::En => "Save and use model",
            Locale::ZhCn => "保存并使用模型",
            Locale::ZhTw => "儲存並使用模型",
            Locale::Ja => "保存してモデルを使う",
            Locale::Ko => "저장하고 모델 사용",
            Locale::De => "Speichern und Modell verwenden",
            Locale::Es => "Guardar y usar el modelo",
            Locale::Fr => "Enregistrer et utiliser le modèle",
            Locale::PtBr => "Salvar e usar o modelo",
        },
        TextKey::ProviderSetupHelp => match locale {
            Locale::En => {
                "Testing uses these fields without saving them. Local endpoints may not need an API key."
            }
            Locale::ZhCn => "测试连接不会保存设置。本地接口不一定需要 API 密钥。",
            Locale::ZhTw => "測試連線不會儲存設定。本機端點不一定需要 API 金鑰。",
            Locale::Ja => {
                "接続テストでは設定を保存しません。ローカルでは API キーが不要な場合があります。"
            }
            Locale::Ko => {
                "연결 테스트는 설정을 저장하지 않습니다. 로컬은 API 키가 필요 없을 수 있습니다."
            }
            Locale::De => {
                "Der Test speichert nichts. Lokale Endpunkte brauchen eventuell keinen API-Schlüssel."
            }
            Locale::Es => {
                "La prueba no guarda los cambios. Las conexiones locales pueden no requerir clave API."
            }
            Locale::Fr => {
                "Le test ne sauvegarde rien. Une connexion locale peut ne pas demander de clé API."
            }
            Locale::PtBr => {
                "O teste não salva alterações. Conexões locais podem não precisar de chave de API."
            }
        },
        TextKey::TabProviders => match locale {
            Locale::En => "Providers",
            Locale::ZhCn => "模型接口",
            Locale::ZhTw => "模型介面",
            Locale::Ja => "プロバイダー",
            Locale::Ko => "공급자",
            Locale::De => "Provider",
            Locale::Es => "Proveedores",
            Locale::Fr => "Fournisseurs",
            Locale::PtBr => "Provedores",
        },
        TextKey::TabAppearance => match locale {
            Locale::En => "Appearance",
            Locale::ZhCn => "外观",
            Locale::ZhTw => "外觀",
            Locale::Ja => "外観",
            Locale::Ko => "모양",
            Locale::De => "Erscheinungsbild",
            Locale::Es => "Apariencia",
            Locale::Fr => "Apparence",
            Locale::PtBr => "Aparência",
        },
        TextKey::TabEditor => match locale {
            Locale::En => "Editor",
            Locale::ZhCn => "编辑器",
            Locale::ZhTw => "編輯器",
            Locale::Ja => "エディタ",
            Locale::Ko => "에디터",
            Locale::De => "Editor",
            Locale::Es => "Editor",
            Locale::Fr => "Éditeur",
            Locale::PtBr => "Editor",
        },
        TextKey::TabShortcuts => match locale {
            Locale::En => "Shortcuts",
            Locale::ZhCn => "快捷键",
            Locale::ZhTw => "快捷鍵",
            Locale::Ja => "ショートカット",
            Locale::Ko => "단축키",
            Locale::De => "Tastenkürzel",
            Locale::Es => "Atajos",
            Locale::Fr => "Raccourcis",
            Locale::PtBr => "Atalhos",
        },
        TextKey::SavedProfiles => match locale {
            Locale::En => "Saved profiles",
            Locale::ZhCn => "已保存配置",
            Locale::ZhTw => "已儲存設定",
            Locale::Ja => "保存済みプロファイル",
            Locale::Ko => "저장된 프로필",
            Locale::De => "Gespeicherte Profile",
            Locale::Es => "Perfiles guardados",
            Locale::Fr => "Profils enregistrés",
            Locale::PtBr => "Perfis salvos",
        },
        TextKey::DisplayName => match locale {
            Locale::En => "Display name",
            Locale::ZhCn => "名称",
            Locale::ZhTw => "名稱",
            Locale::Ja => "表示名",
            Locale::Ko => "표시 이름",
            Locale::De => "Anzeigename",
            Locale::Es => "Nombre visible",
            Locale::Fr => "Nom affiché",
            Locale::PtBr => "Nome de exibição",
        },
        TextKey::ModelLabel => match locale {
            Locale::En => "Model",
            Locale::ZhCn => "模型 ID",
            Locale::ZhTw => "模型 ID",
            Locale::Ja => "モデル",
            Locale::Ko => "모델",
            Locale::De => "Modell",
            Locale::Es => "Modelo",
            Locale::Fr => "Modèle",
            Locale::PtBr => "Modelo",
        },
        TextKey::ApiBaseUrlLabel => match locale {
            Locale::En => "API base URL",
            Locale::ZhCn => "接口地址 (Base URL)",
            Locale::ZhTw => "服務位址 (Base URL)",
            Locale::Ja => "API ベース URL",
            Locale::Ko => "API 기본 URL",
            Locale::De => "API-Basis-URL",
            Locale::Es => "URL base de la API",
            Locale::Fr => "URL de base de l’API",
            Locale::PtBr => "URL base da API",
        },
        TextKey::ApiKeyLabel => match locale {
            Locale::En => "API key",
            Locale::ZhCn => "API 密钥",
            Locale::ZhTw => "API 金鑰",
            Locale::Ja => "API キー",
            Locale::Ko => "API 키",
            Locale::De => "API-Schlüssel",
            Locale::Es => "Clave de API",
            Locale::Fr => "Clé API",
            Locale::PtBr => "Chave de API",
        },
        TextKey::TestConnection => match locale {
            Locale::En => "Test Connection",
            Locale::ZhCn => "测试连接",
            Locale::ZhTw => "測試連線",
            Locale::Ja => "接続テスト",
            Locale::Ko => "연결 테스트",
            Locale::De => "Verbindung testen",
            Locale::Es => "Probar conexión",
            Locale::Fr => "Tester la connexion",
            Locale::PtBr => "Testar conexão",
        },
        TextKey::TestingConnection => match locale {
            Locale::En => "Testing connection…",
            Locale::ZhCn => "正在测试连通性…",
            Locale::ZhTw => "正在測試連線…",
            Locale::Ja => "接続テスト中…",
            Locale::Ko => "연결 테스트 중…",
            Locale::De => "Verbindung wird getestet…",
            Locale::Es => "Probando conexión…",
            Locale::Fr => "Test de la connexion…",
            Locale::PtBr => "Testando conexão…",
        },
        TextKey::MaxStepsLabel => match locale {
            Locale::En => "Max steps",
            Locale::ZhCn => "最大步数",
            Locale::ZhTw => "最大步數",
            Locale::Ja => "最大ステップ",
            Locale::Ko => "최대 스텝",
            Locale::De => "Max. Schritte",
            Locale::Es => "Pasos máximos",
            Locale::Fr => "Étapes max.",
            Locale::PtBr => "Passos máximos",
        },
        TextKey::ContextWindowLabel => match locale {
            Locale::En => "Context window",
            Locale::ZhCn => "上下文窗口",
            Locale::ZhTw => "上下文視窗",
            Locale::Ja => "コンテキスト長",
            Locale::Ko => "컨텍스트 크기",
            Locale::De => "Kontextfenster",
            Locale::Es => "Ventana de contexto",
            Locale::Fr => "Fenêtre de contexte",
            Locale::PtBr => "Janela de contexto",
        },
        TextKey::McpServersLabel => match locale {
            Locale::En => "MCP servers (JSON)",
            Locale::ZhCn => "MCP 服务器（JSON）",
            Locale::ZhTw => "MCP 伺服器（JSON）",
            Locale::Ja => "MCP サーバー（JSON）",
            Locale::Ko => "MCP 서버 (JSON)",
            Locale::De => "MCP-Server (JSON)",
            Locale::Es => "Servidores MCP (JSON)",
            Locale::Fr => "Serveurs MCP (JSON)",
            Locale::PtBr => "Servidores MCP (JSON)",
        },
        TextKey::Delete => match locale {
            Locale::En => "Delete",
            Locale::ZhCn => "删除",
            Locale::ZhTw => "刪除",
            Locale::Ja => "削除",
            Locale::Ko => "삭제",
            Locale::De => "Löschen",
            Locale::Es => "Eliminar",
            Locale::Fr => "Supprimer",
            Locale::PtBr => "Excluir",
        },
        TextKey::UseThisProfile => match locale {
            Locale::En => "Use this profile",
            Locale::ZhCn => "设为当前使用",
            Locale::ZhTw => "設為目前使用",
            Locale::Ja => "この設定を使用",
            Locale::Ko => "이 프로필 사용",
            Locale::De => "Dieses Profil verwenden",
            Locale::Es => "Usar este perfil",
            Locale::Fr => "Utiliser ce profil",
            Locale::PtBr => "Usar este perfil",
        },
        TextKey::SaveAndApply => match locale {
            Locale::En => "Save & Apply",
            Locale::ZhCn => "保存并应用",
            Locale::ZhTw => "儲存並套用",
            Locale::Ja => "保存して適用",
            Locale::Ko => "저장 및 적용",
            Locale::De => "Speichern & anwenden",
            Locale::Es => "Guardar y aplicar",
            Locale::Fr => "Enregistrer et appliquer",
            Locale::PtBr => "Salvar e aplicar",
        },
        TextKey::LanguageSection => match locale {
            Locale::En => "Language",
            Locale::ZhCn => "界面语言",
            Locale::ZhTw => "介面語言",
            Locale::Ja => "表示言語",
            Locale::Ko => "언어",
            Locale::De => "Sprache",
            Locale::Es => "Idioma",
            Locale::Fr => "Langue",
            Locale::PtBr => "Idioma",
        },
        TextKey::FollowSystem => match locale {
            Locale::En => "Auto (System)",
            Locale::ZhCn => "跟随系统",
            Locale::ZhTw => "跟隨系統",
            Locale::Ja => "システムに従う",
            Locale::Ko => "시스템 설정 따름",
            Locale::De => "Auto (System)",
            Locale::Es => "Auto (sistema)",
            Locale::Fr => "Auto (système)",
            Locale::PtBr => "Auto (sistema)",
        },
        TextKey::ThemePaletteSection => match locale {
            Locale::En => "Theme palette",
            Locale::ZhCn => "主题配色",
            Locale::ZhTw => "主題配色",
            Locale::Ja => "カラーテーマ",
            Locale::Ko => "테마 팔레트",
            Locale::De => "Farbpalette",
            Locale::Es => "Paleta del tema",
            Locale::Fr => "Palette du thème",
            Locale::PtBr => "Paleta do tema",
        },
        TextKey::WarmDarkName => match locale {
            Locale::En => "Warm Dark",
            Locale::ZhCn => "暖炭黑",
            Locale::ZhTw => "暖炭黑",
            Locale::Ja => "ウォームダーク",
            Locale::Ko => "웜 다크",
            Locale::De => "Warm Dark",
            Locale::Es => "Warm Dark",
            Locale::Fr => "Warm Dark",
            Locale::PtBr => "Warm Dark",
        },
        TextKey::WarmLightName => match locale {
            Locale::En => "Warm Light",
            Locale::ZhCn => "暖米白",
            Locale::ZhTw => "暖米白",
            Locale::Ja => "ウォームライト",
            Locale::Ko => "웜 라이트",
            Locale::De => "Warm Light",
            Locale::Es => "Warm Light",
            Locale::Fr => "Warm Light",
            Locale::PtBr => "Warm Light",
        },
        TextKey::TemperedSteelDarkName => match locale {
            Locale::En => "Tempered Steel Dark",
            Locale::ZhCn => "淬钢深色",
            Locale::ZhTw => "淬鋼深色",
            Locale::Ja => "テンパードスチール (ダーク)",
            Locale::Ko => "템퍼드 스틸 다크",
            Locale::De => "Tempered Steel Dunkel",
            Locale::Es => "Acero Templado Oscuro",
            Locale::Fr => "Acier Trempé Sombre",
            Locale::PtBr => "Aço Temperado Escuro",
        },
        TextKey::TemperedSteelLightName => match locale {
            Locale::En => "Tempered Steel Light",
            Locale::ZhCn => "淬钢浅色",
            Locale::ZhTw => "淬鋼淺色",
            Locale::Ja => "テンパードスチール (ライト)",
            Locale::Ko => "템퍼드 스틸 라이트",
            Locale::De => "Tempered Steel Hell",
            Locale::Es => "Acero Templado Claro",
            Locale::Fr => "Acier Trempé Clair",
            Locale::PtBr => "Aço Temperado Claro",
        },
        TextKey::PureBlackName => match locale {
            Locale::En => "Pure Black",
            Locale::ZhCn => "纯黑",
            Locale::ZhTw => "純黑",
            Locale::Ja => "ピュアブラック",
            Locale::Ko => "퓨어 블랙",
            Locale::De => "Reines Schwarz",
            Locale::Es => "Negro puro",
            Locale::Fr => "Noir pur",
            Locale::PtBr => "Preto puro",
        },
        TextKey::LoadingConversation => match locale {
            Locale::En => "Loading conversation…",
            Locale::ZhCn => "正在载入会话…",
            Locale::ZhTw => "正在載入對話…",
            Locale::Ja => "会話を読み込み中…",
            Locale::Ko => "대화 불러오는 중…",
            Locale::De => "Unterhaltung wird geladen…",
            Locale::Es => "Cargando conversación…",
            Locale::Fr => "Chargement de la conversation…",
            Locale::PtBr => "Carregando conversa…",
        },
        TextKey::PureWhiteName => match locale {
            Locale::En => "Pure White",
            Locale::ZhCn => "纯白",
            Locale::ZhTw => "純白",
            Locale::Ja => "ピュアホワイト",
            Locale::Ko => "퓨어 화이트",
            Locale::De => "Reines Weiß",
            Locale::Es => "Blanco puro",
            Locale::Fr => "Blanc pur",
            Locale::PtBr => "Branco puro",
        },
        TextKey::ActiveBadge => match locale {
            Locale::En => "Active",
            Locale::ZhCn => "使用中",
            Locale::ZhTw => "使用中",
            Locale::Ja => "適用中",
            Locale::Ko => "사용 중",
            Locale::De => "Aktiv",
            Locale::Es => "Activo",
            Locale::Fr => "Actif",
            Locale::PtBr => "Ativo",
        },
        TextKey::FontSizeSection => match locale {
            Locale::En => "Reading text size",
            Locale::ZhCn => "阅读字号",
            Locale::ZhTw => "閱讀字號",
            Locale::Ja => "文字サイズ",
            Locale::Ko => "글자 크기",
            Locale::De => "Textgröße beim Lesen",
            Locale::Es => "Tamaño del texto de lectura",
            Locale::Fr => "Taille du texte de lecture",
            Locale::PtBr => "Tamanho do texto de leitura",
        },
        TextKey::FontCompact => match locale {
            Locale::En => "Compact",
            Locale::ZhCn => "紧凑",
            Locale::ZhTw => "緊湊",
            Locale::Ja => "コンパクト",
            Locale::Ko => "작게",
            Locale::De => "Kompakt",
            Locale::Es => "Compacto",
            Locale::Fr => "Compact",
            Locale::PtBr => "Compacto",
        },
        TextKey::FontDefault => match locale {
            Locale::En => "Default",
            Locale::ZhCn => "标准",
            Locale::ZhTw => "標準",
            Locale::Ja => "標準",
            Locale::Ko => "기본",
            Locale::De => "Standard",
            Locale::Es => "Predeterminado",
            Locale::Fr => "Par défaut",
            Locale::PtBr => "Padrão",
        },
        TextKey::FontComfortable => match locale {
            Locale::En => "Comfortable",
            Locale::ZhCn => "舒适",
            Locale::ZhTw => "舒適",
            Locale::Ja => "大きめ",
            Locale::Ko => "크게",
            Locale::De => "Komfortabel",
            Locale::Es => "Cómodo",
            Locale::Fr => "Confortable",
            Locale::PtBr => "Confortável",
        },
        TextKey::EditorTitle => match locale {
            Locale::En => "External editor",
            Locale::ZhCn => "外部编辑器联动",
            Locale::ZhTw => "外部編輯器連動",
            Locale::Ja => "外部エディタ設定",
            Locale::Ko => "외부 에디터",
            Locale::De => "Externer Editor",
            Locale::Es => "Editor externo",
            Locale::Fr => "Éditeur externe",
            Locale::PtBr => "Editor externo",
        },
        TextKey::EditorCommandLabel => match locale {
            Locale::En => "Editor command template",
            Locale::ZhCn => "编辑器启动命令",
            Locale::ZhTw => "編輯器啟動指令",
            Locale::Ja => "起動コマンドテンプレート",
            Locale::Ko => "에디터 실행 명령",
            Locale::De => "Editor-Befehl (Vorlage)",
            Locale::Es => "Plantilla del comando del editor",
            Locale::Fr => "Modèle de commande de l'éditeur",
            Locale::PtBr => "Modelo do comando do editor",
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
            Locale::De => {
                "Leer lassen für VS Code (`code -g <file>:<line>`). Unterstützt die Platzhalter `{path}` / `{line}`."
            }
            Locale::Es => {
                "Déjalo vacío para usar VS Code (`code -g <file>:<line>`). Admite los marcadores `{path}` y `{line}`."
            }
            Locale::Fr => {
                "Laisser vide pour utiliser VS Code (`code -g <file>:<line>`). Gère les jetons `{path}` et `{line}`."
            }
            Locale::PtBr => {
                "Deixe vazio para usar o VS Code (`code -g <file>:<line>`). Aceita os marcadores `{path}` e `{line}`."
            }
        },
        TextKey::SaveEditor => match locale {
            Locale::En => "Save editor",
            Locale::ZhCn => "保存设置",
            Locale::ZhTw => "儲存設定",
            Locale::Ja => "保存",
            Locale::Ko => "저장",
            Locale::De => "Editor speichern",
            Locale::Es => "Guardar editor",
            Locale::Fr => "Enregistrer l'éditeur",
            Locale::PtBr => "Salvar editor",
        },
        TextKey::ShortcutsTitle => match locale {
            Locale::En => "Keyboard shortcuts & composer triggers",
            Locale::ZhCn => "快捷键与输入框触发器",
            Locale::ZhTw => "快捷鍵與輸入框觸發器",
            Locale::Ja => "ショートカットと入力トリガー",
            Locale::Ko => "단축키 및 입력 트리거",
            Locale::De => "Tastenkürzel & Eingabe-Trigger",
            Locale::Es => "Atajos de teclado y disparadores del compositor",
            Locale::Fr => "Raccourcis clavier et déclencheurs du composeur",
            Locale::PtBr => "Atalhos de teclado e gatilhos do compositor",
        },
        TextKey::ShortcutSend => match locale {
            Locale::En => "Send or queue message",
            Locale::ZhCn => "发送消息（运行中自动入队）",
            Locale::ZhTw => "傳送訊息（執行中自動排隊）",
            Locale::Ja => "送信 / 実行中はキュー追加",
            Locale::Ko => "전송 / 실행 중 대기열 추가",
            Locale::De => "Nachricht senden oder einreihen",
            Locale::Es => "Enviar o encolar mensaje",
            Locale::Fr => "Envoyer ou mettre en file le message",
            Locale::PtBr => "Enviar ou enfileirar mensagem",
        },
        TextKey::ShortcutNewline => match locale {
            Locale::En => "Insert newline",
            Locale::ZhCn => "换行",
            Locale::ZhTw => "換行",
            Locale::Ja => "改行",
            Locale::Ko => "줄바꿈",
            Locale::De => "Zeilenumbruch einfügen",
            Locale::Es => "Insertar salto de línea",
            Locale::Fr => "Insérer un saut de ligne",
            Locale::PtBr => "Inserir nova linha",
        },
        TextKey::ShortcutSearch => match locale {
            Locale::En => "Search & Command Palette",
            Locale::ZhCn => "全局搜索与命令面板",
            Locale::ZhTw => "全域搜尋與命令面板",
            Locale::Ja => "検索・コマンドパレット",
            Locale::Ko => "검색 및 명령 팔레트",
            Locale::De => "Suche & Befehlspalette",
            Locale::Es => "Búsqueda y paleta de comandos",
            Locale::Fr => "Recherche et palette de commandes",
            Locale::PtBr => "Busca e paleta de comandos",
        },
        TextKey::ShortcutNewChat => match locale {
            Locale::En => "New chat",
            Locale::ZhCn => "新建对话",
            Locale::ZhTw => "新增對話",
            Locale::Ja => "新しいチャット",
            Locale::Ko => "새 채팅",
            Locale::De => "Neuer Chat",
            Locale::Es => "Nuevo chat",
            Locale::Fr => "Nouveau chat",
            Locale::PtBr => "Novo chat",
        },
        TextKey::ShortcutSidebar => match locale {
            Locale::En => "Toggle sidebar",
            Locale::ZhCn => "切换侧边栏",
            Locale::ZhTw => "切換側邊欄",
            Locale::Ja => "サイドバー切替",
            Locale::Ko => "사이드바 전환",
            Locale::De => "Seitenleiste umschalten",
            Locale::Es => "Alternar barra lateral",
            Locale::Fr => "Afficher/masquer la barre latérale",
            Locale::PtBr => "Alternar barra lateral",
        },
        TextKey::ShortcutSettings => match locale {
            Locale::En => "Open Settings",
            Locale::ZhCn => "打开设置",
            Locale::ZhTw => "開啟設定",
            Locale::Ja => "設定を開く",
            Locale::Ko => "설정 열기",
            Locale::De => "Einstellungen öffnen",
            Locale::Es => "Abrir Ajustes",
            Locale::Fr => "Ouvrir les paramètres",
            Locale::PtBr => "Abrir Configurações",
        },
        TextKey::ShortcutStop => match locale {
            Locale::En => "Stop active turn / Dismiss modal",
            Locale::ZhCn => "停止当前轮次 / 关闭弹窗",
            Locale::ZhTw => "停止目前輪次 / 關閉彈窗",
            Locale::Ja => "実行停止 / モーダルを閉じる",
            Locale::Ko => "실행 중지 / 창 닫기",
            Locale::De => "Aktiven Turn stoppen / Dialog schließen",
            Locale::Es => "Detener el turno activo / cerrar el diálogo",
            Locale::Fr => "Arrêter le tour actif / fermer le dialogue",
            Locale::PtBr => "Parar o turno ativo / fechar o diálogo",
        },
        TextKey::ShortcutSlash => match locale {
            Locale::En => "Slash commands in composer",
            Locale::ZhCn => "输入框内斜杠命令菜单",
            Locale::ZhTw => "輸入框內斜線命令選單",
            Locale::Ja => "スラッシュコマンド補完",
            Locale::Ko => "슬래시 명령어 메뉴",
            Locale::De => "Slash-Befehle im Eingabefeld",
            Locale::Es => "Comandos con / en el compositor",
            Locale::Fr => "Commandes / dans le composeur",
            Locale::PtBr => "Comandos com / no compositor",
        },
        TextKey::ShortcutMention => match locale {
            Locale::En => "Mention workspace files",
            Locale::ZhCn => "输入框内 @ 引用工作区文件",
            Locale::ZhTw => "輸入框內 @ 引用工作區檔案",
            Locale::Ja => "@ でワークスペースファイル参照",
            Locale::Ko => "@로 워크스페이스 파일 참조",
            Locale::De => "Workspace-Dateien erwähnen",
            Locale::Es => "Mencionar archivos del workspace",
            Locale::Fr => "Mentionner des fichiers du workspace",
            Locale::PtBr => "Mencionar arquivos do workspace",
        },
        TextKey::ShortcutRecord => match locale {
            Locale::En => "Record",
            Locale::ZhCn => "录制",
            Locale::ZhTw => "錄製",
            Locale::Ja => "記録",
            Locale::Ko => "기록",
            Locale::De => "Aufnehmen",
            Locale::Es => "Grabar",
            Locale::Fr => "Enregistrer",
            Locale::PtBr => "Gravar",
        },
        TextKey::ShortcutRecording => match locale {
            Locale::En => "Press the keys… (Esc cancels)",
            Locale::ZhCn => "请按下组合键…（Esc 取消）",
            Locale::ZhTw => "請按下組合鍵…（Esc 取消）",
            Locale::Ja => "キーを押してください…（Esc で取消）",
            Locale::Ko => "키를 누르세요… (Esc 취소)",
            Locale::De => "Tasten drücken… (Esc bricht ab)",
            Locale::Es => "Pulsa las teclas… (Esc cancela)",
            Locale::Fr => "Appuyez sur les touches… (Esc annule)",
            Locale::PtBr => "Pressione as teclas… (Esc cancela)",
        },
        TextKey::ShortcutReset => match locale {
            Locale::En => "Restore default",
            Locale::ZhCn => "恢复默认",
            Locale::ZhTw => "恢復預設",
            Locale::Ja => "既定に戻す",
            Locale::Ko => "기본값 복원",
            Locale::De => "Standard wiederherstellen",
            Locale::Es => "Restaurar predeterminado",
            Locale::Fr => "Rétablir par défaut",
            Locale::PtBr => "Restaurar padrão",
        },
        TextKey::ShortcutInvalid => match locale {
            Locale::En => "That key cannot be used for a shortcut",
            Locale::ZhCn => "该按键无法用作快捷键",
            Locale::ZhTw => "該按鍵無法作為快捷鍵",
            Locale::Ja => "このキーはショートカットに使えません",
            Locale::Ko => "이 키는 단축키로 사용할 수 없습니다",
            Locale::De => "Diese Taste kann nicht als Kürzel verwendet werden",
            Locale::Es => "Esa tecla no puede usarse como atajo",
            Locale::Fr => "Cette touche ne peut pas servir de raccourci",
            Locale::PtBr => "Essa tecla não pode ser usada como atalho",
        },
        TextKey::ShortcutConflict => match locale {
            Locale::En => "Already used by another shortcut",
            Locale::ZhCn => "该组合键已被其他快捷键占用",
            Locale::ZhTw => "該組合鍵已被其他快捷鍵佔用",
            Locale::Ja => "すでに別のショートカットで使われています",
            Locale::Ko => "이미 다른 단축키에서 사용 중입니다",
            Locale::De => "Wird bereits von einem anderen Kürzel verwendet",
            Locale::Es => "Ya lo usa otro atajo",
            Locale::Fr => "Déjà utilisé par un autre raccourci",
            Locale::PtBr => "Já usado por outro atalho",
        },
        TextKey::ShortcutsEditableHint => match locale {
            Locale::En => {
                "Click a shortcut to record a new key combination. Changes are saved immediately."
            }
            Locale::ZhCn => "点击快捷键即可录制新的组合键，改动会立即保存。",
            Locale::ZhTw => "點擊快捷鍵即可錄製新的組合鍵，改動會立即儲存。",
            Locale::Ja => {
                "ショートカットをクリックして新しい組み合わせを記録します。変更はすぐに保存されます。"
            }
            Locale::Ko => "단축키를 클릭해 새로운 조합을 기록하세요. 변경은 즉시 저장됩니다.",
            Locale::De => {
                "Kürzel anklicken, um eine neue Tastenkombination aufzunehmen. Änderungen werden sofort gespeichert."
            }
            Locale::Es => {
                "Haz clic en un atajo para grabar una nueva combinación. Los cambios se guardan al instante."
            }
            Locale::Fr => {
                "Cliquez sur un raccourci pour enregistrer une nouvelle combinaison. Les modifications sont enregistrées immédiatement."
            }
            Locale::PtBr => {
                "Clique em um atalho para gravar uma nova combinação. As alterações são salvas na hora."
            }
        },
        TextKey::StateIdle => match locale {
            Locale::En => "Idle",
            Locale::ZhCn => "空闲",
            Locale::ZhTw => "閒置",
            Locale::Ja => "待機中",
            Locale::Ko => "대기 중",
            Locale::De => "Bereit",
            Locale::Es => "Inactivo",
            Locale::Fr => "Inactif",
            Locale::PtBr => "Ocioso",
        },
        TextKey::StateThinking => match locale {
            Locale::En => "Thinking",
            Locale::ZhCn => "思考中",
            Locale::ZhTw => "思考中",
            Locale::Ja => "考え中",
            Locale::Ko => "생각 중",
            Locale::De => "Denkt nach",
            Locale::Es => "Pensando",
            Locale::Fr => "Réflexion",
            Locale::PtBr => "Pensando",
        },
        TextKey::StateAwaitingApproval => match locale {
            Locale::En => "Awaiting approval",
            Locale::ZhCn => "等待审批",
            Locale::ZhTw => "等待審批",
            Locale::Ja => "承認待ち",
            Locale::Ko => "승인 대기",
            Locale::De => "Wartet auf Freigabe",
            Locale::Es => "Esperando aprobación",
            Locale::Fr => "En attente d'approbation",
            Locale::PtBr => "Aguardando aprovação",
        },
        TextKey::StateExecutingTool => match locale {
            Locale::En => "Executing tool",
            Locale::ZhCn => "执行工具",
            Locale::ZhTw => "執行工具",
            Locale::Ja => "ツール実行中",
            Locale::Ko => "도구 실행 중",
            Locale::De => "Tool wird ausgeführt",
            Locale::Es => "Ejecutando herramienta",
            Locale::Fr => "Exécution de l'outil",
            Locale::PtBr => "Executando ferramenta",
        },
        TextKey::StateCancelling => match locale {
            Locale::En => "Cancelling",
            Locale::ZhCn => "正在取消",
            Locale::ZhTw => "正在取消",
            Locale::Ja => "キャンセル中",
            Locale::Ko => "취소 중",
            Locale::De => "Wird abgebrochen",
            Locale::Es => "Cancelando",
            Locale::Fr => "Annulation",
            Locale::PtBr => "Cancelando",
        },
        TextKey::StatusIdle => match locale {
            Locale::En => "idle",
            Locale::ZhCn => "空闲",
            Locale::ZhTw => "閒置",
            Locale::Ja => "待機",
            Locale::Ko => "대기",
            Locale::De => "bereit",
            Locale::Es => "inactivo",
            Locale::Fr => "inactif",
            Locale::PtBr => "ocioso",
        },
        TextKey::StatusCompleted => match locale {
            Locale::En => "Completed",
            Locale::ZhCn => "已完成",
            Locale::ZhTw => "已完成",
            Locale::Ja => "完了",
            Locale::Ko => "완료",
            Locale::De => "Abgeschlossen",
            Locale::Es => "Completada",
            Locale::Fr => "Terminée",
            Locale::PtBr => "Concluída",
        },
        TextKey::StatusRunning => match locale {
            Locale::En => "running",
            Locale::ZhCn => "运行中",
            Locale::ZhTw => "執行中",
            Locale::Ja => "実行中",
            Locale::Ko => "실행 중",
            Locale::De => "läuft",
            Locale::Es => "en marcha",
            Locale::Fr => "en cours",
            Locale::PtBr => "executando",
        },
        TextKey::StatusError => match locale {
            Locale::En => "error",
            Locale::ZhCn => "错误",
            Locale::ZhTw => "錯誤",
            Locale::Ja => "エラー",
            Locale::Ko => "오류",
            Locale::De => "Fehler",
            Locale::Es => "error",
            Locale::Fr => "erreur",
            Locale::PtBr => "erro",
        },
        TextKey::RuntimeDisconnected => match locale {
            Locale::En => "Agent runtime disconnected",
            Locale::ZhCn => "Agent 运行时已断开连接",
            Locale::ZhTw => "Agent 執行階段已中斷連線",
            Locale::Ja => "エージェントのランタイムが切断されました",
            Locale::Ko => "에이전트 런타임 연결이 끊어졌습니다",
            Locale::De => "Agent-Runtime getrennt",
            Locale::Es => "Runtime del agente desconectado",
            Locale::Fr => "Runtime de l'agent déconnecté",
            Locale::PtBr => "Runtime do agente desconectado",
        },
        TextKey::RuntimeNotRunning => match locale {
            Locale::En => "Agent runtime is not running",
            Locale::ZhCn => "Agent 运行时未启动",
            Locale::ZhTw => "Agent 執行階段未啟動",
            Locale::Ja => "エージェントのランタイムが起動していません",
            Locale::Ko => "에이전트 런타임이 실행 중이 아닙니다",
            Locale::De => "Agent-Runtime läuft nicht",
            Locale::Es => "El runtime del agente no está en marcha",
            Locale::Fr => "Le runtime de l'agent n'est pas démarré",
            Locale::PtBr => "O runtime do agente não está rodando",
        },
        TextKey::ChooseWorkspaceTitle => match locale {
            Locale::En => "Choose a workspace",
            Locale::ZhCn => "选择工作区文件夹",
            Locale::ZhTw => "選擇工作區資料夾",
            Locale::Ja => "ワークスペースを選択",
            Locale::Ko => "워크스페이스 선택",
            Locale::De => "Workspace auswählen",
            Locale::Es => "Elegir un workspace",
            Locale::Fr => "Choisir un workspace",
            Locale::PtBr => "Escolher um workspace",
        },
        TextKey::ShortcutsGroupSession => match locale {
            Locale::En => "Agent",
            Locale::ZhCn => "智能体",
            Locale::ZhTw => "智慧體",
            Locale::Ja => "エージェント",
            Locale::Ko => "에이전트",
            Locale::De => "Agent",
            Locale::Es => "Agente",
            Locale::Fr => "Agent",
            Locale::PtBr => "Agente",
        },
        TextKey::ShortcutsGroupNavigation => match locale {
            Locale::En => "Navigation",
            Locale::ZhCn => "导航",
            Locale::ZhTw => "導覽",
            Locale::Ja => "ナビゲーション",
            Locale::Ko => "탐색",
            Locale::De => "Navigation",
            Locale::Es => "Navegación",
            Locale::Fr => "Navigation",
            Locale::PtBr => "Navegação",
        },
        TextKey::ShortcutsGroupComposer => match locale {
            Locale::En => "Window",
            Locale::ZhCn => "窗口",
            Locale::ZhTw => "視窗",
            Locale::Ja => "ウィンドウ",
            Locale::Ko => "창",
            Locale::De => "Fenster",
            Locale::Es => "Ventana",
            Locale::Fr => "Fenêtre",
            Locale::PtBr => "Janela",
        },
        TextKey::ShortcutFullscreen => match locale {
            Locale::En => "Toggle full screen",
            Locale::ZhCn => "切换全屏",
            Locale::ZhTw => "切換全螢幕",
            Locale::Ja => "全画面表示を切り替え",
            Locale::Ko => "전체 화면 전환",
            Locale::De => "Vollbild umschalten",
            Locale::Es => "Cambiar pantalla completa",
            Locale::Fr => "Basculer en plein écran",
            Locale::PtBr => "Alternar tela cheia",
        },
        TextKey::ShortcutUnbind => match locale {
            Locale::En => "Unbind",
            Locale::ZhCn => "解除绑定",
            Locale::ZhTw => "取消綁定",
            Locale::Ja => "割り当てを解除",
            Locale::Ko => "바인딩 해제",
            Locale::De => "Belegung entfernen",
            Locale::Es => "Desvincular",
            Locale::Fr => "Désattribuer",
            Locale::PtBr => "Desvincular",
        },
        TextKey::ShortcutUnbound => match locale {
            Locale::En => "Unbound",
            Locale::ZhCn => "未绑定",
            Locale::ZhTw => "未綁定",
            Locale::Ja => "未割り当て",
            Locale::Ko => "미지정",
            Locale::De => "Nicht belegt",
            Locale::Es => "Sin asignar",
            Locale::Fr => "Non attribué",
            Locale::PtBr => "Não atribuído",
        },
        TextKey::ShortcutReserved => match locale {
            Locale::En => "This shortcut is reserved.",
            Locale::ZhCn => "此快捷键已保留。",
            Locale::ZhTw => "此快捷鍵已保留。",
            Locale::Ja => "このショートカットは予約済みです。",
            Locale::Ko => "예약된 단축키입니다.",
            Locale::De => "Dieses Kürzel ist reserviert.",
            Locale::Es => "Este atajo está reservado.",
            Locale::Fr => "Ce raccourci est réservé.",
            Locale::PtBr => "Este atalho está reservado.",
        },
        TextKey::ShortcutEscapeAlways => match locale {
            Locale::En => "Esc remains available as the stop key",
            Locale::ZhCn => "Esc 保留为停止快捷键",
            Locale::ZhTw => "Esc 保留為停止快速鍵",
            Locale::Ja => "Esc はいつでも実行を停止",
            Locale::Ko => "Esc는 항상 현재 실행을 중지",
            Locale::De => "Esc stoppt immer die aktive Ausführung",
            Locale::Es => "Esc siempre detiene la ejecución activa",
            Locale::Fr => "Échap arrête toujours l’exécution active",
            Locale::PtBr => "Esc sempre interrompe a execução ativa",
        },
        TextKey::ShortcutShowShortcuts => match locale {
            Locale::En => "Show this shortcut sheet",
            Locale::ZhCn => "显示此快捷键清单",
            Locale::ZhTw => "顯示此快速鍵清單",
            Locale::Ja => "このショートカット一覧を表示",
            Locale::Ko => "이 단축키 목록 표시",
            Locale::De => "Diese Übersicht anzeigen",
            Locale::Es => "Mostrar esta lista de atajos",
            Locale::Fr => "Afficher cette liste de raccourcis",
            Locale::PtBr => "Mostrar esta lista de atalhos",
        },
        TextKey::ShortcutAttachImage => match locale {
            Locale::En => "Attach an image to the composer",
            Locale::ZhCn => "给输入框附加图片",
            Locale::ZhTw => "附加圖片至輸入框",
            Locale::Ja => "入力欄に画像を添付",
            Locale::Ko => "입력창에 이미지 첨부",
            Locale::De => "Bild an das Eingabefeld anhängen",
            Locale::Es => "Adjuntar una imagen al compositor",
            Locale::Fr => "Joindre une image au composeur",
            Locale::PtBr => "Anexar uma imagem ao compositor",
        },
        TextKey::ShortcutToggleDrawer => match locale {
            Locale::En => "Toggle the work panel",
            Locale::ZhCn => "切换工作面板",
            Locale::ZhTw => "切換工作面板",
            Locale::Ja => "ワークパネルの表示切替",
            Locale::Ko => "작업 패널 전환",
            Locale::De => "Arbeitspanel umschalten",
            Locale::Es => "Alternar el panel de trabajo",
            Locale::Fr => "Afficher ou masquer le panneau de travail",
            Locale::PtBr => "Alternar o painel de trabalho",
        },
        TextKey::ShortcutPasteImage => match locale {
            Locale::En => "Paste an image from the clipboard",
            Locale::ZhCn => "从剪贴板粘贴图片",
            Locale::ZhTw => "從剪貼簿貼上圖片",
            Locale::Ja => "クリップボードから画像を貼り付け",
            Locale::Ko => "클립보드에서 이미지 붙여넣기",
            Locale::De => "Bild aus der Zwischenablage einfügen",
            Locale::Es => "Pegar una imagen del portapapeles",
            Locale::Fr => "Coller une image du presse-papiers",
            Locale::PtBr => "Colar uma imagem da área de transferência",
        },
        TextKey::ShortcutsHint => match locale {
            Locale::En => "Press Esc to close",
            Locale::ZhCn => "按 Esc 关闭",
            Locale::ZhTw => "按 Esc 關閉",
            Locale::Ja => "Esc で閉じる",
            Locale::Ko => "Esc 로 닫기",
            Locale::De => "Esc zum Schließen",
            Locale::Es => "Pulsa Esc para cerrar",
            Locale::Fr => "Appuyez sur Échap pour fermer",
            Locale::PtBr => "Pressione Esc para fechar",
        },
        TextKey::TabTools => match locale {
            Locale::En => "Tools",
            Locale::ZhCn => "工具",
            Locale::ZhTw => "工具",
            Locale::Ja => "ツール",
            Locale::Ko => "도구",
            Locale::De => "Werkzeuge",
            Locale::Es => "Herramientas",
            Locale::Fr => "Outils",
            Locale::PtBr => "Ferramentas",
        },
        TextKey::ComputerUseLabel => match locale {
            Locale::En => "Computer use",
            Locale::ZhCn => "计算机使用",
            Locale::ZhTw => "電腦使用",
            Locale::Ja => "コンピュータ操作",
            Locale::Ko => "컴퓨터 사용",
            Locale::De => "Computer-Nutzung",
            Locale::Es => "Uso del equipo",
            Locale::Fr => "Utilisation de l'ordinateur",
            Locale::PtBr => "Uso do computador",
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
            Locale::De => {
                "Screenshot-, Klick-, Tipp- und Tastatur-Tools steuern den echten Desktop und umgehen die Workspace-Sandbox. Gilt für neue Sitzungen."
            }
            Locale::Es => {
                "Las herramientas de captura, clic, escritura y teclas controlan el escritorio real y omiten el sandbox del workspace. Se aplica a las sesiones nuevas."
            }
            Locale::Fr => {
                "Les outils de capture, clic, saisie et clavier pilotent le vrai bureau et contournent le bac à sable du workspace. S'applique aux nouvelles sessions."
            }
            Locale::PtBr => {
                "As ferramentas de captura, clique, digitação e teclas controlam a área de trabalho real e ignoram o sandbox do workspace. Vale para novas sessões."
            }
        },
        TextKey::ComputerUseOn => match locale {
            Locale::En => "Enabled",
            Locale::ZhCn => "已启用",
            Locale::ZhTw => "已啟用",
            Locale::Ja => "有効",
            Locale::Ko => "사용",
            Locale::De => "Aktiviert",
            Locale::Es => "Activado",
            Locale::Fr => "Activé",
            Locale::PtBr => "Ativado",
        },
        TextKey::ComputerUseOff => match locale {
            Locale::En => "Disabled",
            Locale::ZhCn => "已停用",
            Locale::ZhTw => "已停用",
            Locale::Ja => "無効",
            Locale::Ko => "사용 안 함",
            Locale::De => "Deaktiviert",
            Locale::Es => "Desactivado",
            Locale::Fr => "Désactivé",
            Locale::PtBr => "Desativado",
        },
        TextKey::ToolsPermissionsTitle => match locale {
            Locale::En => "Tool permissions",
            Locale::ZhCn => "工具权限",
            Locale::ZhTw => "工具權限",
            Locale::Ja => "ツール権限",
            Locale::Ko => "도구 권한",
            Locale::De => "Werkzeugrechte",
            Locale::Es => "Permisos de herramientas",
            Locale::Fr => "Permissions des outils",
            Locale::PtBr => "Permissões de ferramentas",
        },
        TextKey::ToolsSubagentDepthTitle => match locale {
            Locale::En => "Maximum delegation depth",
            Locale::ZhCn => "最大委派层数",
            Locale::ZhTw => "最大委派層數",
            Locale::Ja => "サブエージェント深度",
            Locale::Ko => "하위 에이전트 깊이",
            Locale::De => "Subagenten-Tiefe",
            Locale::Es => "Profundidad de subagentes",
            Locale::Fr => "Profondeur des sous-agents",
            Locale::PtBr => "Profundidade de subagentes",
        },
        TextKey::PermissionAsk => match locale {
            Locale::En => "Ask",
            Locale::ZhCn => "询问",
            Locale::ZhTw => "詢問",
            Locale::Ja => "確認",
            Locale::Ko => "확인",
            Locale::De => "Fragen",
            Locale::Es => "Preguntar",
            Locale::Fr => "Demander",
            Locale::PtBr => "Perguntar",
        },
        TextKey::PreviewClose => match locale {
            Locale::En => "Close preview",
            Locale::ZhCn => "关闭预览",
            Locale::ZhTw => "關閉預覽",
            Locale::Ja => "プレビューを閉じる",
            Locale::Ko => "미리보기 닫기",
            Locale::De => "Vorschau schließen",
            Locale::Es => "Cerrar vista previa",
            Locale::Fr => "Fermer l'aperçu",
            Locale::PtBr => "Fechar visualização",
        },
        TextKey::PreviewLoading => match locale {
            Locale::En => "Loading file…",
            Locale::ZhCn => "正在加载文件…",
            Locale::ZhTw => "正在載入檔案…",
            Locale::Ja => "ファイルを読み込み中…",
            Locale::Ko => "파일 불러오는 중…",
            Locale::De => "Datei wird geladen…",
            Locale::Es => "Cargando archivo…",
            Locale::Fr => "Chargement du fichier…",
            Locale::PtBr => "Carregando arquivo…",
        },
        TextKey::PreviewTruncated => match locale {
            Locale::En => "Truncated: the panel shows the head of a large file",
            Locale::ZhCn => "文件较大，预览只显示开头部分",
            Locale::ZhTw => "檔案較大，預覽只顯示開頭部分",
            Locale::Ja => "ファイルが大きいため、先頭部分のみ表示しています",
            Locale::Ko => "파일이 커서 앞부분만 표시합니다",
            Locale::De => "Gekürzt: Das Panel zeigt nur den Anfang einer großen Datei",
            Locale::Es => "Truncado: el panel muestra solo el inicio de un archivo grande",
            Locale::Fr => "Tronqué : le panneau affiche seulement le début d'un fichier volumineux",
            Locale::PtBr => "Truncado: o painel mostra apenas o início de um arquivo grande",
        },
        TextKey::PreviewImageHint => match locale {
            Locale::En => "Attach the image to the composer to let the model see it",
            Locale::ZhCn => "需要模型看图时，请把图片附加到输入框",
            Locale::ZhTw => "需要模型看圖時，請把圖片附加到輸入框",
            Locale::Ja => "モデルに画像を見せたいときは入力欄に添付してください",
            Locale::Ko => "모델이 이미지를 보게 하려면 입력창에 첨부하세요",
            Locale::De => "Bild an das Eingabefeld anhängen, damit das Modell es sehen kann",
            Locale::Es => "Adjunta la imagen al compositor para que el modelo pueda verla",
            Locale::Fr => "Joignez l'image au composeur pour que le modèle puisse la voir",
            Locale::PtBr => "Anexe a imagem ao compositor para o modelo poder vê-la",
        },
        TextKey::PreviewBinary => match locale {
            Locale::En => "Binary file",
            Locale::ZhCn => "二进制文件",
            Locale::ZhTw => "二進位檔案",
            Locale::Ja => "バイナリファイル",
            Locale::Ko => "바이너리 파일",
            Locale::De => "Binärdatei",
            Locale::Es => "Archivo binario",
            Locale::Fr => "Fichier binaire",
            Locale::PtBr => "Arquivo binário",
        },
        TextKey::WorkerBadge => match locale {
            Locale::En => "task",
            Locale::ZhCn => "子任务",
            Locale::ZhTw => "子任務",
            Locale::Ja => "サブタスク",
            Locale::Ko => "하위 작업",
            Locale::De => "Aufgabe",
            Locale::Es => "tarea",
            Locale::Fr => "tâche",
            Locale::PtBr => "tarefa",
        },
        TextKey::ArchivedBadge => match locale {
            Locale::En => "archived",
            Locale::ZhCn => "已归档",
            Locale::ZhTw => "已封存",
            Locale::Ja => "アーカイブ済み",
            Locale::Ko => "보관됨",
            Locale::De => "archiviert",
            Locale::Es => "archivado",
            Locale::Fr => "archivé",
            Locale::PtBr => "arquivado",
        },
        TextKey::OrphansTitle => match locale {
            Locale::En => "Recoverable worktrees",
            Locale::ZhCn => "可恢复的 worktree",
            Locale::ZhTw => "可復原的 worktree",
            Locale::Ja => "復元できる worktree",
            Locale::Ko => "복구 가능한 worktree",
            Locale::De => "Wiederherstellbare Worktrees",
            Locale::Es => "Worktrees recuperables",
            Locale::Fr => "Worktrees récupérables",
            Locale::PtBr => "Worktrees recuperáveis",
        },
        TextKey::OrphanRestore => match locale {
            Locale::En => "Recover",
            Locale::ZhCn => "恢复",
            Locale::ZhTw => "復原",
            Locale::Ja => "復元",
            Locale::Ko => "복구",
            Locale::De => "Wiederherstellen",
            Locale::Es => "Recuperar",
            Locale::Fr => "Récupérer",
            Locale::PtBr => "Recuperar",
        },
        TextKey::OrphanCleanup => match locale {
            Locale::En => "Remove",
            Locale::ZhCn => "清理",
            Locale::ZhTw => "清理",
            Locale::Ja => "削除",
            Locale::Ko => "정리",
            Locale::De => "Entfernen",
            Locale::Es => "Eliminar",
            Locale::Fr => "Supprimer",
            Locale::PtBr => "Remover",
        },
        TextKey::OrphanForceCleanup => match locale {
            Locale::En => "Remove anyway",
            Locale::ZhCn => "强制清理",
            Locale::ZhTw => "強制清理",
            Locale::Ja => "強制削除",
            Locale::Ko => "강제 정리",
            Locale::De => "Trotzdem entfernen",
            Locale::Es => "Eliminar de todos modos",
            Locale::Fr => "Supprimer quand même",
            Locale::PtBr => "Remover mesmo assim",
        },
        TextKey::PiDarkName => match locale {
            Locale::En => "Quench Dark",
            Locale::ZhCn => "Quench 深色",
            Locale::ZhTw => "Quench 深色",
            Locale::Ja => "Quench ダーク",
            Locale::Ko => "Quench 다크",
            Locale::De => "Quench Dunkel",
            Locale::Es => "Quench Oscuro",
            Locale::Fr => "Quench Sombre",
            Locale::PtBr => "Quench Escuro",
        },
        TextKey::PiLightName => match locale {
            Locale::En => "Quench Light",
            Locale::ZhCn => "Quench 浅色",
            Locale::ZhTw => "Quench 淺色",
            Locale::Ja => "Quench ライト",
            Locale::Ko => "Quench 라이트",
            Locale::De => "Quench Hell",
            Locale::Es => "Quench Claro",
            Locale::Fr => "Quench Clair",
            Locale::PtBr => "Quench Claro",
        },
        TextKey::MoreActionsTip => match locale {
            Locale::En => "More actions",
            Locale::ZhCn => "更多操作",
            Locale::ZhTw => "更多操作",
            Locale::Ja => "その他の操作",
            Locale::Ko => "더 보기",
            Locale::De => "Weitere Aktionen",
            Locale::Es => "Más acciones",
            Locale::Fr => "Plus d'actions",
            Locale::PtBr => "Mais ações",
        },
        TextKey::TurnChangesTitle => match locale {
            Locale::En => "Modified files",
            Locale::ZhCn => "本轮修改文件",
            Locale::ZhTw => "本輪修改檔案",
            Locale::Ja => "変更されたファイル",
            Locale::Ko => "수정된 파일",
            Locale::De => "Geänderte Dateien",
            Locale::Es => "Archivos modificados",
            Locale::Fr => "Fichiers modifiés",
            Locale::PtBr => "Arquivos modificados",
        },
        TextKey::EditTurn => match locale {
            Locale::En => "Edit & rewind",
            Locale::ZhCn => "撤回并编辑",
            Locale::ZhTw => "撤回並編輯",
            Locale::Ja => "巻き戻して編集",
            Locale::Ko => "되돌리고 편집",
            Locale::De => "Zurücksetzen & bearbeiten",
            Locale::Es => "Revertir y editar",
            Locale::Fr => "Revenir et modifier",
            Locale::PtBr => "Reverter e editar",
        },
        TextKey::AttachmentRejected => match locale {
            Locale::En => {
                "Could not attach some items. Explicitly selected or pasted images can be imported from outside the workspace; ordinary file references must stay inside it. PNG, JPEG, WebP, BMP and static GIF are supported. Valid large images are reduced to the send limits (5 MiB, 16.7 megapixels each; 6 per message). Invalid or excessively large sources are rejected."
            }
            Locale::ZhCn => {
                "部分附件未添加。图片可从任意位置显式导入或直接粘贴，普通文件引用须在工作区内。支持 PNG、JPEG、WebP、BMP 和静态 GIF；有效大图会自动压缩或缩放至发送上限（每张 5 MiB、约 1678 万像素，每条最多 6 张）。无效或过大的源图不会添加。"
            }
            Locale::ZhTw => "部分附件無法讀取或超出工作區",
            Locale::Ja => "一部のファイルを添付できません",
            Locale::Ko => "일부 파일을 첨부할 수 없습니다",
            Locale::De => "Einige Dateien konnten nicht angehängt werden",
            Locale::Es => "No se pudieron adjuntar algunos archivos",
            Locale::Fr => "Certains fichiers n’ont pas pu être joints",
            Locale::PtBr => "Não foi possível anexar alguns arquivos",
        },
        TextKey::RegenerateTip => match locale {
            Locale::En => "Regenerate response",
            Locale::ZhCn => "重新生成",
            Locale::ZhTw => "重新產生",
            Locale::Ja => "再生成",
            Locale::Ko => "다시 생성",
            Locale::De => "Neu generieren",
            Locale::Es => "Regenerar",
            Locale::Fr => "Régénérer",
            Locale::PtBr => "Regenerar",
        },
        TextKey::ComposerFindModel => match locale {
            Locale::En => "Search models…",
            Locale::ZhCn => "搜索模型…",
            Locale::ZhTw => "搜尋模型…",
            Locale::Ja => "モデルを検索…",
            Locale::Ko => "모델 검색…",
            Locale::De => "Modelle suchen…",
            Locale::Es => "Buscar modelos…",
            Locale::Fr => "Rechercher des modèles…",
            Locale::PtBr => "Buscar modelos…",
        },
        TextKey::ComposerRecentModels => match locale {
            Locale::En => "Recent",
            Locale::ZhCn => "最近",
            Locale::ZhTw => "最近",
            Locale::Ja => "最近",
            Locale::Ko => "최근",
            Locale::De => "Zuletzt",
            Locale::Es => "Recientes",
            Locale::Fr => "Récents",
            Locale::PtBr => "Recentes",
        },
        TextKey::ComposerNoModels => match locale {
            Locale::En => "No matching models",
            Locale::ZhCn => "没有匹配的模型",
            Locale::ZhTw => "沒有符合的模型",
            Locale::Ja => "一致するモデルがありません",
            Locale::Ko => "일치하는 모델 없음",
            Locale::De => "Keine passenden Modelle",
            Locale::Es => "No hay modelos coincidentes",
            Locale::Fr => "Aucun modèle correspondant",
            Locale::PtBr => "Nenhum modelo correspondente",
        },
        TextKey::ComposerReasoningUnavailable => match locale {
            Locale::En => "This model has no reasoning control. Clear the previous effort below.",
            Locale::ZhCn => "此模型不支持推理档位，可在下方清除之前的档位。",
            Locale::ZhTw => "此模型不支援推理等級，可在下方清除先前的等級。",
            Locale::Ja => "このモデルは推論レベルを選べません。以前の設定を下で解除できます。",
            Locale::Ko => {
                "이 모델은 추론 수준을 지원하지 않습니다. 아래에서 이전 설정을 해제하세요."
            }
            Locale::De => "Dieses Modell hat keine Denkstufen. Die alte Einstellung unten löschen.",
            Locale::Es => {
                "Este modelo no tiene niveles de razonamiento. Borra el nivel anterior abajo."
            }
            Locale::Fr => {
                "Ce modèle n’a pas de niveau de raisonnement. Effacez l’ancien niveau ci-dessous."
            }
            Locale::PtBr => {
                "Este modelo não tem níveis de raciocínio. Limpe o nível anterior abaixo."
            }
        },
        TextKey::ThinkingLabel => match locale {
            Locale::En => "Thinking",
            Locale::ZhCn => "思考",
            Locale::ZhTw => "思考",
            Locale::Ja => "思考",
            Locale::Ko => "추론",
            Locale::De => "Denken",
            Locale::Es => "Razonar",
            Locale::Fr => "Réflexion",
            Locale::PtBr => "Raciocínio",
        },
        TextKey::ThinkingOff => match locale {
            Locale::En => "Off",
            Locale::ZhCn => "关闭",
            Locale::ZhTw => "關閉",
            Locale::Ja => "オフ",
            Locale::Ko => "끄기",
            Locale::De => "Aus",
            Locale::Es => "Apagado",
            Locale::Fr => "Désactivé",
            Locale::PtBr => "Desligado",
        },
        TextKey::ThinkingLow => match locale {
            Locale::En => "Low",
            Locale::ZhCn => "低",
            Locale::ZhTw => "低",
            Locale::Ja => "低",
            Locale::Ko => "낮음",
            Locale::De => "Niedrig",
            Locale::Es => "Bajo",
            Locale::Fr => "Faible",
            Locale::PtBr => "Baixo",
        },
        TextKey::ThinkingMedium => match locale {
            Locale::En => "Medium",
            Locale::ZhCn => "中",
            Locale::ZhTw => "中",
            Locale::Ja => "中",
            Locale::Ko => "보통",
            Locale::De => "Mittel",
            Locale::Es => "Medio",
            Locale::Fr => "Moyen",
            Locale::PtBr => "Médio",
        },
        TextKey::ThinkingHigh => match locale {
            Locale::En => "High",
            Locale::ZhCn => "高",
            Locale::ZhTw => "高",
            Locale::Ja => "高",
            Locale::Ko => "높음",
            Locale::De => "Hoch",
            Locale::Es => "Alto",
            Locale::Fr => "Élevé",
            Locale::PtBr => "Alto",
        },
        TextKey::ThinkingMinimal => match locale {
            Locale::En => "Minimal",
            Locale::ZhCn => "极低",
            Locale::ZhTw => "極低",
            Locale::Ja => "最小",
            Locale::Ko => "최소",
            Locale::De => "Minimal",
            Locale::Es => "Mínimo",
            Locale::Fr => "Minimal",
            Locale::PtBr => "Mínimo",
        },
        TextKey::ThinkingXHigh => match locale {
            Locale::En => "Extra high",
            Locale::ZhCn => "超高",
            Locale::ZhTw => "超高",
            Locale::Ja => "超高",
            Locale::Ko => "매우 높음",
            Locale::De => "Sehr hoch",
            Locale::Es => "Muy alto",
            Locale::Fr => "Très élevé",
            Locale::PtBr => "Muito alto",
        },
        TextKey::ThinkingMax => match locale {
            Locale::En => "Max",
            Locale::ZhCn => "最高",
            Locale::ZhTw => "最高",
            Locale::Ja => "最大",
            Locale::Ko => "최대",
            Locale::De => "Maximal",
            Locale::Es => "Máximo",
            Locale::Fr => "Maximum",
            Locale::PtBr => "Máximo",
        },
        TextKey::ThinkingActive => match locale {
            Locale::En => "Thinking...",
            Locale::ZhCn => "深度思考中…",
            Locale::ZhTw => "深度思考中…",
            Locale::Ja => "思考中…",
            Locale::Ko => "생각 중…",
            Locale::De => "Denkt nach…",
            Locale::Es => "Razonando…",
            Locale::Fr => "Réflexion…",
            Locale::PtBr => "Raciocinando…",
        },
        TextKey::ThinkingDoneLabel => match locale {
            Locale::En => "Thought process",
            Locale::ZhCn => "思考过程",
            Locale::ZhTw => "思考過程",
            Locale::Ja => "思考プロセス",
            Locale::Ko => "사고 과정",
            Locale::De => "Gedankengang",
            Locale::Es => "Proceso de razonamiento",
            Locale::Fr => "Raisonnement",
            Locale::PtBr => "Processo de raciocínio",
        },
        TextKey::ShowThinkingLabel => match locale {
            Locale::En => "Show thinking process",
            Locale::ZhCn => "显示思考过程",
            Locale::ZhTw => "顯示思考過程",
            Locale::Ja => "思考プロセスを表示",
            Locale::Ko => "사고 과정 표시",
            Locale::De => "Gedankengang anzeigen",
            Locale::Es => "Mostrar razonamiento",
            Locale::Fr => "Afficher la réflexion",
            Locale::PtBr => "Mostrar raciocínio",
        },
        TextKey::ShowThinkingDesc => match locale {
            Locale::En => "Display collapsible reasoning blocks returned by thinking models",
            Locale::ZhCn => "在对话流中以可折叠卡片展示思考模型的推理过程",
            Locale::ZhTw => "在對話流中以可折疊卡片顯示思考模型的推理過程",
            Locale::Ja => "思考モデルが返す推論ブロックを折りたたみ表示します",
            Locale::Ko => "추론 모델의 사고 과정을 접을 수 있는 카드로 표시합니다",
            Locale::De => "Einklappbare Denkblöcke von Reasoning-Modellen anzeigen",
            Locale::Es => "Mostrar bloques plegables de razonamiento en la conversación",
            Locale::Fr => "Afficher les blocs de réflexion pliables des modèles",
            Locale::PtBr => "Exibir blocos recolhíveis de raciocínio na conversa",
        },
        TextKey::AskSubmit => match locale {
            Locale::En => "Submit answer",
            Locale::ZhCn => "提交回答",
            Locale::ZhTw => "提交回答",
            Locale::Ja => "回答を送信",
            Locale::Ko => "답변 제출",
            Locale::De => "Antwort senden",
            Locale::Es => "Enviar respuesta",
            Locale::Fr => "Envoyer la réponse",
            Locale::PtBr => "Enviar resposta",
        },
        TextKey::AskCustomPlaceholder => match locale {
            Locale::En => "Your own answer",
            Locale::ZhCn => "自定义回答",
            Locale::ZhTw => "自訂回答",
            Locale::Ja => "自由回答",
            Locale::Ko => "직접 입력",
            Locale::De => "Eigene Antwort",
            Locale::Es => "Respuesta propia",
            Locale::Fr => "Votre réponse",
            Locale::PtBr => "Sua resposta",
        },
        TextKey::AskSingle => match locale {
            Locale::En => "Choose one or write your own answer.",
            Locale::ZhCn => "单选，也可直接填写自己的回答。",
            Locale::ZhTw => "單選，也可直接填寫自己的回答。",
            Locale::Ja => "1 つ選ぶか、回答を入力してください。",
            Locale::Ko => "하나를 선택하거나 직접 입력하세요.",
            Locale::De => "Eine Option wählen oder selbst antworten.",
            Locale::Es => "Elige una opción o escribe tu respuesta.",
            Locale::Fr => "Choisissez une option ou rédigez votre réponse.",
            Locale::PtBr => "Escolha uma opção ou escreva sua resposta.",
        },
        TextKey::AskMultiple => match locale {
            Locale::En => "Choose any that apply, or add your own answer.",
            Locale::ZhCn => "可多选，也可补充自己的回答。",
            Locale::ZhTw => "可複選，也可補充自己的回答。",
            Locale::Ja => "複数選択や自由回答の追加ができます。",
            Locale::Ko => "여러 항목을 선택하거나 답을 추가하세요.",
            Locale::De => "Mehrfachauswahl und eigene Ergänzungen möglich.",
            Locale::Es => "Elige varias opciones o añade tu respuesta.",
            Locale::Fr => "Choisissez plusieurs options ou ajoutez votre réponse.",
            Locale::PtBr => "Escolha várias opções ou acrescente sua resposta.",
        },
        TextKey::AskRetry => match locale {
            Locale::En => "Couldn’t submit. Your answers are still here.",
            Locale::ZhCn => "未能提交，已保留填写的回答。",
            Locale::ZhTw => "未能提交，已保留填寫的回答。",
            Locale::Ja => "送信できませんでした。回答は保持されています。",
            Locale::Ko => "제출하지 못했습니다. 답변은 유지됩니다.",
            Locale::De => "Senden fehlgeschlagen. Ihre Antworten bleiben erhalten.",
            Locale::Es => "No se pudo enviar. Se conservan tus respuestas.",
            Locale::Fr => "Envoi impossible. Vos réponses sont conservées.",
            Locale::PtBr => "Falha ao enviar. Suas respostas foram mantidas.",
        },
        TextKey::PlanReadyBanner => match locale {
            Locale::En => "Plan ready — switch to Agent mode to execute",
            Locale::ZhCn => "方案已就绪 — 可一键切回代理模式执行",
            Locale::ZhTw => "方案已就緒 — 可一鍵切回代理模式執行",
            Locale::Ja => "プラン完了 — エージェントモードで実行できます",
            Locale::Ko => "계획 준비됨 — 에이전트 모드로 전환해 실행",
            Locale::De => "Plan bereit — zum Ausführen in Agent wechseln",
            Locale::Es => "Plan listo — cambia a Agente para ejecutar",
            Locale::Fr => "Plan prêt — passez en mode Agent pour exécuter",
            Locale::PtBr => "Plano pronto — mude para Agente para executar",
        },
        TextKey::PlanExecuteNow => match locale {
            Locale::En => "Execute Plan",
            Locale::ZhCn => "立即执行方案",
            Locale::ZhTw => "立即執行方案",
            Locale::Ja => "プランを実行",
            Locale::Ko => "계획 실행",
            Locale::De => "Plan ausführen",
            Locale::Es => "Ejecutar plan",
            Locale::Fr => "Exécuter le plan",
            Locale::PtBr => "Executar plano",
        },
        TextKey::PlanEditInComposer => match locale {
            Locale::En => "Refine",
            Locale::ZhCn => "继续微调",
            Locale::ZhTw => "繼續微調",
            Locale::Ja => "調整する",
            Locale::Ko => "수정하기",
            Locale::De => "Anpassen",
            Locale::Es => "Refinar",
            Locale::Fr => "Affiner",
            Locale::PtBr => "Refinar",
        },
        TextKey::GoalActiveBanner => match locale {
            Locale::En => "Goal mode active · Autonomous multi-step execution",
            Locale::ZhCn => "目标模式运行中 · 自主多步执行",
            Locale::ZhTw => "目標模式運行中 · 自主多步執行",
            Locale::Ja => "ゴールモード稼働中 · 自律マルチステップ実行",
            Locale::Ko => "목표 모드 활성 · 자율 다단계 실행",
            Locale::De => "Zielmodus aktiv · Autonome Ausführung",
            Locale::Es => "Modo Objetivo activo · Ejecución autónoma",
            Locale::Fr => "Mode Objectif actif · Exécution autonome",
            Locale::PtBr => "Modo Objetivo ativo · Execução autônoma",
        },
        TextKey::GoalSwitchToAgent => match locale {
            Locale::En => "Exit Goal",
            Locale::ZhCn => "退出目标模式",
            Locale::ZhTw => "退出目標模式",
            Locale::Ja => "ゴール終了",
            Locale::Ko => "목표 종료",
            Locale::De => "Ziel beenden",
            Locale::Es => "Salir",
            Locale::Fr => "Quitter",
            Locale::PtBr => "Sair",
        },
        TextKey::FetchModels => match locale {
            Locale::En => "Fetch models",
            Locale::ZhCn => "拉取模型列表",
            Locale::ZhTw => "拉取模型清單",
            Locale::Ja => "モデル取得",
            Locale::Ko => "모델 불러오기",
            Locale::De => "Modelle laden",
            Locale::Es => "Cargar modelos",
            Locale::Fr => "Charger les modèles",
            Locale::PtBr => "Buscar modelos",
        },
        TextKey::FetchingModels => match locale {
            Locale::En => "Fetching...",
            Locale::ZhCn => "拉取中…",
            Locale::ZhTw => "拉取中…",
            Locale::Ja => "取得中…",
            Locale::Ko => "불러오는 중…",
            Locale::De => "Lädt…",
            Locale::Es => "Cargando…",
            Locale::Fr => "Chargement…",
            Locale::PtBr => "Buscando…",
        },
        TextKey::FetchedModelsEmpty => match locale {
            Locale::En => "No models returned by endpoint",
            Locale::ZhCn => "接口未返回可用模型",
            Locale::ZhTw => "介面未回傳可用模型",
            Locale::Ja => "モデルが見つかりませんでした",
            Locale::Ko => "반환된 모델이 없습니다",
            Locale::De => "Keine Modelle vom Endpunkt erhalten",
            Locale::Es => "El endpoint no devolvió modelos",
            Locale::Fr => "Aucun modèle retourné par l'API",
            Locale::PtBr => "Nenhum modelo retornado pelo endpoint",
        },
        TextKey::ProviderModelsLabel => match locale {
            Locale::En => "Available models (click to select)",
            Locale::ZhCn => "可用模型列表（点击即选中）",
            Locale::ZhTw => "可用模型清單（點擊即選取）",
            Locale::Ja => "利用可能なモデル（クリックで選択）",
            Locale::Ko => "사용 가능한 모델 (클릭하여 선택)",
            Locale::De => "Verfügbare Modelle (zum Auswählen klicken)",
            Locale::Es => "Modelos disponibles (clic para elegir)",
            Locale::Fr => "Modèles disponibles (cliquer pour choisir)",
            Locale::PtBr => "Modelos disponíveis (clique para selecionar)",
        },
        TextKey::ReviewTab => match locale {
            Locale::En => "Review",
            Locale::ZhCn => "变更",
            Locale::ZhTw => "變更",
            Locale::Ja => "差分",
            Locale::Ko => "변경",
            Locale::De => "Änderungen",
            Locale::Es => "Cambios",
            Locale::Fr => "Revue",
            Locale::PtBr => "Revisão",
        },
        TextKey::ChangesEmpty => match locale {
            Locale::En => "Working tree is clean — no uncommitted changes.",
            Locale::ZhCn => "当前工作区干净，暂无未提交的代码改动。",
            Locale::ZhTw => "目前工作區乾淨，暫無未提交的程式碼改動。",
            Locale::Ja => "作業ツリーはクリーンです。未コミットの変更はありません。",
            Locale::Ko => "작업 트리가 깨끗합니다. 커밋되지 않은 변경 사항이 없습니다.",
            Locale::De => "Arbeitsverzeichnis ist sauber — keine offenen Änderungen.",
            Locale::Es => "El árbol de trabajo está limpio — sin cambios pendientes.",
            Locale::Fr => "L'espace de travail est propre — aucune modification.",
            Locale::PtBr => "Árvore de trabalho limpa — sem alterações pendentes.",
        },
        TextKey::RevertFile => match locale {
            Locale::En => "Revert",
            Locale::ZhCn => "撤销改动",
            Locale::ZhTw => "復原改動",
            Locale::Ja => "元に戻す",
            Locale::Ko => "되돌리기",
            Locale::De => "Verwerfen",
            Locale::Es => "Revertir",
            Locale::Fr => "Annuler",
            Locale::PtBr => "Reverter",
        },
        TextKey::WorkspaceFilesSection => match locale {
            Locale::En => "Workspace files",
            Locale::ZhCn => "项目文件树",
            Locale::ZhTw => "專案檔案樹",
            Locale::Ja => "ワークスペースファイル",
            Locale::Ko => "워크스페이스 파일",
            Locale::De => "Projektdateien",
            Locale::Es => "Archivos del proyecto",
            Locale::Fr => "Fichiers du projet",
            Locale::PtBr => "Arquivos do projeto",
        },
        TextKey::SessionFilesSection => match locale {
            Locale::En => "Session activity",
            Locale::ZhCn => "本会话涉及文件",
            Locale::ZhTw => "本對話涉及檔案",
            Locale::Ja => "セッションで触れたファイル",
            Locale::Ko => "세션 관련 파일",
            Locale::De => "Sitzungsdateien",
            Locale::Es => "Archivos de la sesión",
            Locale::Fr => "Fichiers de la session",
            Locale::PtBr => "Arquivos da sessão",
        },
        TextKey::RefreshTip => match locale {
            Locale::En => "Refresh",
            Locale::ZhCn => "刷新",
            Locale::ZhTw => "重新整理",
            Locale::Ja => "更新",
            Locale::Ko => "새로고침",
            Locale::De => "Aktualisieren",
            Locale::Es => "Actualizar",
            Locale::Fr => "Actualiser",
            Locale::PtBr => "Atualizar",
        },
        TextKey::McpTab => match locale {
            Locale::En => "MCP",
            Locale::ZhCn => "MCP",
            Locale::ZhTw => "MCP",
            Locale::Ja => "MCP",
            Locale::Ko => "MCP",
            Locale::De => "MCP",
            Locale::Es => "MCP",
            Locale::Fr => "MCP",
            Locale::PtBr => "MCP",
        },
        TextKey::SkillsTab => match locale {
            Locale::En => "Skills",
            Locale::ZhCn => "技能",
            Locale::ZhTw => "技能",
            Locale::Ja => "スキル",
            Locale::Ko => "스킬",
            Locale::De => "Skills",
            Locale::Es => "Habilidades",
            Locale::Fr => "Compétences",
            Locale::PtBr => "Habilidades",
        },
        TextKey::AddMcpServer => match locale {
            Locale::En => "Add MCP Server",
            Locale::ZhCn => "添加 MCP 服务",
            Locale::ZhTw => "新增 MCP 服務",
            Locale::Ja => "MCP サーバーを追加",
            Locale::Ko => "MCP 서버 추가",
            Locale::De => "MCP-Server hinzufügen",
            Locale::Es => "Añadir servidor MCP",
            Locale::Fr => "Ajouter un serveur MCP",
            Locale::PtBr => "Adicionar servidor MCP",
        },
        TextKey::McpNameLabel => match locale {
            Locale::En => "Server name",
            Locale::ZhCn => "服务名称",
            Locale::ZhTw => "服務名稱",
            Locale::Ja => "サーバー名",
            Locale::Ko => "서버 이름",
            Locale::De => "Servername",
            Locale::Es => "Nombre del servidor",
            Locale::Fr => "Nom du serveur",
            Locale::PtBr => "Nome do servidor",
        },
        TextKey::McpCommandOrUrlLabel => match locale {
            Locale::En => "Command (stdio) or HTTP URL",
            Locale::ZhCn => "启动命令（stdio）或 HTTP 地址",
            Locale::ZhTw => "啟動命令（stdio）或 HTTP 位址",
            Locale::Ja => "コマンド (stdio) または HTTP URL",
            Locale::Ko => "명령어 (stdio) 또는 HTTP URL",
            Locale::De => "Befehl (stdio) oder HTTP-URL",
            Locale::Es => "Comando (stdio) o URL HTTP",
            Locale::Fr => "Commande (stdio) ou URL HTTP",
            Locale::PtBr => "Comando (stdio) ou URL HTTP",
        },
        TextKey::McpArgsLabel => match locale {
            Locale::En => "Arguments (space-separated, stdio only)",
            Locale::ZhCn => "参数（空格分隔，仅 stdio）",
            Locale::ZhTw => "參數（空格分隔，僅 stdio）",
            Locale::Ja => "引数（スペース区切り、stdio のみ）",
            Locale::Ko => "인자 (공백 구분, stdio 전용)",
            Locale::De => "Argumente (leerzeichengetrennt, nur stdio)",
            Locale::Es => "Argumentos (separados por espacio, solo stdio)",
            Locale::Fr => "Arguments (séparés par espace, stdio uniquement)",
            Locale::PtBr => "Argumentos (separados por espaço, apenas stdio)",
        },
        TextKey::McpEmptyState => match locale {
            Locale::En => "No MCP servers configured yet. Add a stdio or HTTP server below.",
            Locale::ZhCn => "尚未配置 MCP 服务。可在下方通过表单快速添加 stdio 或 HTTP 服务。",
            Locale::ZhTw => "尚未設定 MCP 服務。可在下方透過表單快速新增 stdio 或 HTTP 服務。",
            Locale::Ja => "MCP サーバーはまだありません。下のフォームから追加できます。",
            Locale::Ko => "설정된 MCP 서버가 없습니다. 아래에서 추가하세요.",
            Locale::De => "Noch keine MCP-Server konfiguriert. Unten hinzufügen.",
            Locale::Es => "Sin servidores MCP configurados. Añade uno abajo.",
            Locale::Fr => "Aucun serveur MCP configuré. Ajoutez-en un ci-dessous.",
            Locale::PtBr => "Nenhum servidor MCP configurado. Adicione um abaixo.",
        },
        TextKey::McpRawJsonToggle => match locale {
            Locale::En => "Raw JSON editor",
            Locale::ZhCn => "原始 JSON 配置",
            Locale::ZhTw => "原始 JSON 設定",
            Locale::Ja => "生 JSON 編集",
            Locale::Ko => "원본 JSON 편집",
            Locale::De => "Rohes JSON bearbeiten",
            Locale::Es => "Editor JSON",
            Locale::Fr => "Éditeur JSON brut",
            Locale::PtBr => "Editor JSON bruto",
        },
        TextKey::SkillsEmptyState => match locale {
            Locale::En => "No skills discovered yet. Add a workspace skill below.",
            Locale::ZhCn => "未发现技能，可在下方新建工作区技能。",
            Locale::ZhTw => "未發現技能，可在下方新增工作區技能。",
            Locale::Ja => "スキルが見つかりません。下のフォームから作成できます。",
            Locale::Ko => "발견된 스킬이 없습니다. 아래에서 새로 만들 수 있습니다.",
            Locale::De => "Keine Skills gefunden. Unten neuen Skill erstellen.",
            Locale::Es => "No se encontraron skills. Crea una abajo.",
            Locale::Fr => "Aucune skill détectée. Créez-en une ci-dessous.",
            Locale::PtBr => "Nenhuma skill encontrada. Crie uma abaixo.",
        },
        TextKey::CreateSkillTitle => match locale {
            Locale::En => "New workspace skill",
            Locale::ZhCn => "新建项目技能",
            Locale::ZhTw => "新建專案技能",
            Locale::Ja => "新しいワークスペーススキル",
            Locale::Ko => "새 워크스페이스 스킬",
            Locale::De => "Neuer Projekt-Skill",
            Locale::Es => "Nueva skill del proyecto",
            Locale::Fr => "Nouvelle skill du projet",
            Locale::PtBr => "Nova skill do projeto",
        },
        TextKey::SkillNameLabel => match locale {
            Locale::En => "Skill name",
            Locale::ZhCn => "技能名称",
            Locale::ZhTw => "技能名稱",
            Locale::Ja => "スキル名",
            Locale::Ko => "스킬 이름",
            Locale::De => "Skill-Name",
            Locale::Es => "Nombre de la skill",
            Locale::Fr => "Nom de la skill",
            Locale::PtBr => "Nome da skill",
        },
        TextKey::SkillDescLabel => match locale {
            Locale::En => "Short description",
            Locale::ZhCn => "一句话说明",
            Locale::ZhTw => "一句話說明",
            Locale::Ja => "短い説明",
            Locale::Ko => "간단한 설명",
            Locale::De => "Kurzbeschreibung",
            Locale::Es => "Descripción breve",
            Locale::Fr => "Description courte",
            Locale::PtBr => "Descrição curta",
        },
        TextKey::SkillBodyLabel => match locale {
            Locale::En => "Instructions (Markdown)",
            Locale::ZhCn => "技能指令正文（Markdown）",
            Locale::ZhTw => "技能指令正文（Markdown）",
            Locale::Ja => "手順・指示（Markdown）",
            Locale::Ko => "지침 본문 (Markdown)",
            Locale::De => "Anweisungen (Markdown)",
            Locale::Es => "Instrucciones (Markdown)",
            Locale::Fr => "Instructions (Markdown)",
            Locale::PtBr => "Instruções (Markdown)",
        },
        TextKey::SaveSkill => match locale {
            Locale::En => "Save Skill",
            Locale::ZhCn => "保存技能",
            Locale::ZhTw => "儲存技能",
            Locale::Ja => "スキルを保存",
            Locale::Ko => "스킬 저장",
            Locale::De => "Skill speichern",
            Locale::Es => "Guardar skill",
            Locale::Fr => "Enregistrer la skill",
            Locale::PtBr => "Salvar skill",
        },
        TextKey::EnabledLabel => match locale {
            Locale::En => "Enabled",
            Locale::ZhCn => "已启用",
            Locale::ZhTw => "已啟用",
            Locale::Ja => "有効",
            Locale::Ko => "활성",
            Locale::De => "Aktiv",
            Locale::Es => "Activo",
            Locale::Fr => "Activé",
            Locale::PtBr => "Ativo",
        },
        TextKey::DisabledLabel => match locale {
            Locale::En => "Disabled",
            Locale::ZhCn => "已停用",
            Locale::ZhTw => "已停用",
            Locale::Ja => "無効",
            Locale::Ko => "비활성",
            Locale::De => "Deaktiviert",
            Locale::Es => "Desactivado",
            Locale::Fr => "Désactivé",
            Locale::PtBr => "Desativado",
        },
        TextKey::ImagePreviewFailed => match locale {
            Locale::En => "Image unavailable",
            Locale::ZhCn => "无法显示图片",
            Locale::ZhTw => "無法顯示圖片",
            Locale::Ja => "画像を表示できません",
            Locale::Ko => "이미지를 표시할 수 없습니다",
            Locale::De => "Bild nicht verfügbar",
            Locale::Es => "Imagen no disponible",
            Locale::Fr => "Image indisponible",
            Locale::PtBr => "Imagem indisponível",
        },
        TextKey::ImagePreviewTitle => match locale {
            Locale::En => "Image preview",
            Locale::ZhCn => "图片预览",
            Locale::ZhTw => "圖片預覽",
            Locale::Ja => "画像プレビュー",
            Locale::Ko => "이미지 미리보기",
            Locale::De => "Bildvorschau",
            Locale::Es => "Vista previa de imagen",
            Locale::Fr => "Aperçu de l'image",
            Locale::PtBr => "Pré-visualização da imagem",
        },
        TextKey::SubagentsTab => match locale {
            Locale::En => "Subagents",
            Locale::ZhCn => "子智能体",
            Locale::ZhTw => "子智慧體",
            Locale::Ja => "サブエージェント",
            Locale::Ko => "하위 에이전트",
            Locale::De => "Subagenten",
            Locale::Es => "Subagentes",
            Locale::Fr => "Sous-agents",
            Locale::PtBr => "Subagentes",
        },
        TextKey::ImportExternalMcp => match locale {
            Locale::En => "Import Claude / Cursor MCP",
            Locale::ZhCn => "从 Claude / Cursor 导入 MCP",
            Locale::ZhTw => "從 Claude / Cursor 匯入 MCP",
            Locale::Ja => "Claude / Cursor から MCP をインポート",
            Locale::Ko => "Claude / Cursor MCP 가져오기",
            Locale::De => "Aus Claude / Cursor importieren",
            Locale::Es => "Importar MCP de Claude / Cursor",
            Locale::Fr => "Importer MCP Claude / Cursor",
            Locale::PtBr => "Importar MCP Claude / Cursor",
        },
        TextKey::DeleteLabel => match locale {
            Locale::En => "Delete",
            Locale::ZhCn => "删除",
            Locale::ZhTw => "刪除",
            Locale::Ja => "削除",
            Locale::Ko => "삭제",
            Locale::De => "Löschen",
            Locale::Es => "Eliminar",
            Locale::Fr => "Supprimer",
            Locale::PtBr => "Excluir",
        },
        TextKey::EditLabel => match locale {
            Locale::En => "Edit",
            Locale::ZhCn => "编辑",
            Locale::ZhTw => "編輯",
            Locale::Ja => "編集",
            Locale::Ko => "편집",
            Locale::De => "Bearbeiten",
            Locale::Es => "Editar",
            Locale::Fr => "Modifier",
            Locale::PtBr => "Editar",
        },
        TextKey::BackgroundTasksTitle => match locale {
            Locale::En => "Background tasks",
            Locale::ZhCn => "后台任务",
            Locale::ZhTw => "背景工作",
            Locale::Ja => "バックグラウンドタスク",
            Locale::Ko => "백그라운드 작업",
            Locale::De => "Hintergrundaufgaben",
            Locale::Es => "Tareas en segundo plano",
            Locale::Fr => "Tâches d'arrière-plan",
            Locale::PtBr => "Tarefas em segundo plano",
        },
        TextKey::RunBgPlaceholder => match locale {
            Locale::En => "Run background command...",
            Locale::ZhCn => "输入后台运行命令…",
            Locale::ZhTw => "輸入背景執行命令…",
            Locale::Ja => "バックグラウンドコマンドを実行…",
            Locale::Ko => "백그라운드 명령 실행…",
            Locale::De => "Hintergrundbefehl ausführen…",
            Locale::Es => "Ejecutar comando en segundo plano…",
            Locale::Fr => "Exécuter une commande en arrière-plan…",
            Locale::PtBr => "Executar comando em segundo plano…",
        },
        TextKey::SlashBgDesc => match locale {
            Locale::En => "Start a background shell command in TaskDock",
            Locale::ZhCn => "在后台任务坞运行 Shell 命令",
            Locale::ZhTw => "在背景工作塢執行 Shell 命令",
            Locale::Ja => "TaskDock でバックグラウンドコマンドを実行",
            Locale::Ko => "TaskDock에서 백그라운드 명령 실행",
            Locale::De => "Hintergrundbefehl im TaskDock starten",
            Locale::Es => "Iniciar comando en segundo plano en TaskDock",
            Locale::Fr => "Lancer une commande en arrière-plan",
            Locale::PtBr => "Iniciar comando em segundo plano no TaskDock",
        },
        TextKey::TranscriptMatchesSection => match locale {
            Locale::En => "Transcript Matches",
            Locale::ZhCn => "对话正文匹配",
            Locale::ZhTw => "對話正文符合",
            Locale::Ja => "会話本文の一致",
            Locale::Ko => "대화 내용 일치",
            Locale::De => "Verlaufstreffer",
            Locale::Es => "Coincidencias en conversaciones",
            Locale::Fr => "Correspondances dans l'historique",
            Locale::PtBr => "Correspondências nas conversas",
        },
        TextKey::EstimatedCostLabel => match locale {
            Locale::En => "Est. cost",
            Locale::ZhCn => "预估费用",
            Locale::ZhTw => "預估費用",
            Locale::Ja => "推定コスト",
            Locale::Ko => "예상 비용",
            Locale::De => "Gesch. Kosten",
            Locale::Es => "Costo est.",
            Locale::Fr => "Coût est.",
            Locale::PtBr => "Custo est.",
        },
        TextKey::ReviewAllTurns => match locale {
            Locale::En => "All",
            Locale::ZhCn => "全部",
            Locale::ZhTw => "全部",
            Locale::Ja => "すべて",
            Locale::Ko => "전체",
            Locale::De => "Alle",
            Locale::Es => "Todos",
            Locale::Fr => "Tout",
            Locale::PtBr => "Todos",
        },
        TextKey::StorageCleanupTitle => match locale {
            Locale::En => "Storage & Cleanup",
            Locale::ZhCn => "存储与清理",
            Locale::ZhTw => "儲存與清理",
            Locale::Ja => "ストレージとクリーンアップ",
            Locale::Ko => "저장소 및 정리",
            Locale::De => "Speicher & Bereinigung",
            Locale::Es => "Almacenamiento y limpieza",
            Locale::Fr => "Stockage et nettoyage",
            Locale::PtBr => "Armazenamento e limpeza",
        },
        TextKey::ClearArchivedButton => match locale {
            Locale::En => "Clear archived sessions",
            Locale::ZhCn => "清理已归档会话",
            Locale::ZhTw => "清理已封存工作階段",
            Locale::Ja => "アーカイブ済みを削除",
            Locale::Ko => "보관된 세션 비우기",
            Locale::De => "Archivierte Sitzungen löschen",
            Locale::Es => "Limpiar sesiones archivadas",
            Locale::Fr => "Supprimer les sessions archivées",
            Locale::PtBr => "Limpar sessões arquivadas",
        },
        TextKey::PreviewMermaid => match locale {
            Locale::En => "Preview",
            Locale::ZhCn => "预览图表",
            Locale::ZhTw => "預覽圖表",
            Locale::Ja => "図をプレビュー",
            Locale::Ko => "다이어그램 미리보기",
            Locale::De => "Vorschau",
            Locale::Es => "Vista previa",
            Locale::Fr => "Aperçu",
            Locale::PtBr => "Visualizar",
        },
        TextKey::AddSubagent => match locale {
            Locale::En => "Save Subagent",
            Locale::ZhCn => "保存子代理",
            Locale::ZhTw => "儲存子代理",
            Locale::Ja => "サブエージェントを保存",
            Locale::Ko => "서브에이전트 저장",
            Locale::De => "Subagent speichern",
            Locale::Es => "Guardar subagente",
            Locale::Fr => "Enregistrer le sous-agent",
            Locale::PtBr => "Salvar subagente",
        },
        TextKey::SubagentModelLabel => match locale {
            Locale::En => "Preferred model (optional)",
            Locale::ZhCn => "优先模型（可选）",
            Locale::ZhTw => "優先模型（選填）",
            Locale::Ja => "優先モデル（任意）",
            Locale::Ko => "기본 모델 (선택)",
            Locale::De => "Bevorzugtes Modell (optional)",
            Locale::Es => "Modelo preferido (opcional)",
            Locale::Fr => "Modèle préféré (optionnel)",
            Locale::PtBr => "Modelo preferido (opcional)",
        },
        TextKey::SubagentFallbackLabel => match locale {
            Locale::En => "Fallback model (optional)",
            Locale::ZhCn => "回退模型（可选）",
            Locale::ZhTw => "備援模型（選填）",
            Locale::Ja => "フォールバックモデル（任意）",
            Locale::Ko => "대체 모델 (선택)",
            Locale::De => "Fallback-Modell (optional)",
            Locale::Es => "Modelo de respaldo (opcional)",
            Locale::Fr => "Modèle de secours (optionnel)",
            Locale::PtBr => "Modelo alternativo (opcional)",
        },
        TextKey::SubagentEmptyState => match locale {
            Locale::En => "No custom subagents configured yet.",
            Locale::ZhCn => "暂无自定义子代理，可在下方新增专属角色。",
            Locale::ZhTw => "尚無自訂子代理，可在下方新增專屬角色。",
            Locale::Ja => "カスタムサブエージェントはまだありません。",
            Locale::Ko => "구성된 사용자 지정 서브에이전트가 없습니다.",
            Locale::De => "Noch keine eigenen Subagenten konfiguriert.",
            Locale::Es => "Aún no hay subagentes personalizados.",
            Locale::Fr => "Aucun sous-agent personnalisé configuré.",
            Locale::PtBr => "Nenhum subagente personalizado configurado.",
        },
        TextKey::InspectWorkerLabel => match locale {
            Locale::En => "Inspect",
            Locale::ZhCn => "查看轨迹",
            Locale::ZhTw => "檢視軌跡",
            Locale::Ja => "詳細を見る",
            Locale::Ko => "자세히 보기",
            Locale::De => "Prüfen",
            Locale::Es => "Inspeccionar",
            Locale::Fr => "Inspecter",
            Locale::PtBr => "Inspecionar",
        },
        TextKey::ProjectsTab => match locale {
            Locale::En => "Projects",
            Locale::ZhCn => "项目",
            Locale::ZhTw => "專案",
            Locale::Ja => "プロジェクト",
            Locale::Ko => "프로젝트",
            Locale::De => "Projekte",
            Locale::Es => "Proyectos",
            Locale::Fr => "Projets",
            Locale::PtBr => "Projetos",
        },
        TextKey::ModeEditorMetadata => match locale {
            Locale::ZhCn => "模式",
            Locale::ZhTw => "模式",
            _ => "Mode",
        },
        TextKey::ModeEditorPrompt => match locale {
            Locale::ZhCn => "提示词",
            Locale::ZhTw => "提示詞",
            _ => "Prompt",
        },
        TextKey::ModeGroupBuiltIn => match locale {
            Locale::ZhCn => "内置模式（只读）",
            Locale::ZhTw => "內建模式（唯讀）",
            _ => "Built-in modes (read-only)",
        },
        TextKey::ModeGroupWorkspace => match locale {
            Locale::ZhCn => "工作区模式",
            Locale::ZhTw => "工作區模式",
            _ => "Workspace modes",
        },
        TextKey::ModeGroupUser => match locale {
            Locale::ZhCn => "用户模式（复制后编辑）",
            Locale::ZhTw => "使用者模式（複製後編輯）",
            _ => "User modes (duplicate to edit)",
        },
        TextKey::ModesTab => match locale {
            Locale::En => "Modes",
            Locale::ZhCn => "模式",
            Locale::ZhTw => "模式",
            Locale::Ja => "モード",
            Locale::Ko => "모드",
            Locale::De => "Modi",
            Locale::Es => "Modos",
            Locale::Fr => "Modes",
            Locale::PtBr => "Modos",
        },
        TextKey::NetworkSyncTab => match locale {
            Locale::En => "Network & Sync",
            Locale::ZhCn => "网络代理与同步",
            Locale::ZhTw => "網路代理與同步",
            Locale::Ja => "ネットワークと同期",
            Locale::Ko => "네트워크 및 동기화",
            Locale::De => "Netzwerk & Sync",
            Locale::Es => "Red y sincronización",
            Locale::Fr => "Réseau et synchro",
            Locale::PtBr => "Rede e sincronização",
        },
        TextKey::ProjectInstructionsTitle => match locale {
            Locale::En => "Loaded Instruction Files",
            Locale::ZhCn => "已加载的项目指令文件",
            Locale::ZhTw => "已載入的專案指令檔案",
            Locale::Ja => "読み込み済みの指示ファイル",
            Locale::Ko => "불러온 프로젝트 지침 파일",
            Locale::De => "Geladene Anweisungsdateien",
            Locale::Es => "Archivos de instrucciones cargados",
            Locale::Fr => "Fichiers d'instructions chargés",
            Locale::PtBr => "Arquivos de instruções carregados",
        },
        TextKey::GlobalInstructionsLabel => match locale {
            Locale::ZhCn => "全局指令",
            Locale::ZhTw => "全域指令",
            _ => "Global instructions",
        },
        TextKey::GlobalInstructionsHelp => match locale {
            Locale::ZhCn => {
                "保存到本机 settings.json，适用于所有项目；不会修改项目中的 AGENTS.md。"
            }
            Locale::ZhTw => {
                "儲存到本機 settings.json，適用於所有專案；不會變更專案內的 AGENTS.md。"
            }
            _ => {
                "Stored in local settings.json and applied across projects. This does not edit any project's AGENTS.md."
            }
        },
        TextKey::ProjectMemoryTitle => match locale {
            Locale::En => "Persistent Project Memory (.quench/MEMORY.md)",
            Locale::ZhCn => "项目持久化记忆（.quench/MEMORY.md）",
            Locale::ZhTw => "專案持久化記憶（.quench/MEMORY.md）",
            Locale::Ja => "プロジェクト永続メモリ (.quench/MEMORY.md)",
            Locale::Ko => "프로젝트 영구 메모리 (.quench/MEMORY.md)",
            Locale::De => "Persistenter Projektspeicher (.quench/MEMORY.md)",
            Locale::Es => "Memoria persistente (.quench/MEMORY.md)",
            Locale::Fr => "Mémoire persistante (.quench/MEMORY.md)",
            Locale::PtBr => "Memória persistente (.quench/MEMORY.md)",
        },
        TextKey::SaveMemory => match locale {
            Locale::En => "Save Memory",
            Locale::ZhCn => "保存项目记忆",
            Locale::ZhTw => "儲存專案記憶",
            Locale::Ja => "メモリを保存",
            Locale::Ko => "메모리 저장",
            Locale::De => "Speichern",
            Locale::Es => "Guardar memoria",
            Locale::Fr => "Enregistrer",
            Locale::PtBr => "Salvar memória",
        },
        TextKey::ModesEmptyState => match locale {
            Locale::En => "No custom modes yet. Create one below.",
            Locale::ZhCn => "暂无自定义模式，可在下方创建专属工作模式。",
            Locale::ZhTw => "尚無自訂模式，可在下方建立專屬工作模式。",
            Locale::Ja => "カスタムモードはまだありません。下から作成できます。",
            Locale::Ko => "사용자 정의 모드가 없습니다. 아래에서 만들어 보세요.",
            Locale::De => "Noch keine eigenen Modi. Unten einen erstellen.",
            Locale::Es => "Aún no hay modos personalizados. Crea uno abajo.",
            Locale::Fr => "Aucun mode personnalisé. Créez-en un ci-dessous.",
            Locale::PtBr => "Ainda não há modos personalizados. Crie um abaixo.",
        },
        TextKey::CreateModeTitle => match locale {
            Locale::En => "Create Workspace Mode (.quench/modes)",
            Locale::ZhCn => "新建工作区模式（.quench/modes）",
            Locale::ZhTw => "新增工作區模式（.quench/modes）",
            Locale::Ja => "ワークスペースモードを作成 (.quench/modes)",
            Locale::Ko => "워크스페이스 모드 만들기 (.quench/modes)",
            Locale::De => "Arbeitsbereichs-Modus erstellen",
            Locale::Es => "Crear modo de espacio de trabajo",
            Locale::Fr => "Créer un mode d'espace de travail",
            Locale::PtBr => "Criar modo do workspace",
        },
        TextKey::ModeReadOnlyLabel => match locale {
            Locale::En => "Read-only mode",
            Locale::ZhCn => "只读模式（禁止修改与执行命令）",
            Locale::ZhTw => "唯讀模式（禁止修改與執行命令）",
            Locale::Ja => "読み取り専用モード",
            Locale::Ko => "읽기 전용 모드",
            Locale::De => "Nur-Lesen-Modus",
            Locale::Es => "Modo de solo lectura",
            Locale::Fr => "Mode lecture seule",
            Locale::PtBr => "Modo somente leitura",
        },
        TextKey::ModeToolsLabel => match locale {
            Locale::En => "Allowed tools (comma-separated, optional)",
            Locale::ZhCn => "允许的工具白名单（逗号分隔，可选）",
            Locale::ZhTw => "允許的工具白名單（逗號分隔，選填）",
            Locale::Ja => "許可ツール（カンマ区切り・任意）",
            Locale::Ko => "허용 도구 (쉼표 구분, 선택)",
            Locale::De => "Erlaubte Werkzeuge (kommagetrennt, optional)",
            Locale::Es => "Herramientas permitidas (opcional)",
            Locale::Fr => "Outils autorisés (optionnel)",
            Locale::PtBr => "Ferramentas permitidas (opcional)",
        },
        TextKey::SaveMode => match locale {
            Locale::En => "Save Mode",
            Locale::ZhCn => "保存模式",
            Locale::ZhTw => "儲存模式",
            Locale::Ja => "モードを保存",
            Locale::Ko => "모드 저장",
            Locale::De => "Modus speichern",
            Locale::Es => "Guardar modo",
            Locale::Fr => "Enregistrer le mode",
            Locale::PtBr => "Salvar modo",
        },
        TextKey::ActivateMode => match locale {
            Locale::En => "Use Mode",
            Locale::ZhCn => "启用模式",
            Locale::ZhTw => "啟用模式",
            Locale::Ja => "適用",
            Locale::Ko => "적용",
            Locale::De => "Aktivieren",
            Locale::Es => "Usar modo",
            Locale::Fr => "Activer",
            Locale::PtBr => "Usar modo",
        },
        TextKey::NetworkProxyTitle => match locale {
            Locale::En => "HTTP / SOCKS5 Proxy",
            Locale::ZhCn => "HTTP / SOCKS5 网络代理",
            Locale::ZhTw => "HTTP / SOCKS5 網路代理",
            Locale::Ja => "HTTP / SOCKS5 プロキシ",
            Locale::Ko => "HTTP / SOCKS5 프록시",
            Locale::De => "HTTP / SOCKS5-Proxy",
            Locale::Es => "Proxy HTTP / SOCKS5",
            Locale::Fr => "Proxy HTTP / SOCKS5",
            Locale::PtBr => "Proxy HTTP / SOCKS5",
        },
        TextKey::ProxyUrlLabel => match locale {
            Locale::En => "Proxy URL",
            Locale::ZhCn => "代理地址",
            Locale::ZhTw => "代理位址",
            Locale::Ja => "プロキシ URL",
            Locale::Ko => "프록시 URL",
            Locale::De => "Proxy-URL",
            Locale::Es => "URL del proxy",
            Locale::Fr => "URL du proxy",
            Locale::PtBr => "URL do proxy",
        },
        TextKey::ProxyBypassLabel => match locale {
            Locale::En => "Bypass hosts (NO_PROXY)",
            Locale::ZhCn => "跳过代理主机（NO_PROXY）",
            Locale::ZhTw => "略過代理主機（NO_PROXY）",
            Locale::Ja => "除外ホスト (NO_PROXY)",
            Locale::Ko => "우회 호스트 (NO_PROXY)",
            Locale::De => "Umgehungs-Hosts (NO_PROXY)",
            Locale::Es => "Excluir hosts (NO_PROXY)",
            Locale::Fr => "Hôtes exclus (NO_PROXY)",
            Locale::PtBr => "Ignorar hosts (NO_PROXY)",
        },
        TextKey::SaveProxy => match locale {
            Locale::En => "Save Proxy",
            Locale::ZhCn => "保存代理设置",
            Locale::ZhTw => "儲存代理設定",
            Locale::Ja => "プロキシを保存",
            Locale::Ko => "프록시 저장",
            Locale::De => "Proxy speichern",
            Locale::Es => "Guardar proxy",
            Locale::Fr => "Enregistrer le proxy",
            Locale::PtBr => "Salvar proxy",
        },
        TextKey::CredentialVaultTitle => match locale {
            Locale::En => "Local Encrypted Credential Vault",
            Locale::ZhCn => "本地加密凭据库",
            Locale::ZhTw => "本機加密憑證庫",
            Locale::Ja => "ローカル暗号化認証情報ストア",
            Locale::Ko => "로컬 암호화 자격 증명 저장소",
            Locale::De => "Lokaler verschlüsselter Tresor",
            Locale::Es => "Bóveda local cifrada de credenciales",
            Locale::Fr => "Coffre-fort local chiffré",
            Locale::PtBr => "Cofre local criptografado",
        },
        TextKey::CredentialVaultDesc => match locale {
            Locale::En => {
                "Seal API keys into credentials.vault ($VAULT:<id>) instead of plaintext JSON."
            }
            Locale::ZhCn => {
                "将 API Key 加密存入本地 credentials.vault，settings.json 仅保留 $VAULT 占位符。"
            }
            Locale::ZhTw => {
                "將 API Key 加密存入本機 credentials.vault，settings.json 僅保留 $VAULT 佔位符。"
            }
            Locale::Ja => "API キーを暗号化して credentials.vault に保存し、平文の露出を防ぎます。",
            Locale::Ko => "API 키를 평문 JSON 대신 암호화된 credentials.vault에 보관합니다.",
            Locale::De => {
                "API-Schlüssel verschlüsselt in credentials.vault statt im Klartext speichern."
            }
            Locale::Es => {
                "Guarda las claves API cifradas en credentials.vault en lugar de texto plano."
            }
            Locale::Fr => "Chiffre les clés API dans credentials.vault au lieu du JSON en clair.",
            Locale::PtBr => "Armazena chaves de API criptografadas em credentials.vault.",
        },
        TextKey::EncryptedSyncTitle => match locale {
            Locale::En => "Encrypted Config Sync & Backup",
            Locale::ZhCn => "加密配置同步与备份",
            Locale::ZhTw => "加密設定同步與備份",
            Locale::Ja => "暗号化設定同期・バックアップ",
            Locale::Ko => "암호화 설정 동기화 및 백업",
            Locale::De => "Verschlüsselte Synchronisierung & Sicherung",
            Locale::Es => "Sincronización cifrada y respaldo",
            Locale::Fr => "Synchronisation chiffrée et sauvegarde",
            Locale::PtBr => "Sincronização criptografada e backup",
        },
        TextKey::SyncPathLabel => match locale {
            Locale::En => "Sync vault file path (e.g. OneDrive / Dropbox / iCloud)",
            Locale::ZhCn => "同步文件路径（可指向 OneDrive / Dropbox / iCloud 文件夹）",
            Locale::ZhTw => "同步檔案路徑（可指向 OneDrive / Dropbox / iCloud 資料夾）",
            Locale::Ja => "同期ファイルパス (OneDrive / Dropbox / iCloud 等)",
            Locale::Ko => "동기화 파일 경로 (OneDrive / Dropbox / iCloud 등)",
            Locale::De => "Sync-Dateipfad (z. B. OneDrive / Dropbox / iCloud)",
            Locale::Es => "Ruta de archivo sincronizado (OneDrive / Dropbox / iCloud)",
            Locale::Fr => "Chemin du fichier synchronisé (OneDrive / Dropbox / iCloud)",
            Locale::PtBr => "Caminho do arquivo de sincronização (OneDrive / Dropbox / iCloud)",
        },
        TextKey::SyncPassphraseLabel => match locale {
            Locale::En => "Encryption passphrase",
            Locale::ZhCn => "加密口令",
            Locale::ZhTw => "加密口令",
            Locale::Ja => "暗号化パスフレーズ",
            Locale::Ko => "암호화 암호문",
            Locale::De => "Verschlüsselungs-Passphrase",
            Locale::Es => "Frase de cifrado",
            Locale::Fr => "Phrase secrète de chiffrement",
            Locale::PtBr => "Frase-senha de criptografia",
        },
        TextKey::SyncPushButton => match locale {
            Locale::En => "Push Encrypted",
            Locale::ZhCn => "加密推送",
            Locale::ZhTw => "加密推送",
            Locale::Ja => "暗号化して書き出し",
            Locale::Ko => "암호화 내보내기",
            Locale::De => "Verschlüsselt senden",
            Locale::Es => "Enviar cifrado",
            Locale::Fr => "Envoyer chiffré",
            Locale::PtBr => "Enviar criptografado",
        },
        TextKey::SyncPullButton => match locale {
            Locale::En => "Pull & Restore",
            Locale::ZhCn => "解密拉取并恢复",
            Locale::ZhTw => "解密拉取並還原",
            Locale::Ja => "復号して復元",
            Locale::Ko => "복호화 불러오기",
            Locale::De => "Abrufen & wiederherstellen",
            Locale::Es => "Descargar y restaurar",
            Locale::Fr => "Récupérer et restaurer",
            Locale::PtBr => "Baixar e restaurar",
        },
        TextKey::AutomationRemoteTab => match locale {
            Locale::En => "Automation & Remote",
            Locale::ZhCn => "定时任务与远程",
            Locale::ZhTw => "排程與遠端",
            Locale::Ja => "自動化とリモート",
            Locale::Ko => "자동화 및 원격",
            Locale::De => "Automatisierung & Remote",
            Locale::Es => "Automatización y remoto",
            Locale::Fr => "Automatisation et distant",
            Locale::PtBr => "Automação e remoto",
        },
        TextKey::ScheduledTasksTitle => match locale {
            Locale::En => "Scheduled Tasks",
            Locale::ZhCn => "定时巡检任务",
            Locale::ZhTw => "定時排程工作",
            Locale::Ja => "定期タスク",
            Locale::Ko => "예약된 작업",
            Locale::De => "Geplante Aufgaben",
            Locale::Es => "Tareas programadas",
            Locale::Fr => "Tâches planifiées",
            Locale::PtBr => "Tarefas agendadas",
        },
        TextKey::ScheduledEmptyState => match locale {
            Locale::En => "No scheduled tasks yet.",
            Locale::ZhCn => "暂无定时任务，可在下方添加周期性自动执行任务。",
            Locale::ZhTw => "尚無排程工作，可在下方新增週期性自動工作。",
            Locale::Ja => "定期タスクはまだありません。",
            Locale::Ko => "예약된 작업이 없습니다.",
            Locale::De => "Noch keine geplanten Aufgaben.",
            Locale::Es => "Aún no hay tareas programadas.",
            Locale::Fr => "Aucune tâche planifiée.",
            Locale::PtBr => "Nenhuma tarefa agendada ainda.",
        },
        TextKey::IntervalMinutesLabel => match locale {
            Locale::En => "Interval (minutes)",
            Locale::ZhCn => "间隔（分钟）",
            Locale::ZhTw => "間隔（分鐘）",
            Locale::Ja => "間隔（分）",
            Locale::Ko => "간격 (분)",
            Locale::De => "Intervall (Minuten)",
            Locale::Es => "Intervalo (minutos)",
            Locale::Fr => "Intervalle (minutes)",
            Locale::PtBr => "Intervalo (minutos)",
        },
        TextKey::AddScheduledTask => match locale {
            Locale::En => "Add Task",
            Locale::ZhCn => "添加定时任务",
            Locale::ZhTw => "新增排程",
            Locale::Ja => "タスクを追加",
            Locale::Ko => "작업 추가",
            Locale::De => "Aufgabe hinzufügen",
            Locale::Es => "Agregar tarea",
            Locale::Fr => "Ajouter une tâche",
            Locale::PtBr => "Adicionar tarefa",
        },
        TextKey::RunNowLabel => match locale {
            Locale::En => "Run Now",
            Locale::ZhCn => "立即运行",
            Locale::ZhTw => "立即執行",
            Locale::Ja => "今すぐ実行",
            Locale::Ko => "지금 실행",
            Locale::De => "Jetzt starten",
            Locale::Es => "Ejecutar ahora",
            Locale::Fr => "Exécuter",
            Locale::PtBr => "Executar agora",
        },
        TextKey::LanWebUiTitle => match locale {
            Locale::En => "LAN WebUI & Pairing",
            Locale::ZhCn => "局域网 WebUI 与配对",
            Locale::ZhTw => "區域網路 WebUI 與配對",
            Locale::Ja => "LAN WebUI とペアリング",
            Locale::Ko => "LAN WebUI 및 페어링",
            Locale::De => "LAN-WebUI & Kopplung",
            Locale::Es => "WebUI LAN y emparejamiento",
            Locale::Fr => "WebUI LAN et appairage",
            Locale::PtBr => "WebUI LAN e pareamento",
        },
        TextKey::WebUiPortLabel => match locale {
            Locale::En => "Port",
            Locale::ZhCn => "监听端口",
            Locale::ZhTw => "監聽埠",
            Locale::Ja => "ポート",
            Locale::Ko => "포트",
            Locale::De => "Port",
            Locale::Es => "Puerto",
            Locale::Fr => "Port",
            Locale::PtBr => "Porta",
        },
        TextKey::WebUiAllowLan => match locale {
            Locale::En => "Allow LAN Access",
            Locale::ZhCn => "允许局域网访问",
            Locale::ZhTw => "允許區域網路存取",
            Locale::Ja => "LAN アクセスを許可",
            Locale::Ko => "LAN 접근 허용",
            Locale::De => "LAN-Zugriff erlauben",
            Locale::Es => "Permitir acceso LAN",
            Locale::Fr => "Autoriser l'accès LAN",
            Locale::PtBr => "Permitir acesso LAN",
        },
        TextKey::WebUiAllowLanHint => match locale {
            Locale::En => {
                "Off binds 127.0.0.1 only. On binds 0.0.0.0 for phones and other LAN devices."
            }
            Locale::ZhCn => {
                "关闭时仅绑定 127.0.0.1（本机）；开启后绑定 0.0.0.0，支持手机等局域网设备访问。"
            }
            Locale::ZhTw => {
                "關閉時僅綁定 127.0.0.1（本機）；開啟後綁定 0.0.0.0，支援手機等區域網路裝置存取。"
            }
            Locale::Ja => {
                "オフ時は 127.0.0.1 のみ、オン時は 0.0.0.0 で LAN 内の端末から接続できます。"
            }
            Locale::Ko => "끄면 127.0.0.1만, 켜면 0.0.0.0으로 LAN 기기에서 접속할 수 있습니다.",
            Locale::De => "Aus bindet nur 127.0.0.1. Ein bindet 0.0.0.0 für Geräte im LAN.",
            Locale::Es => {
                "Desactivado solo escucha en 127.0.0.1. Activado escucha en 0.0.0.0 para la red local."
            }
            Locale::Fr => {
                "Désactivé : 127.0.0.1 uniquement. Activé : 0.0.0.0 pour les appareils du LAN."
            }
            Locale::PtBr => {
                "Desativado vincula apenas 127.0.0.1. Ativado vincula 0.0.0.0 para a rede local."
            }
        },
        TextKey::WebUiLocalOnly => match locale {
            Locale::En => "Local only (127.0.0.1)",
            Locale::ZhCn => "仅本机 (127.0.0.1)",
            Locale::ZhTw => "僅本機 (127.0.0.1)",
            Locale::Ja => "ローカルのみ (127.0.0.1)",
            Locale::Ko => "로컬 전용 (127.0.0.1)",
            Locale::De => "Nur lokal (127.0.0.1)",
            Locale::Es => "Solo local (127.0.0.1)",
            Locale::Fr => "Local uniquement (127.0.0.1)",
            Locale::PtBr => "Apenas local (127.0.0.1)",
        },
        TextKey::WebUiLanEnabled => match locale {
            Locale::En => "LAN enabled (0.0.0.0)",
            Locale::ZhCn => "局域网已开启 (0.0.0.0)",
            Locale::ZhTw => "區域網路已開啟 (0.0.0.0)",
            Locale::Ja => "LAN 有効 (0.0.0.0)",
            Locale::Ko => "LAN 활성화됨 (0.0.0.0)",
            Locale::De => "LAN aktiviert (0.0.0.0)",
            Locale::Es => "LAN habilitado (0.0.0.0)",
            Locale::Fr => "LAN activé (0.0.0.0)",
            Locale::PtBr => "LAN ativado (0.0.0.0)",
        },
        TextKey::WebUiRotateCode => match locale {
            Locale::En => "Rotate code",
            Locale::ZhCn => "刷新配对码",
            Locale::ZhTw => "重新產生配對碼",
            Locale::Ja => "コードを更新",
            Locale::Ko => "코드 새로고침",
            Locale::De => "Code erneuern",
            Locale::Es => "Renovar código",
            Locale::Fr => "Renouveler",
            Locale::PtBr => "Novo código",
        },
        TextKey::WebUiOpenLocal => match locale {
            Locale::En => "Open",
            Locale::ZhCn => "打开",
            Locale::ZhTw => "開啟",
            Locale::Ja => "開く",
            Locale::Ko => "열기",
            Locale::De => "Öffnen",
            Locale::Es => "Abrir",
            Locale::Fr => "Ouvrir",
            Locale::PtBr => "Abrir",
        },
        TextKey::WebUiRevokeDevice => match locale {
            Locale::En => "Revoke",
            Locale::ZhCn => "吊销",
            Locale::ZhTw => "撤銷",
            Locale::Ja => "取り消し",
            Locale::Ko => "해제",
            Locale::De => "Widerrufen",
            Locale::Es => "Revocar",
            Locale::Fr => "Révoquer",
            Locale::PtBr => "Revogar",
        },
        TextKey::WebUiCanApprove => match locale {
            Locale::En => "Approve",
            Locale::ZhCn => "可审批",
            Locale::ZhTw => "可核准",
            Locale::Ja => "承認可",
            Locale::Ko => "승인 가능",
            Locale::De => "Genehmigen",
            Locale::Es => "Aprobar",
            Locale::Fr => "Approuver",
            Locale::PtBr => "Aprovar",
        },
        TextKey::WebUiPasswordLabel => match locale {
            Locale::En => "Fixed password (optional)",
            Locale::ZhCn => "固定登录密码（可选）",
            Locale::ZhTw => "固定登入密碼（選填）",
            Locale::Ja => "固定パスワード（任意）",
            Locale::Ko => "고정 비밀번호 (선택)",
            Locale::De => "Festes Passwort (optional)",
            Locale::Es => "Contraseña fija (opcional)",
            Locale::Fr => "Mot de passe fixe (optionnel)",
            Locale::PtBr => "Senha fixa (opcional)",
        },
        TextKey::WebUiPasswordHint => match locale {
            Locale::En => {
                "Letters, digits, symbols, and Unicode are supported. Stored as a salted hash."
            }
            Locale::ZhCn => "支持字母、数字、符号及中文等任意字符，仅以加盐哈希安全保存。",
            Locale::ZhTw => "支援字母、數字、符號與中文等任意字元，僅以加鹽雜湊安全儲存。",
            Locale::Ja => "英数字・記号・Unicode が使えます。ソルト付きハッシュで保存します。",
            Locale::Ko => "문자, 숫자, 기호, 유니코드를 모두 지원하며 솔트 해시로 저장됩니다.",
            Locale::De => {
                "Buchstaben, Ziffern, Symbole und Unicode. Als gesalzener Hash gespeichert."
            }
            Locale::Es => {
                "Admite letras, números, símbolos y Unicode. Se guarda como hash con sal."
            }
            Locale::Fr => "Lettres, chiffres, symboles et Unicode. Stocké en hachage salé.",
            Locale::PtBr => "Aceita letras, números, símbolos e Unicode. Salvo como hash com sal.",
        },
        TextKey::WebUiPasswordSave => match locale {
            Locale::En => "Save password",
            Locale::ZhCn => "保存密码",
            Locale::ZhTw => "儲存密碼",
            Locale::Ja => "パスワードを保存",
            Locale::Ko => "비밀번호 저장",
            Locale::De => "Passwort speichern",
            Locale::Es => "Guardar contraseña",
            Locale::Fr => "Enregistrer",
            Locale::PtBr => "Salvar senha",
        },
        TextKey::WebUiPasswordClear => match locale {
            Locale::En => "Clear",
            Locale::ZhCn => "清除",
            Locale::ZhTw => "清除",
            Locale::Ja => "クリア",
            Locale::Ko => "지우기",
            Locale::De => "Löschen",
            Locale::Es => "Limpiar",
            Locale::Fr => "Effacer",
            Locale::PtBr => "Limpar",
        },
        TextKey::WebUiPasswordSetBadge => match locale {
            Locale::En => "Password enabled",
            Locale::ZhCn => "已设置固定密码",
            Locale::ZhTw => "已設定固定密碼",
            Locale::Ja => "固定パスワード有効",
            Locale::Ko => "고정 비밀번호 설정됨",
            Locale::De => "Passwort aktiv",
            Locale::Es => "Contraseña activa",
            Locale::Fr => "Mot de passe actif",
            Locale::PtBr => "Senha ativa",
        },
        TextKey::WebUiReadOnly => match locale {
            Locale::En => "Read only",
            Locale::ZhCn => "只读",
            Locale::ZhTw => "唯讀",
            Locale::Ja => "読み取り専用",
            Locale::Ko => "읽기 전용",
            Locale::De => "Nur lesen",
            Locale::Es => "Solo lectura",
            Locale::Fr => "Lecture seule",
            Locale::PtBr => "Somente leitura",
        },
        TextKey::StartWebUi => match locale {
            Locale::En => "Start WebUI",
            Locale::ZhCn => "启动 WebUI",
            Locale::ZhTw => "啟動 WebUI",
            Locale::Ja => "WebUI を開始",
            Locale::Ko => "WebUI 시작",
            Locale::De => "WebUI starten",
            Locale::Es => "Iniciar WebUI",
            Locale::Fr => "Démarrer WebUI",
            Locale::PtBr => "Iniciar WebUI",
        },
        TextKey::StopWebUi => match locale {
            Locale::En => "Stop WebUI",
            Locale::ZhCn => "停止 WebUI",
            Locale::ZhTw => "停止 WebUI",
            Locale::Ja => "WebUI を停止",
            Locale::Ko => "WebUI 중지",
            Locale::De => "WebUI stoppen",
            Locale::Es => "Detener WebUI",
            Locale::Fr => "Arrêter WebUI",
            Locale::PtBr => "Parar WebUI",
        },
        TextKey::CopyPairingUrl => match locale {
            Locale::En => "Copy URL",
            Locale::ZhCn => "复制配对链接",
            Locale::ZhTw => "複製配對連結",
            Locale::Ja => "URL をコピー",
            Locale::Ko => "URL 복사",
            Locale::De => "URL kopieren",
            Locale::Es => "Copiar URL",
            Locale::Fr => "Copier l'URL",
            Locale::PtBr => "Copiar URL",
        },
        TextKey::RemoteHostsTitle => match locale {
            Locale::En => "Remote SSH Hosts",
            Locale::ZhCn => "远程 SSH 主机",
            Locale::ZhTw => "遠端 SSH 主機",
            Locale::Ja => "リモート SSH ホスト",
            Locale::Ko => "원격 SSH 호스트",
            Locale::De => "Remote-SSH-Hosts",
            Locale::Es => "Hosts SSH remotos",
            Locale::Fr => "Hôtes SSH distants",
            Locale::PtBr => "Hosts SSH remotos",
        },
        TextKey::RemoteEmptyState => match locale {
            Locale::En => "No remote SSH hosts configured yet.",
            Locale::ZhCn => "暂无远程 SSH 主机。",
            Locale::ZhTw => "尚無遠端 SSH 主機。",
            Locale::Ja => "リモート SSH ホストはまだありません。",
            Locale::Ko => "구성된 원격 SSH 호스트가 없습니다.",
            Locale::De => "Noch keine Remote-SSH-Hosts konfiguriert.",
            Locale::Es => "Aún no hay hosts SSH remotos.",
            Locale::Fr => "Aucun hôte SSH distant configuré.",
            Locale::PtBr => "Nenhum host SSH remoto configurado.",
        },
        TextKey::RemoteHostLabel => match locale {
            Locale::En => "Host / IP",
            Locale::ZhCn => "主机地址 / IP",
            Locale::ZhTw => "主機位址 / IP",
            Locale::Ja => "ホスト / IP",
            Locale::Ko => "호스트 / IP",
            Locale::De => "Host / IP",
            Locale::Es => "Host / IP",
            Locale::Fr => "Hôte / IP",
            Locale::PtBr => "Host / IP",
        },
        TextKey::RemoteUserLabel => match locale {
            Locale::En => "Username",
            Locale::ZhCn => "用户名",
            Locale::ZhTw => "使用者名稱",
            Locale::Ja => "ユーザー名",
            Locale::Ko => "사용자 이름",
            Locale::De => "Benutzername",
            Locale::Es => "Usuario",
            Locale::Fr => "Utilisateur",
            Locale::PtBr => "Usuário",
        },
        TextKey::RemotePortLabel => match locale {
            Locale::En => "SSH Port",
            Locale::ZhCn => "SSH 端口",
            Locale::ZhTw => "SSH 埠",
            Locale::Ja => "SSH ポート",
            Locale::Ko => "SSH 포트",
            Locale::De => "SSH-Port",
            Locale::Es => "Puerto SSH",
            Locale::Fr => "Port SSH",
            Locale::PtBr => "Porta SSH",
        },
        TextKey::AddRemoteHost => match locale {
            Locale::En => "Add Host",
            Locale::ZhCn => "添加主机",
            Locale::ZhTw => "新增主機",
            Locale::Ja => "ホストを追加",
            Locale::Ko => "호스트 추가",
            Locale::De => "Host hinzufügen",
            Locale::Es => "Agregar host",
            Locale::Fr => "Ajouter un hôte",
            Locale::PtBr => "Adicionar host",
        },
        TextKey::TestSshLabel => match locale {
            Locale::En => "Test SSH",
            Locale::ZhCn => "测试连接",
            Locale::ZhTw => "測試連線",
            Locale::Ja => "SSH テスト",
            Locale::Ko => "SSH 테스트",
            Locale::De => "SSH testen",
            Locale::Es => "Probar SSH",
            Locale::Fr => "Tester SSH",
            Locale::PtBr => "Testar SSH",
        },
        TextKey::SlashImagineDesc => match locale {
            Locale::En => "Generate an AI image into .quench/generated/",
            Locale::ZhCn => "调用 AI 生成图片并保存到 .quench/generated/",
            Locale::ZhTw => "呼叫 AI 產生圖片並儲存到 .quench/generated/",
            Locale::Ja => "AI 画像を生成して .quench/generated/ に保存",
            Locale::Ko => "AI 이미지를 생성하여 .quench/generated/에 저장",
            Locale::De => "KI-Bild in .quench/generated/ erzeugen",
            Locale::Es => "Generar imagen IA en .quench/generated/",
            Locale::Fr => "Générer une image IA dans .quench/generated/",
            Locale::PtBr => "Gerar imagem IA em .quench/generated/",
        },
        TextKey::SlashVoiceDesc => match locale {
            Locale::En => "Transcribe an audio file (Whisper) into the composer",
            Locale::ZhCn => "选择语音文件并转录文字到输入框",
            Locale::ZhTw => "選擇語音檔並轉錄文字到輸入框",
            Locale::Ja => "音声ファイルを文字起こしして入力欄へ挿入",
            Locale::Ko => "오디오 파일을 텍스트로 변환해 입력창에 삽입",
            Locale::De => "Audiodatei transkribieren und einfügen",
            Locale::Es => "Transcribir archivo de audio al compositor",
            Locale::Fr => "Transcrire un fichier audio dans la saisie",
            Locale::PtBr => "Transcrever arquivo de áudio para o compositor",
        },
        TextKey::VoiceTranscribeTip => match locale {
            Locale::En => "Voice / audio transcription (Whisper)",
            Locale::ZhCn => "语音输入 / 音频转文字 (Whisper)",
            Locale::ZhTw => "語音輸入 / 音訊轉文字 (Whisper)",
            Locale::Ja => "音声入力・文字起こし (Whisper)",
            Locale::Ko => "음성 입력 / 오디오 텍스트 변환 (Whisper)",
            Locale::De => "Spracheingabe / Transkription (Whisper)",
            Locale::Es => "Entrada de voz / transcripción (Whisper)",
            Locale::Fr => "Entrée vocale / transcription (Whisper)",
            Locale::PtBr => "Entrada de voz / transcrição (Whisper)",
        },
        TextKey::PreviewWidgetLabel => match locale {
            Locale::En => "Preview",
            Locale::ZhCn => "实时预览",
            Locale::ZhTw => "即時預覽",
            Locale::Ja => "プレビュー",
            Locale::Ko => "미리보기",
            Locale::De => "Vorschau",
            Locale::Es => "Vista previa",
            Locale::Fr => "Aperçu",
            Locale::PtBr => "Visualizar",
        },
        TextKey::NotificationsTitle => match locale {
            Locale::En => "Desktop & Tray Notifications",
            Locale::ZhCn => "系统托盘与桌面通知",
            Locale::ZhTw => "系統匣與桌面通知",
            Locale::Ja => "デスクトップ・トレイ通知",
            Locale::Ko => "데스크톱 및 트레이 알림",
            Locale::De => "Desktop- & Tray-Benachrichtigungen",
            Locale::Es => "Notificaciones de escritorio",
            Locale::Fr => "Notifications bureau et barre d'état",
            Locale::PtBr => "Notificações da área de trabalho",
        },
        TextKey::NotificationsDesc => match locale {
            Locale::En => "Notify via system tray when background approvals or turns finish.",
            Locale::ZhCn => "当后台会话需要审批或任务完成时发送系统原生通知。",
            Locale::ZhTw => "當背景工作階段需要核准或完成時發送系統通知。",
            Locale::Ja => "承認待ちやバックグラウンド完了時に OS 通知を表示します。",
            Locale::Ko => "백그라운드 승인 요청 또는 작업 완료 시 시스템 알림을 보냅니다.",
            Locale::De => "Benachrichtigt bei Hintergrund-Freigaben oder fertigen Durchläufen.",
            Locale::Es => "Notifica cuando las aprobaciones o turnos en segundo plano terminen.",
            Locale::Fr => "Notifie lorsqu'une approbation ou une tâche d'arrière-plan se termine.",
            Locale::PtBr => "Notifica quando aprovações ou tarefas em segundo plano terminarem.",
        },
        TextKey::TestNotificationBtn => match locale {
            Locale::En => "Test Notification",
            Locale::ZhCn => "发送测试通知",
            Locale::ZhTw => "發送測試通知",
            Locale::Ja => "通知テスト",
            Locale::Ko => "알림 테스트",
            Locale::De => "Testbenachrichtigung",
            Locale::Es => "Probar notificación",
            Locale::Fr => "Tester la notification",
            Locale::PtBr => "Testar notificação",
        },
        TextKey::AgentGuideOpen => match locale {
            Locale::En => "Read guide",
            Locale::ZhCn => "阅读手册",
            Locale::ZhTw => "閱讀手冊",
            Locale::Ja => "ガイドを読む",
            Locale::Ko => "안내서 읽기",
            Locale::De => "Handbuch lesen",
            Locale::Es => "Leer guía",
            Locale::Fr => "Lire le guide",
            Locale::PtBr => "Ler guia",
        },
        TextKey::AgentGuideTitle => match locale {
            Locale::En => "AI operations guide",
            Locale::ZhCn => "AI 操作手册",
            Locale::ZhTw => "AI 操作手冊",
            Locale::Ja => "AI 操作ガイド",
            Locale::Ko => "AI 사용 안내서",
            Locale::De => "KI-Bedienhandbuch",
            Locale::Es => "Guía de operaciones de IA",
            Locale::Fr => "Guide de pilotage IA",
            Locale::PtBr => "Guia de operações da IA",
        },
        TextKey::AgentGuideCopy => match locale {
            Locale::En => "Copy instructions for AI",
            Locale::ZhCn => "复制给 AI",
            Locale::ZhTw => "複製給 AI",
            Locale::Ja => "AI への指示をコピー",
            Locale::Ko => "AI 지침 복사",
            Locale::De => "Anweisung für KI kopieren",
            Locale::Es => "Copiar instrucción para IA",
            Locale::Fr => "Copier la consigne pour l’IA",
            Locale::PtBr => "Copiar instrução para IA",
        },
        TextKey::AgentGuideReview => match locale {
            Locale::En => "Review preference proposal",
            Locale::ZhCn => "审核设置提案",
            Locale::ZhTw => "審核設定提案",
            Locale::Ja => "設定変更案を確認",
            Locale::Ko => "설정 변경안 검토",
            Locale::De => "Änderungsvorschlag prüfen",
            Locale::Es => "Revisar cambio propuesto",
            Locale::Fr => "Vérifier la proposition",
            Locale::PtBr => "Revisar alteração proposta",
        },
        TextKey::AgentGuideApply => match locale {
            Locale::En => "Apply change",
            Locale::ZhCn => "应用更改",
            Locale::ZhTw => "套用變更",
            Locale::Ja => "変更を適用",
            Locale::Ko => "변경 적용",
            Locale::De => "Änderung anwenden",
            Locale::Es => "Aplicar cambio",
            Locale::Fr => "Appliquer",
            Locale::PtBr => "Aplicar alteração",
        },
        TextKey::AgentGuideDefaultModelScope => match locale {
            Locale::En => "Current provider · default for new sessions",
            Locale::ZhCn => "当前供应商 · 新会话默认模型",
            Locale::ZhTw => "目前供應商 · 新工作階段預設模型",
            Locale::Ja => "現在のプロバイダー・新しいセッションの既定モデル",
            Locale::Ko => "현재 공급자 · 새 세션의 기본 모델",
            Locale::De => "Aktueller Anbieter · Standard für neue Sitzungen",
            Locale::Es => "Proveedor actual · modelo predeterminado de sesiones nuevas",
            Locale::Fr => "Fournisseur actuel · modèle par défaut des nouvelles sessions",
            Locale::PtBr => "Provedor atual · modelo padrão para novas sessões",
        },
        TextKey::AgentGuideScope => match locale {
            Locale::En => "Application-wide · all sessions",
            Locale::ZhCn => "应用级 · 所有会话",
            Locale::ZhTw => "應用程式層級 · 所有工作階段",
            Locale::Ja => "アプリ全体・すべてのセッション",
            Locale::Ko => "앱 전체 · 모든 세션",
            Locale::De => "App-weit · alle Sitzungen",
            Locale::Es => "Toda la app · todas las sesiones",
            Locale::Fr => "Toute l’application · toutes les sessions",
            Locale::PtBr => "Aplicativo inteiro · todas as sessões",
        },
        TextKey::AgentGuideHint => match locale {
            Locale::En => {
                "Read on demand. Copying exports a reference into this project; nothing is sent to the AI."
            }
            Locale::ZhCn => "仅按需阅读。复制时会将手册导出到当前项目，不会向 AI 发送内容。",
            Locale::ZhTw => "僅按需閱讀。複製時會將手冊匯出至目前專案，不會傳送內容給 AI。",
            Locale::Ja => {
                "必要な時のみ参照。コピーすると現在のプロジェクトに保存され、AI には送信されません。"
            }
            Locale::Ko => {
                "필요할 때만 읽습니다. 복사하면 현재 프로젝트에 저장되며 AI에 전송되지 않습니다."
            }
            Locale::De => {
                "Nur bei Bedarf. Kopieren exportiert das Handbuch ins Projekt; nichts wird an die KI gesendet."
            }
            Locale::Es => {
                "Solo bajo demanda. Copiar exporta la guía al proyecto, sin enviarla a la IA."
            }
            Locale::Fr => {
                "À la demande. Copier exporte le guide dans ce projet sans rien envoyer à l’IA."
            }
            Locale::PtBr => {
                "Sob demanda. Copiar exporta o guia para o projeto sem enviar nada à IA."
            }
        },
        TextKey::AgentGuideRead => match locale {
            Locale::En => {
                "Use read_file to read the Quench operations guide at this workspace-relative path, then help me with the following request:"
            }
            Locale::ZhCn => {
                "请用 read_file 阅读当前项目中这个相对路径的 Quench 操作手册，然后帮我完成接下来的需求："
            }
            Locale::ZhTw => {
                "請用 read_file 閱讀目前專案中這個相對路徑的 Quench 操作手冊，然後協助處理以下需求："
            }
            Locale::Ja => {
                "read_file で次のプロジェクト相対パスの Quench ガイドを読み、続く依頼を手伝ってください："
            }
            Locale::Ko => {
                "read_file로 다음 프로젝트 상대 경로의 Quench 안내서를 읽고 요청을 도와주세요:"
            }
            Locale::De => {
                "Lies mit read_file dieses Quench-Handbuch im Projekt und hilf mir bei der folgenden Anfrage:"
            }
            Locale::Es => {
                "Lee con read_file la guía de Quench en esta ruta del proyecto y ayúdame con mi petición:"
            }
            Locale::Fr => {
                "Lis avec read_file le guide Quench à ce chemin relatif au projet, puis aide-moi sur la demande suivante :"
            }
            Locale::PtBr => {
                "Use read_file para ler o guia do Quench neste caminho relativo e ajudar com o seguinte pedido:"
            }
        },
        TextKey::GuideCopyPath => match locale {
            Locale::En => "Copy source path",
            Locale::ZhCn => "复制来源路径",
            Locale::ZhTw => "複製來源路徑",
            Locale::Ja => "ソースのパスをコピー",
            Locale::Ko => "원본 경로 복사",
            Locale::De => "Quellpfad kopieren",
            Locale::Es => "Copiar ruta de origen",
            Locale::Fr => "Copier le chemin source",
            Locale::PtBr => "Copiar caminho de origem",
        },
        TextKey::UpdatesTitle => match locale {
            Locale::En => "Software updates",
            Locale::ZhCn => "软件更新",
            Locale::ZhTw => "軟體更新",
            Locale::Ja => "ソフトウェア更新",
            Locale::Ko => "소프트웨어 업데이트",
            Locale::De => "Softwareupdates",
            Locale::Es => "Actualizaciones",
            Locale::Fr => "Mises à jour",
            Locale::PtBr => "Atualizações",
        },
        TextKey::CheckUpdatesBtn => match locale {
            Locale::En => "Check for Updates",
            Locale::ZhCn => "检查更新",
            Locale::ZhTw => "檢查更新",
            Locale::Ja => "アップデートを確認",
            Locale::Ko => "업데이트 확인",
            Locale::De => "Nach Updates suchen",
            Locale::Es => "Buscar actualizaciones",
            Locale::Fr => "Vérifier les mises à jour",
            Locale::PtBr => "Verificar atualizações",
        },
        TextKey::UpToDateBadge => match locale {
            Locale::En => "Up to date",
            Locale::ZhCn => "已是最新版本",
            Locale::ZhTw => "已是最新版本",
            Locale::Ja => "最新バージョン",
            Locale::Ko => "최신 버전",
            Locale::De => "Aktuell",
            Locale::Es => "Actualizado",
            Locale::Fr => "À jour",
            Locale::PtBr => "Atualizado",
        },
        TextKey::UpdateAvailableBadge => match locale {
            Locale::En => "Update available",
            Locale::ZhCn => "发现新版本",
            Locale::ZhTw => "發現新版本",
            Locale::Ja => "アップデートあり",
            Locale::Ko => "업데이트 가능",
            Locale::De => "Update verfügbar",
            Locale::Es => "Actualización disponible",
            Locale::Fr => "Mise à jour disponible",
            Locale::PtBr => "Atualização disponível",
        },
        TextKey::OpenReleasePageBtn => match locale {
            Locale::En => "Full release notes",
            Locale::ZhCn => "完整发布说明",
            Locale::ZhTw => "完整版本說明",
            Locale::Ja => "リリースノート全文",
            Locale::Ko => "전체 릴리스 노트",
            Locale::De => "Vollständige Versionshinweise",
            Locale::Es => "Notas completas",
            Locale::Fr => "Notes de version complètes",
            Locale::PtBr => "Notas de versão completas",
        },
        TextKey::UpdateChecking => match locale {
            Locale::En => "Checking for updates…",
            Locale::ZhCn => "正在检查更新…",
            Locale::ZhTw => "正在檢查更新…",
            Locale::Ja => "更新を確認中…",
            Locale::Ko => "업데이트 확인 중…",
            Locale::De => "Updates werden gesucht…",
            Locale::Es => "Buscando actualizaciones…",
            Locale::Fr => "Recherche de mises à jour…",
            Locale::PtBr => "Buscando atualizações…",
        },
        TextKey::UpdateAutoHint => match locale {
            Locale::En => "Quench checks automatically. You decide when to install.",
            Locale::ZhCn => "Quench 会自动检查更新，是否安装由你决定。",
            Locale::ZhTw => "Quench 會自動檢查更新，由你決定何時安裝。",
            Locale::Ja => "更新は自動で確認します。インストールは任意です。",
            Locale::Ko => "자동으로 업데이트를 확인합니다. 설치 시점은 직접 결정합니다.",
            Locale::De => "Quench sucht automatisch. Du entscheidest, wann du installierst.",
            Locale::Es => "Quench comprueba automáticamente. Tú decides cuándo instalar.",
            Locale::Fr => "La recherche est automatique. Vous décidez quand installer.",
            Locale::PtBr => "A verificação é automática. Você decide quando instalar.",
        },
        TextKey::UpdateMirrorOnly => match locale {
            Locale::En => "Mirror report · not verified by GitHub",
            Locale::ZhCn => "镜像提供的版本信息 · 尚未经 GitHub 验证",
            Locale::ZhTw => "鏡像提供的版本資訊 · 尚未經 GitHub 驗證",
            Locale::Ja => "ミラー情報 · GitHub 未確認",
            Locale::Ko => "미러 정보 · GitHub 미확인",
            Locale::De => "Spiegelserver · von GitHub nicht bestätigt",
            Locale::Es => "Información de réplica · sin verificar por GitHub",
            Locale::Fr => "Information du miroir · non vérifiée par GitHub",
            Locale::PtBr => "Informação do espelho · não verificada pelo GitHub",
        },
        TextKey::UpdateCheckFailed => match locale {
            Locale::En => {
                "Couldn’t check for updates. Check your network or proxy, then try again."
            }
            Locale::ZhCn => "未能检查更新。请确认网络或系统代理可用，再点「检查更新」。",
            Locale::ZhTw => "無法檢查更新。請確認網路或系統代理後再試。",
            Locale::Ja => {
                "更新を確認できません。ネットワークまたはプロキシを確認して再試行してください。"
            }
            Locale::Ko => {
                "업데이트를 확인할 수 없습니다. 네트워크 또는 프록시를 확인하고 다시 시도하세요."
            }
            Locale::De => {
                "Updatesuche fehlgeschlagen. Netzwerk oder Proxy prüfen und erneut versuchen."
            }
            Locale::Es => "No se pudo comprobar. Revisa la red o el proxy y vuelve a intentarlo.",
            Locale::Fr => "Vérification impossible. Vérifiez le réseau ou le proxy et réessayez.",
            Locale::PtBr => {
                "Não foi possível verificar. Confira a rede ou o proxy e tente novamente."
            }
        },
        TextKey::UpdateNoPackage => match locale {
            Locale::En => "No verified package for this platform. See the release notes.",
            Locale::ZhCn => "此平台暂时没有可验证的安装包，可查看完整发布说明。",
            Locale::ZhTw => "此平台暫無可驗證的安裝程式，請查看完整版本說明。",
            Locale::Ja => {
                "この環境向けの検証可能なパッケージがありません。リリースノートをご覧ください。"
            }
            Locale::Ko => "이 플랫폼에 검증 가능한 패키지가 없습니다. 릴리스 노트를 확인하세요.",
            Locale::De => "Kein prüfbares Paket für diese Plattform. Siehe Versionshinweise.",
            Locale::Es => "No hay paquete verificable para esta plataforma. Consulta las notas.",
            Locale::Fr => "Aucun paquet vérifiable pour cette plateforme. Consultez les notes.",
            Locale::PtBr => "Nenhum pacote verificável para esta plataforma. Veja as notas.",
        },
        TextKey::UpdateGetPackage => match locale {
            Locale::En => "Download package",
            Locale::ZhCn => "下载更新包",
            Locale::ZhTw => "下載更新套件",
            Locale::Ja => "パッケージをダウンロード",
            Locale::Ko => "패키지 다운로드",
            Locale::De => "Paket herunterladen",
            Locale::Es => "Descargar paquete",
            Locale::Fr => "Télécharger le paquet",
            Locale::PtBr => "Baixar pacote",
        },
        TextKey::UpdateInstall => match locale {
            Locale::En => "Download, update & restart",
            Locale::ZhCn => "下载、更新并自动重启",
            Locale::ZhTw => "下載、更新並自動重新啟動",
            Locale::Ja => "ダウンロード・更新・再起動",
            Locale::Ko => "다운로드, 업데이트 및 재시작",
            Locale::De => "Herunterladen, aktualisieren und neu starten",
            Locale::Es => "Descargar, actualizar y reiniciar",
            Locale::Fr => "Télécharger, mettre à jour et redémarrer",
            Locale::PtBr => "Baixar, atualizar e reiniciar",
        },
        TextKey::UpdateDownloading => match locale {
            Locale::En => "Downloading",
            Locale::ZhCn => "正在下载",
            Locale::ZhTw => "正在下載",
            Locale::Ja => "ダウンロード中",
            Locale::Ko => "다운로드 중",
            Locale::De => "Download läuft",
            Locale::Es => "Descargando",
            Locale::Fr => "Téléchargement",
            Locale::PtBr => "Baixando",
        },
        TextKey::UpdateVerifyHint => match locale {
            Locale::En => "Verified with SHA-256 before opening.",
            Locale::ZhCn => "安装前校验 SHA-256。",
            Locale::ZhTw => "安裝前驗證 SHA-256。",
            Locale::Ja => "開く前に SHA-256 を検証します。",
            Locale::Ko => "열기 전에 SHA-256을 검증합니다.",
            Locale::De => "Vor dem Öffnen mit SHA-256 geprüft.",
            Locale::Es => "Se verifica con SHA-256 antes de abrir.",
            Locale::Fr => "Vérifié par SHA-256 avant ouverture.",
            Locale::PtBr => "Verificado com SHA-256 antes de abrir.",
        },
        TextKey::UpdateVerifying => match locale {
            Locale::En => "Verifying package…",
            Locale::ZhCn => "正在校验安装包…",
            Locale::ZhTw => "正在驗證安裝程式…",
            Locale::Ja => "パッケージを検証中…",
            Locale::Ko => "패키지 검증 중…",
            Locale::De => "Paket wird geprüft…",
            Locale::Es => "Verificando paquete…",
            Locale::Fr => "Vérification du paquet…",
            Locale::PtBr => "Verificando pacote…",
        },
        TextKey::UpdateShowPackage => match locale {
            Locale::En => "Show in folder",
            Locale::ZhCn => "在文件夹中显示",
            Locale::ZhTw => "在資料夾中顯示",
            Locale::Ja => "フォルダーに表示",
            Locale::Ko => "폴더에서 보기",
            Locale::De => "Im Ordner anzeigen",
            Locale::Es => "Ver en la carpeta",
            Locale::Fr => "Afficher dans le dossier",
            Locale::PtBr => "Mostrar na pasta",
        },
        TextKey::UpdateManualPackageHint => match locale {
            Locale::En => {
                "Package verified and saved. This installation cannot be replaced in place; select the matching package on the official release page."
            }
            Locale::ZhCn => {
                "更新包已校验并保留。当前安装方式不支持原位替换，可在官方发布页选择匹配的安装包。"
            }
            Locale::ZhTw => {
                "更新套件已驗證並保留。目前的安裝方式不支援原位替換，請到官方版本頁選擇相符的套件。"
            }
            Locale::Ja => {
                "検証済みのパッケージは保存されています。この環境では直接更新できません。公式リリースから対応する形式を選んでください。"
            }
            Locale::Ko => {
                "검증된 패키지를 저장했습니다. 현재 설치 방식은 자동 교체를 지원하지 않습니다. 공식 릴리스에서 맞는 패키지를 선택하세요."
            }
            Locale::De => {
                "Paket geprüft und gespeichert. Diese Installation lässt sich nicht direkt ersetzen. Wählen Sie das passende Paket auf der offiziellen Release-Seite."
            }
            Locale::Es => {
                "Paquete verificado y guardado. Esta instalación no se puede reemplazar directamente; elige el paquete adecuado en la página oficial."
            }
            Locale::Fr => {
                "Paquet vérifié et conservé. Cette installation ne peut pas être remplacée directement. Choisissez le bon paquet sur la page officielle."
            }
            Locale::PtBr => {
                "Pacote verificado e salvo. Esta instalação não pode ser substituída diretamente. Escolha o pacote correto na página oficial."
            }
        },
        TextKey::UpdateResume => match locale {
            Locale::En => "Resume download",
            Locale::ZhCn => "继续下载",
            Locale::ZhTw => "繼續下載",
            Locale::Ja => "ダウンロードを再開",
            Locale::Ko => "다운로드 이어받기",
            Locale::De => "Download fortsetzen",
            Locale::Es => "Reanudar descarga",
            Locale::Fr => "Reprendre le téléchargement",
            Locale::PtBr => "Retomar download",
        },
        TextKey::UpdateSavedProgress => match locale {
            Locale::En => "Saved download",
            Locale::ZhCn => "已保存进度",
            Locale::ZhTw => "已儲存進度",
            Locale::Ja => "保存済み",
            Locale::Ko => "저장된 진행률",
            Locale::De => "Gespeichert",
            Locale::Es => "Descarga guardada",
            Locale::Fr => "Téléchargement conservé",
            Locale::PtBr => "Progresso salvo",
        },
        TextKey::UpdateRetryInstall => match locale {
            Locale::En => "Retry installation",
            Locale::ZhCn => "重试安装",
            Locale::ZhTw => "重試安裝",
            Locale::Ja => "インストールを再試行",
            Locale::Ko => "설치 다시 시도",
            Locale::De => "Installation erneut versuchen",
            Locale::Es => "Reintentar instalación",
            Locale::Fr => "Réessayer l’installation",
            Locale::PtBr => "Tentar instalar novamente",
        },
        TextKey::UpdateCachedReady => match locale {
            Locale::En => "Package verified and saved. No need to download it again.",
            Locale::ZhCn => "更新包已校验并保留，无需重新下载。",
            Locale::ZhTw => "更新套件已驗證並保留，無須重新下載。",
            Locale::Ja => "検証済みのパッケージを保存しました。再ダウンロードは不要です。",
            Locale::Ko => "검증된 패키지를 보관했습니다. 다시 다운로드할 필요가 없습니다.",
            Locale::De => "Geprüftes Paket gespeichert. Kein erneuter Download nötig.",
            Locale::Es => "Paquete verificado y guardado. No hace falta volver a descargarlo.",
            Locale::Fr => "Paquet vérifié et conservé. Inutile de le télécharger de nouveau.",
            Locale::PtBr => "Pacote verificado e salvo. Não é necessário baixá-lo novamente.",
        },
        TextKey::UpdateInstallNotConfirmed => match locale {
            Locale::En => {
                "The update did not complete. Your verified package is available to retry."
            }
            Locale::ZhCn => "更新未完成，已保留校验通过的安装包，可以直接重试安装。",
            Locale::ZhTw => "更新未完成。已保留驗證過的安裝檔，可直接重試。",
            Locale::Ja => "更新は完了していません。保存した検証済みパッケージで再試行できます。",
            Locale::Ko => {
                "업데이트가 완료되지 않았습니다. 저장된 검증 패키지로 다시 설치할 수 있습니다."
            }
            Locale::De => {
                "Update nicht abgeschlossen. Das geprüfte Paket steht für einen neuen Versuch bereit."
            }
            Locale::Es => {
                "La actualización no se completó. Puedes reintentar con el paquete verificado."
            }
            Locale::Fr => "Mise à jour non terminée. Réessayez avec le paquet vérifié conservé.",
            Locale::PtBr => {
                "A atualização não terminou. Tente novamente com o pacote verificado que foi salvo."
            }
        },
        TextKey::UpdateResumeInstall => match locale {
            Locale::En => "Resume update & restart",
            Locale::ZhCn => "继续更新并重启",
            Locale::ZhTw => "繼續更新並重新啟動",
            Locale::Ja => "更新を再開して再起動",
            Locale::Ko => "업데이트 계속 및 재시작",
            Locale::De => "Update fortsetzen und neu starten",
            Locale::Es => "Reanudar actualización y reiniciar",
            Locale::Fr => "Reprendre la mise à jour et redémarrer",
            Locale::PtBr => "Retomar atualização e reiniciar",
        },
        TextKey::UpdateStageVerify => match locale {
            Locale::En => "Verifying the downloaded installer",
            Locale::ZhCn => "正在复核已下载的安装包",
            Locale::ZhTw => "正在複核已下載的安裝程式",
            Locale::Ja => "取得済みのインストーラーを検証中",
            Locale::Ko => "다운로드한 설치 프로그램 확인 중",
            Locale::De => "Heruntergeladenes Installationspaket wird geprüft",
            Locale::Es => "Verificando el instalador descargado",
            Locale::Fr => "Vérification du programme téléchargé",
            Locale::PtBr => "Verificando o instalador baixado",
        },
        TextKey::UpdateStageIdle => match locale {
            Locale::En => "Waiting for tasks, drafts or the runtime to be ready",
            Locale::ZhCn => "正在等待任务、草稿或后台运行时就绪",
            Locale::ZhTw => "正在等候工作、草稿或背景執行環境就緒",
            Locale::Ja => "タスク・下書き・実行環境の準備を待機中",
            Locale::Ko => "작업, 초안 또는 런타임 대기 중",
            Locale::De => "Warten auf Aufgaben, Entwürfe oder Laufzeit",
            Locale::Es => "Esperando tareas, borradores o el entorno de ejecución",
            Locale::Fr => "Attente des tâches, brouillons ou de l’environnement d’exécution",
            Locale::PtBr => "Aguardando tarefas, rascunhos ou o ambiente de execução",
        },
        TextKey::UpdateStageSetup => match locale {
            Locale::En => "Waiting for Windows Setup to confirm readiness",
            Locale::ZhCn => "正在等待 Windows 安装程序确认就绪",
            Locale::ZhTw => "正在等候 Windows 安裝程式確認就緒",
            Locale::Ja => "Windows セットアップの準備完了を待機中",
            Locale::Ko => "Windows 설치 프로그램 준비 확인 대기 중",
            Locale::De => "Warten auf Bereitschaft des Windows-Installers",
            Locale::Es => "Esperando que el instalador de Windows esté listo",
            Locale::Fr => "Attente du programme d’installation Windows",
            Locale::PtBr => "Aguardando o instalador do Windows ficar pronto",
        },
        TextKey::UpdateSaveFailed => match locale {
            Locale::En => {
                "Could not save the window state. Installation was not authorized. Check disk space and retry."
            }
            Locale::ZhCn => "未能保存窗口状态，未授权安装。请检查磁盘空间后重试。",
            Locale::ZhTw => "無法儲存視窗狀態，未授權安裝。請檢查磁碟空間後重試。",
            Locale::Ja => {
                "ウィンドウ状態を保存できなかったためインストールを許可しませんでした。ディスク容量を確認して再試行してください。"
            }
            Locale::Ko => {
                "창 상태를 저장할 수 없어 설치를 승인하지 않았습니다. 디스크 공간을 확인하고 다시 시도하세요."
            }
            Locale::De => {
                "Fensterzustand nicht gespeichert. Installation nicht freigegeben. Speicherplatz prüfen und erneut versuchen."
            }
            Locale::Es => {
                "No se guardó el estado de la ventana. No se autorizó la instalación. Comprueba el espacio y reintenta."
            }
            Locale::Fr => {
                "État de la fenêtre non enregistré. Installation non autorisée. Vérifiez l’espace disque et réessayez."
            }
            Locale::PtBr => {
                "Não foi possível salvar o estado da janela. Instalação não autorizada. Verifique o espaço em disco e tente de novo."
            }
        },
        TextKey::UpdateStageExit => match locale {
            Locale::En => "Installation authorized. Quench is closing for Windows Setup.",
            Locale::ZhCn => "已授权安装，Quench 正在退出以便 Windows 安装更新。",
            Locale::ZhTw => "已授權安裝，Quench 正在結束以便 Windows 安裝更新。",
            Locale::Ja => {
                "インストールを許可しました。Windows セットアップのため Quench を終了しています。"
            }
            Locale::Ko => "설치가 승인되었습니다. Windows 설치를 위해 Quench를 종료합니다.",
            Locale::De => "Installation freigegeben. Quench wird für Windows Setup geschlossen.",
            Locale::Es => "Instalación autorizada. Quench se cierra para iniciar la instalación.",
            Locale::Fr => "Installation autorisée. Quench se ferme pour permettre la mise à jour.",
            Locale::PtBr => {
                "Instalação autorizada. O Quench está fechando para o instalador do Windows."
            }
        },
        TextKey::UpdateStageSave => match locale {
            Locale::En => "Saving browser tabs, session selection and window position",
            Locale::ZhCn => "正在保存浏览器标签页、当前会话和窗口位置",
            Locale::ZhTw => "正在儲存瀏覽器分頁、目前工作階段和視窗位置",
            Locale::Ja => "ブラウザーのタブ、セッション、ウィンドウ位置を保存中",
            Locale::Ko => "브라우저 탭, 세션 및 창 위치 저장 중",
            Locale::De => "Browser-Tabs, Sitzung und Fensterposition werden gespeichert",
            Locale::Es => "Guardando las pestañas, la sesión y la posición de la ventana",
            Locale::Fr => {
                "Enregistrement des onglets, de la session et de la position de la fenêtre"
            }
            Locale::PtBr => "Salvando abas, sessão e posição da janela",
        },
        TextKey::UpdateHandoffTimedOut => match locale {
            Locale::En => {
                "Timed out before installation was authorized. Quench is still open. Retry or open the verified package folder."
            }
            Locale::ZhCn => {
                "等待超时，尚未授权安装，Quench 仍在运行。可重试或打开已验证安装包所在文件夹。"
            }
            Locale::ZhTw => {
                "等候逾時，尚未授權安裝，Quench 仍在執行。可重試或開啟已驗證安裝程式的資料夾。"
            }
            Locale::Ja => {
                "インストール許可前にタイムアウトしました。Quench は開いたままです。再試行するか、検証済みパッケージのフォルダーを開いてください。"
            }
            Locale::Ko => {
                "설치 승인 전에 시간이 초과되었습니다. Quench는 계속 실행 중입니다. 다시 시도하거나 확인된 패키지 폴더를 여세요."
            }
            Locale::De => {
                "Zeitlimit vor der Installationsfreigabe erreicht. Quench bleibt geöffnet. Erneut versuchen oder den geprüften Paketordner öffnen."
            }
            Locale::Es => {
                "Se agotó el tiempo sin autorizar la instalación. Quench sigue abierto. Reintenta o abre la carpeta del paquete verificado."
            }
            Locale::Fr => {
                "Délai dépassé avant l’autorisation. Quench reste ouvert. Réessayez ou ouvrez le dossier du paquet vérifié."
            }
            Locale::PtBr => {
                "Tempo esgotado antes da autorização. O Quench continua aberto. Tente novamente ou abra a pasta do pacote verificado."
            }
        },
        TextKey::UpdateHandoffCancelled => match locale {
            Locale::En => "Automatic restart canceled. Your work is unchanged.",
            Locale::ZhCn => "已取消自动重启，当前工作保持不变。",
            Locale::ZhTw => "已取消自動重新啟動，目前的工作不變。",
            Locale::Ja => "自動再起動をキャンセルしました。作業は保持されています。",
            Locale::Ko => "자동 재시작이 취소되었습니다. 작업은 유지됩니다.",
            Locale::De => "Automatischer Neustart abgebrochen. Ihre Arbeit bleibt erhalten.",
            Locale::Es => "Reinicio automático cancelado. Tu trabajo se conserva.",
            Locale::Fr => "Redémarrage automatique annulé. Votre travail est conservé.",
            Locale::PtBr => "Reinício automático cancelado. Seu trabalho foi preservado.",
        },
        TextKey::UpdateCancelReturn => match locale {
            Locale::En => "Cancel and return to Quench",
            Locale::ZhCn => "取消更新并返回 Quench",
            Locale::ZhTw => "取消更新並返回 Quench",
            Locale::Ja => "更新をキャンセルして Quench に戻る",
            Locale::Ko => "업데이트를 취소하고 Quench로 돌아가기",
            Locale::De => "Abbrechen und zu Quench zurückkehren",
            Locale::Es => "Cancelar y volver a Quench",
            Locale::Fr => "Annuler et revenir à Quench",
            Locale::PtBr => "Cancelar e voltar ao Quench",
        },
        TextKey::UpdateLaunching => match locale {
            Locale::En => "Preparing to update and restart…",
            Locale::ZhCn => "正在准备更新并自动重启…",
            Locale::ZhTw => "正在準備更新並自動重新啟動…",
            Locale::Ja => "更新と再起動を準備中…",
            Locale::Ko => "업데이트 및 재시작 준비 중…",
            Locale::De => "Update und Neustart werden vorbereitet…",
            Locale::Es => "Preparando actualización y reinicio…",
            Locale::Fr => "Préparation de la mise à jour et du redémarrage…",
            Locale::PtBr => "Preparando atualização e reinício…",
        },
        TextKey::UpdateLaunchHint => match locale {
            Locale::En => {
                "Confirm the Windows permission prompt if shown. Quench will restart automatically."
            }
            Locale::ZhCn => "如出现 Windows 安装授权，请确认。Quench 将自动重启。",
            Locale::ZhTw => "如出現 Windows 安裝授權，請確認。Quench 將自動重新啟動。",
            Locale::Ja => {
                "Windows の許可画面が表示されたら確認してください。自動的に再起動します。"
            }
            Locale::Ko => "Windows 권한 요청이 표시되면 확인하세요. 자동으로 재시작됩니다.",
            Locale::De => {
                "Bestätigen Sie ggf. die Windows-Berechtigungsanfrage. Quench startet automatisch neu."
            }
            Locale::Es => {
                "Confirma el permiso de Windows si se solicita. Quench se reiniciará automáticamente."
            }
            Locale::Fr => {
                "Confirmez l’autorisation Windows si nécessaire. Quench redémarrera automatiquement."
            }
            Locale::PtBr => {
                "Confirme a permissão do Windows, se solicitada. O Quench reiniciará automaticamente."
            }
        },
        TextKey::UpdateExitInstall => match locale {
            Locale::En => "Update & restart",
            Locale::ZhCn => "更新并自动重启",
            Locale::ZhTw => "更新並自動重新啟動",
            Locale::Ja => "更新して再起動",
            Locale::Ko => "업데이트 및 자동 재시작",
            Locale::De => "Aktualisieren und neu starten",
            Locale::Es => "Actualizar y reiniciar",
            Locale::Fr => "Mettre à jour et redémarrer",
            Locale::PtBr => "Atualizar e reiniciar",
        },
        TextKey::UpdateInstallReady => match locale {
            Locale::En => {
                "The package is verified. Save your edits before exiting. Setup will update this installation without the wizard; Windows may still request permission."
            }
            Locale::ZhCn => {
                "安装包已校验。请先保存编辑。确认退出后将静默更新当前安装，不会打开安装向导；Windows 仍可能请求授权。"
            }
            Locale::ZhTw => {
                "安裝檔已驗證。請先儲存編輯。確認結束後將無安裝精靈更新目前的安裝；Windows 仍可能要求授權。"
            }
            Locale::Ja => {
                "検証済みです。編集を保存してください。終了後、ウィザードを開かずに更新します。Windows の許可が求められる場合があります。"
            }
            Locale::Ko => {
                "패키지를 확인했습니다. 편집 내용을 저장하세요. 종료 후 설치 마법사 없이 업데이트합니다. Windows가 권한을 요청할 수 있습니다."
            }
            Locale::De => {
                "Paket geprüft. Speichern Sie Ihre Änderungen. Nach dem Beenden wird ohne Assistent aktualisiert. Windows kann um Erlaubnis bitten."
            }
            Locale::Es => {
                "Paquete verificado. Guarda los cambios. Al salir se actualizará sin asistente; Windows puede pedir permiso."
            }
            Locale::Fr => {
                "Paquet vérifié. Enregistrez vos modifications. La mise à jour se fera sans assistant après la fermeture. Windows peut demander une autorisation."
            }
            Locale::PtBr => {
                "Pacote verificado. Salve suas alterações. Após sair, a instalação será atualizada sem assistente. O Windows pode pedir permissão."
            }
        },
        TextKey::UpdateWhenIdle => match locale {
            Locale::En => "Update & restart when idle",
            Locale::ZhCn => "空闲后更新并重启",
            Locale::ZhTw => "閒置後更新並重新啟動",
            Locale::Ja => "作業終了後に更新して再起動",
            Locale::Ko => "작업 완료 후 업데이트 및 재시작",
            Locale::De => "Im Leerlauf aktualisieren und neu starten",
            Locale::Es => "Actualizar y reiniciar al quedar libre",
            Locale::Fr => "Mettre à jour et redémarrer une fois inactif",
            Locale::PtBr => "Atualizar e reiniciar quando ocioso",
        },
        TextKey::UpdateCancelQueued => match locale {
            Locale::En => "Cancel queued update",
            Locale::ZhCn => "取消待安装更新",
            Locale::ZhTw => "取消待安裝更新",
            Locale::Ja => "更新予約を取り消す",
            Locale::Ko => "예약된 업데이트 취소",
            Locale::De => "Vorgemerkte Aktualisierung abbrechen",
            Locale::Es => "Cancelar actualización pendiente",
            Locale::Fr => "Annuler la mise à jour en attente",
            Locale::PtBr => "Cancelar atualização agendada",
        },
        TextKey::UpdateQueuedHint => match locale {
            Locale::En => {
                "Update scheduled. After verification, Quench will wait for tasks and terminals to finish and drafts to be sent or cleared, then update and restart automatically. Cancel automatic restart here."
            }
            Locale::ZhCn => {
                "已安排更新。校验完成后会等待任务和终端结束、草稿发送或清空，再自动更新并重启。可在这里取消自动更新。"
            }
            Locale::ZhTw => {
                "已排定更新。驗證後會等待工作及終端機結束、草稿傳送或清空，再自動更新並重新啟動。可在此取消。"
            }
            Locale::Ja => {
                "更新を予約しました。検証後、作業・ターミナルの終了と下書きの解消を待ち、自動更新して再起動します。ここで取り消せます。"
            }
            Locale::Ko => {
                "검증 후 작업 및 터미널 종료, 초안 정리까지 기다린 다음 자동 업데이트하고 재시작합니다. 여기서 취소할 수 있습니다."
            }
            Locale::De => {
                "Update vorgemerkt. Nach der Prüfung wartet Quench auf Aufgaben, Terminals und Entwürfe und startet nach dem Update automatisch neu. Hier abbrechbar."
            }
            Locale::Es => {
                "Actualización programada. Tras verificar, esperará a que terminen tareas y terminales y no queden borradores; luego actualizará y reiniciará. Puedes cancelarla aquí."
            }
            Locale::Fr => {
                "Mise à jour planifiée. Après vérification, Quench attend la fin des tâches et des terminaux et l’absence de brouillons, puis redémarre. Annulation possible ici."
            }
            Locale::PtBr => {
                "Atualização agendada. Após a verificação, aguarda tarefas, terminais e rascunhos, atualiza e reinicia automaticamente. Cancele aqui."
            }
        },
        TextKey::UpdateInstallBusy => match locale {
            Locale::En => {
                "Continue working during verification. Quench will update and restart automatically only when tasks are finished, terminals closed and no unsent drafts remain. Windows may still ask for permission."
            }
            Locale::ZhCn => {
                "下载校验期间可继续使用。任务结束、终端关闭且没有待发送草稿后，Quench 才会自动更新并重启。Windows 可能请求安装授权。"
            }
            Locale::ZhTw => {
                "下載驗證期間可繼續使用。工作結束、終端機關閉且沒有待傳送草稿後，Quench 才會自動更新並重新啟動。Windows 可能要求授權。"
            }
            Locale::Ja => {
                "検証中も作業を続けられます。作業・ターミナルの終了と下書きの解消後に自動更新して再起動します。Windows の許可が必要な場合があります。"
            }
            Locale::Ko => {
                "검증 중에도 작업할 수 있습니다. 작업과 터미널을 종료하고 초안을 정리한 후 자동 업데이트 및 재시작합니다. Windows 권한이 필요할 수 있습니다."
            }
            Locale::De => {
                "Während der Prüfung können Sie weiterarbeiten. Erst wenn Aufgaben, Terminals und Entwürfe abgeschlossen sind, aktualisiert Quench sich und startet neu. Windows kann um Erlaubnis bitten."
            }
            Locale::Es => {
                "Puedes seguir trabajando durante la verificación. Quench actualizará y reiniciará solo al acabar las tareas, cerrar las terminales y resolver los borradores. Windows puede pedir permiso."
            }
            Locale::Fr => {
                "Vous pouvez continuer à travailler pendant la vérification. Quench se mettra à jour et redémarrera après les tâches, terminaux et brouillons. Windows peut demander une autorisation."
            }
            Locale::PtBr => {
                "Continue trabalhando durante a verificação. O Quench atualizará e reiniciará só após concluir tarefas, terminais e rascunhos. O Windows pode pedir permissão."
            }
        },
        TextKey::UpdateLater => match locale {
            Locale::En => "Later",
            Locale::ZhCn => "稍后",
            Locale::ZhTw => "稍後",
            Locale::Ja => "後で",
            Locale::Ko => "나중에",
            Locale::De => "Später",
            Locale::Es => "Más tarde",
            Locale::Fr => "Plus tard",
            Locale::PtBr => "Mais tarde",
        },
        TextKey::UpdateLaunchFallback => match locale {
            Locale::En => {
                "The update could not be confirmed. Your verified package is kept. Reopen Quench and retry in Settings → About; no new package download is needed."
            }
            Locale::ZhCn => {
                "未能确认更新完成，已保留校验通过的安装包。请重新打开 Quench，在「设置 → 信息」重试安装，无需重新下载。"
            }
            Locale::ZhTw => {
                "無法確認更新已完成，已保留驗證過的安裝檔。請重新開啟 Quench，至「設定 → 資訊」重試安裝，無須重新下載。"
            }
            Locale::Ja => {
                "更新の完了を確認できません。検証済みパッケージは保存されています。Quench を開き直し、設定の情報画面から再試行してください。再ダウンロードは不要です。"
            }
            Locale::Ko => {
                "업데이트 완료를 확인하지 못했습니다. 검증된 패키지는 보관되어 있습니다. Quench를 다시 열고 설정의 정보 페이지에서 다시 설치하세요. 다시 다운로드할 필요가 없습니다."
            }
            Locale::De => {
                "Update nicht bestätigt. Das geprüfte Paket bleibt gespeichert. Öffnen Sie Quench und versuchen Sie es unter Einstellungen → Info erneut. Kein neuer Download erforderlich."
            }
            Locale::Es => {
                "No se pudo confirmar la actualización. El paquete verificado se conserva. Abre Quench y vuelve a intentarlo en Ajustes → Acerca de, sin descargarlo otra vez."
            }
            Locale::Fr => {
                "Mise à jour non confirmée. Le paquet vérifié est conservé. Rouvrez Quench et réessayez dans Paramètres → À propos sans le télécharger à nouveau."
            }
            Locale::PtBr => {
                "Não foi possível confirmar a atualização. O pacote verificado foi mantido. Reabra o Quench e tente novamente em Configurações → Sobre, sem baixar de novo."
            }
        },
        TextKey::UpdateOpened => match locale {
            Locale::En => "Verified package opened.",
            Locale::ZhCn => "已通过校验并打开更新包。",
            Locale::ZhTw => "已通過驗證並開啟更新套件。",
            Locale::Ja => "検証済みのパッケージを開きました。",
            Locale::Ko => "검증된 패키지를 열었습니다.",
            Locale::De => "Geprüftes Paket geöffnet.",
            Locale::Es => "Paquete verificado y abierto.",
            Locale::Fr => "Paquet vérifié et ouvert.",
            Locale::PtBr => "Pacote verificado e aberto.",
        },
        TextKey::UpdateRetry => match locale {
            Locale::En => "Retry download",
            Locale::ZhCn => "重试下载",
            Locale::ZhTw => "重試下載",
            Locale::Ja => "ダウンロードを再試行",
            Locale::Ko => "다운로드 재시도",
            Locale::De => "Download erneut versuchen",
            Locale::Es => "Reintentar descarga",
            Locale::Fr => "Réessayer le téléchargement",
            Locale::PtBr => "Tentar baixar novamente",
        },
        TextKey::UpdateDownloadFailed => match locale {
            Locale::En => "Download interrupted. Retry to resume when possible.",
            Locale::ZhCn => "下载中断。请检查网络或代理后重试；可用时会从断点继续。",
            Locale::ZhTw => "下載中斷。請檢查網路或代理後重試；可用時會從中斷處繼續。",
            Locale::Ja => {
                "ダウンロードが中断しました。再試行すると可能な場合は続きから取得します。"
            }
            Locale::Ko => "다운로드가 중단되었습니다. 재시도하면 가능할 때 이어받습니다.",
            Locale::De => "Download unterbrochen. Erneut versuchen, um wenn möglich fortzusetzen.",
            Locale::Es => "Descarga interrumpida. Reintenta para reanudar si es posible.",
            Locale::Fr => "Téléchargement interrompu. Réessayez pour reprendre si possible.",
            Locale::PtBr => "Download interrompido. Tente novamente para retomar se possível.",
        },
        TextKey::UpdateUnsafe => match locale {
            Locale::En => "Package verification failed. Installation was blocked.",
            Locale::ZhCn => "更新包未通过校验，已阻止安装。请重新检查更新。",
            Locale::ZhTw => "更新套件未通過驗證，已阻止安裝。請重新檢查更新。",
            Locale::Ja => "パッケージを検証できず、インストールを中止しました。",
            Locale::Ko => "패키지 검증 실패로 설치를 차단했습니다.",
            Locale::De => "Paketprüfung fehlgeschlagen. Installation blockiert.",
            Locale::Es => "La verificación falló. Se bloqueó la instalación.",
            Locale::Fr => "La vérification a échoué. Installation bloquée.",
            Locale::PtBr => "A verificação falhou. Instalação bloqueada.",
        },
        TextKey::UpdateFileFailed => match locale {
            Locale::En => "Couldn’t save or open the package. Check disk space and permissions.",
            Locale::ZhCn => "无法保存或打开更新包。请检查磁盘空间和文件权限。",
            Locale::ZhTw => "無法儲存或開啟更新套件。請檢查磁碟空間及檔案權限。",
            Locale::Ja => "保存または起動できません。空き容量と権限を確認してください。",
            Locale::Ko => "패키지를 저장하거나 열 수 없습니다. 디스크 공간과 권한을 확인하세요.",
            Locale::De => "Paket nicht gespeichert oder geöffnet. Speicherplatz und Rechte prüfen.",
            Locale::Es => "No se pudo guardar o abrir. Revisa el espacio y los permisos.",
            Locale::Fr => {
                "Enregistrement ou ouverture impossible. Vérifiez l’espace et les autorisations."
            }
            Locale::PtBr => "Não foi possível salvar ou abrir. Verifique o espaço e as permissões.",
        },
        TextKey::UpdateTryAgain => match locale {
            Locale::En => "Update did not complete. Check the release notes or try again.",
            Locale::ZhCn => "更新未完成。请查看发布说明，或稍后重试。",
            Locale::ZhTw => "更新未完成。請查看版本說明，或稍後再試。",
            Locale::Ja => {
                "更新は完了しませんでした。リリースノートを確認するか再試行してください。"
            }
            Locale::Ko => {
                "업데이트를 완료하지 못했습니다. 릴리스 노트를 확인하거나 다시 시도하세요."
            }
            Locale::De => {
                "Update nicht abgeschlossen. Versionshinweise lesen oder erneut versuchen."
            }
            Locale::Es => "Actualización incompleta. Consulta las notas o inténtalo de nuevo.",
            Locale::Fr => "Mise à jour inachevée. Consultez les notes ou réessayez.",
            Locale::PtBr => "Atualização incompleta. Veja as notas ou tente novamente.",
        },
        TextKey::BackToApp => match locale {
            Locale::En => "Back to app",
            Locale::ZhCn => "返回应用",
            Locale::ZhTw => "返回應用",
            Locale::Ja => "アプリに戻る",
            Locale::Ko => "앱으로 돌아가기",
            Locale::De => "Zurück zur App",
            Locale::Es => "Volver a la app",
            Locale::Fr => "Retour à l'appli",
            Locale::PtBr => "Voltar ao app",
        },
        TextKey::SettingsSearchPlaceholder => match locale {
            Locale::En => "Search settings…",
            Locale::ZhCn => "搜索设置…",
            Locale::ZhTw => "搜尋設定…",
            Locale::Ja => "設定を検索…",
            Locale::Ko => "설정 검색…",
            Locale::De => "Einstellungen suchen…",
            Locale::Es => "Buscar ajustes…",
            Locale::Fr => "Rechercher des paramètres…",
            Locale::PtBr => "Pesquisar configurações…",
        },
        TextKey::SettingsGroupPreferences => match locale {
            Locale::En => "Preferences",
            Locale::ZhCn => "偏好",
            Locale::ZhTw => "偏好",
            Locale::Ja => "環境設定",
            Locale::Ko => "환경설정",
            Locale::De => "Präferenzen",
            Locale::Es => "Preferencias",
            Locale::Fr => "Préférences",
            Locale::PtBr => "Preferências",
        },
        TextKey::SettingsGroupAgent => match locale {
            Locale::En => "Agent",
            Locale::ZhCn => "智能体",
            Locale::ZhTw => "智慧體",
            Locale::Ja => "エージェント",
            Locale::Ko => "에이전트",
            Locale::De => "Agent",
            Locale::Es => "Agente",
            Locale::Fr => "Agent",
            Locale::PtBr => "Agente",
        },
        TextKey::SettingsGroupWorkspace => match locale {
            Locale::En => "Workspace",
            Locale::ZhCn => "工作区",
            Locale::ZhTw => "工作區",
            Locale::Ja => "ワークスペース",
            Locale::Ko => "작업 공간",
            Locale::De => "Arbeitsbereich",
            Locale::Es => "Espacio de trabajo",
            Locale::Fr => "Espace de travail",
            Locale::PtBr => "Área de trabalho",
        },
        TextKey::SettingsConversation => match locale {
            Locale::En => "Conversation",
            Locale::ZhCn => "对话",
            Locale::ZhTw => "對話",
            Locale::Ja => "会話",
            Locale::Ko => "대화",
            Locale::De => "Unterhaltung",
            Locale::Es => "Conversación",
            Locale::Fr => "Conversation",
            Locale::PtBr => "Conversa",
        },
        TextKey::SettingsInterfaceTextSize => match locale {
            Locale::ZhCn => "界面字号",
            Locale::ZhTw => "介面字級",
            Locale::En => "Interface text size",
            Locale::Ja => "インターフェースの文字サイズ",
            Locale::Ko => "인터페이스 글자 크기",
            Locale::De => "Schriftgröße der Oberfläche",
            Locale::Es => "Tamaño de texto de la interfaz",
            Locale::Fr => "Taille du texte de l’interface",
            Locale::PtBr => "Tamanho do texto da interface",
        },
        TextKey::SettingsPromptTextSize => match locale {
            Locale::ZhCn => "用户消息字号",
            Locale::ZhTw => "使用者訊息字級",
            _ => "User message size",
        },
        TextKey::SettingsSidebarRecentCount => match locale {
            Locale::ZhCn => "每个项目每页会话数",
            Locale::ZhTw => "每個專案每頁會話數",
            _ => "Sessions per project page",
        },
        TextKey::SettingsSidebarModules => match locale {
            Locale::ZhCn => "侧边栏模块",
            Locale::ZhTw => "側邊欄模組",
            _ => "Sidebar modules",
        },
        TextKey::SettingsSidebarModuleNewTask => match locale {
            Locale::ZhCn => "新建任务入口",
            Locale::ZhTw => "新增任務入口",
            _ => "New task shortcut",
        },
        TextKey::SettingsSidebarModuleScheduled => match locale {
            Locale::ZhCn => "计划任务入口",
            Locale::ZhTw => "排程任務入口",
            _ => "Scheduled tasks shortcut",
        },
        TextKey::SettingsSidebarModulePinned => match locale {
            Locale::ZhCn => "已固定会话",
            Locale::ZhTw => "已釘選對話",
            _ => "Pinned sessions",
        },
        TextKey::SettingsSidebarModuleRecent => match locale {
            Locale::ZhCn => "最近会话",
            Locale::ZhTw => "最近對話",
            _ => "Recent sessions",
        },
        TextKey::SettingsSidebarModuleRecentSort => match locale {
            Locale::ZhCn => "最近会话排序",
            Locale::ZhTw => "最近對話排序",
            _ => "Recent sort controls",
        },
        TextKey::SettingsSidebarModuleRecentNew => match locale {
            Locale::ZhCn => "新建会话按钮",
            Locale::ZhTw => "新增對話按鈕",
            _ => "New session button",
        },
        TextKey::SettingsSidebarModuleProjects => match locale {
            Locale::ZhCn => "项目列表",
            Locale::ZhTw => "專案清單",
            _ => "Projects section",
        },
        TextKey::SettingsModelsHeading => match locale {
            Locale::ZhCn => "模型配置",
            Locale::ZhTw => "模型設定",
            _ => "Model configuration",
        },
        TextKey::SettingsProjectsHeading => match locale {
            Locale::ZhCn => "项目归档",
            Locale::ZhTw => "專案封存",
            _ => "Project archive",
        },
        TextKey::SettingsMcpHeading => match locale {
            Locale::ZhCn => "MCP 服务器",
            Locale::ZhTw => "MCP 伺服器",
            _ => "MCP servers",
        },
        TextKey::CatalogNewSubagent => match locale {
            Locale::ZhCn => "新建子智能体",
            Locale::ZhTw => "新增子代理",
            _ => "New subagent",
        },
        TextKey::CatalogSearchSkills => match locale {
            Locale::ZhCn => "搜索技能",
            Locale::ZhTw => "搜尋技能",
            _ => "Search skills",
        },
        TextKey::CatalogSearchMcp => match locale {
            Locale::ZhCn => "搜索服务器",
            Locale::ZhTw => "搜尋伺服器",
            _ => "Search servers",
        },
        TextKey::CatalogSearchSubagents => match locale {
            Locale::ZhCn => "搜索子智能体",
            Locale::ZhTw => "搜尋子代理",
            _ => "Search subagents",
        },
        TextKey::CatalogAddProject => match locale {
            Locale::ZhCn => "添加项目",
            Locale::ZhTw => "新增專案",
            _ => "Add project",
        },
        TextKey::ScheduledPageTitle => match locale {
            Locale::ZhCn => "定时任务",
            Locale::ZhTw => "排程工作",
            _ => "Scheduled tasks",
        },
        TextKey::ScheduledPageCreate => match locale {
            Locale::ZhCn => "创建任务",
            Locale::ZhTw => "建立工作",
            _ => "Create task",
        },
        TextKey::ScheduledPageEmpty => match locale {
            Locale::ZhCn => "暂无已安排任务",
            Locale::ZhTw => "尚無已排程工作",
            _ => "No scheduled tasks yet",
        },
        TextKey::DrawerHomeReview => match locale {
            Locale::ZhCn => "审阅",
            Locale::ZhTw => "審閱",
            _ => "Review",
        },
        TextKey::DrawerCloseTab => match locale {
            Locale::ZhCn => "关闭标签",
            Locale::ZhTw => "關閉分頁",
            Locale::Ja => "タブを閉じる",
            Locale::Ko => "탭 닫기",
            Locale::De => "Tab schließen",
            Locale::Es => "Cerrar pestaña",
            Locale::Fr => "Fermer l’onglet",
            Locale::PtBr => "Fechar aba",
            Locale::En => "Close tab",
        },
        TextKey::DrawerHomeFiles => match locale {
            Locale::ZhCn => "文件管理器",
            Locale::ZhTw => "檔案管理員",
            _ => "File manager",
        },
        TextKey::SettingsSidebarModuleProjectsAdd => match locale {
            Locale::ZhCn => "添加项目按钮",
            Locale::ZhTw => "新增專案按鈕",
            _ => "Add project button",
        },
        TextKey::SettingsSidebarModuleProjectNew => match locale {
            Locale::ZhCn => "在项目中新建会话按钮",
            Locale::ZhTw => "在專案中新增對話按鈕",
            _ => "New session in project button",
        },
        TextKey::SettingsSidebarModuleVersion => match locale {
            Locale::ZhCn => "版本号",
            Locale::ZhTw => "版本號",
            _ => "Build version",
        },
        TextKey::SettingsSidebarModuleReset => match locale {
            Locale::ZhCn => "重置侧栏模块",
            Locale::ZhTw => "重設側欄模組",
            _ => "Reset sidebar modules",
        },
        TextKey::SettingsReplyFontFamily => match locale {
            Locale::ZhCn => "回复字体",
            Locale::ZhTw => "回覆字型",
            _ => "Reply font",
        },
        TextKey::SettingsCodeFontFamily => match locale {
            Locale::ZhCn => "代码块字体",
            Locale::ZhTw => "程式碼區塊字型",
            _ => "Code block font",
        },
        TextKey::SettingsContextRemaining => match locale {
            Locale::ZhCn => "显示剩余上下文",
            Locale::ZhTw => "顯示剩餘上下文",
            _ => "Show remaining context",
        },
        TextKey::SettingsContextDisplay => match locale {
            Locale::ZhCn => "上下文用量显示",
            Locale::ZhTw => "上下文用量顯示",
            _ => "Context usage display",
        },
        TextKey::DialogueRunningProcess => match locale {
            Locale::ZhCn => "自动展开运行中的过程",
            Locale::ZhTw => "自動展開執行中的過程",
            _ => "Auto-expand running activity",
        },
        TextKey::DialogueRunningProcessHelp => match locale {
            Locale::ZhCn => {
                "自动展开当前活动的步骤摘要，已结束分组默认收起。手动展开或收起始终优先。"
            }
            Locale::ZhTw => {
                "自動展開目前活動的步驟摘要，已結束群組預設收起。手動展開或收起始終優先。"
            }
            _ => {
                "Expand current activity summaries and fold settled groups by default. Manual choices always take priority."
            }
        },
        TextKey::DialogueFollowLiveItems => match locale {
            Locale::ZhCn => "实时自动展开当前思考",
            Locale::ZhTw => "即時自動展開目前思考",
            _ => "Auto-expand active thinking",
        },
        TextKey::DialogueFollowLiveItemsHelp => match locale {
            Locale::ZhCn => {
                "开启后，正在思考的内容会自动展开实时查看；完成后自动折叠为单行摘要。工具调用保持折叠，手动切换始终优先。"
            }
            Locale::ZhTw => {
                "開啟後，正在思考的內容會自動展開即時檢視；完成後自動收合為單行摘要。工具呼叫保持收合，手動切換始終優先。"
            }
            _ => {
                "Automatically expand the active streaming thought, then collapse it smoothly once finished. Tool calls stay collapsed by default. Manual choices always take priority."
            }
        },
        TextKey::DialogueToolDurations => match locale {
            Locale::ZhCn => "显示每次工具调用耗时",
            Locale::ZhTw => "顯示每次工具呼叫耗時",
            _ => "Show tool durations",
        },
        TextKey::DialogueToolDurationsHelp => match locale {
            Locale::ZhCn => "在每条工具调用旁显示已记录的耗时。",
            Locale::ZhTw => "在每筆工具呼叫旁顯示已記錄的耗時。",
            _ => "Show measured durations beside individual tool calls.",
        },
        TextKey::DialogueChangedFiles => match locale {
            Locale::ZhCn => "显示本轮修改文件摘要",
            Locale::ZhTw => "顯示本輪修改檔案摘要",
            _ => "Show changed-file summaries",
        },
        TextKey::DialogueChangedFilesHelp => match locale {
            Locale::ZhCn => "在已完成的工具组下方列出文件链接；隐藏摘要不会删除修改记录。",
            Locale::ZhTw => "在已完成的工具群組下方列出檔案連結；隱藏摘要不會刪除修改記錄。",
            _ => {
                "List file links below a finished tool group. Hiding this list does not remove file history."
            }
        },
        TextKey::DialogueTurnStats => match locale {
            Locale::ZhCn => "显示回复耗时、Token 与预估费用",
            Locale::ZhTw => "顯示回覆耗時、Token 與預估費用",
            _ => "Show reply time, tokens and cost",
        },
        TextKey::DialogueTurnStatsHelp => match locale {
            Locale::ZhCn => "在每次回复下方显示有数据的统计项；上下文详情不受影响。",
            Locale::ZhTw => "在每次回覆下方顯示有資料的統計項；上下文詳情不受影響。",
            _ => {
                "Show available statistics below each reply. The context details panel stays available."
            }
        },
        TextKey::SettingsTranscriptDisplay => match locale {
            Locale::ZhCn => "过程显示方式",
            Locale::ZhTw => "過程顯示方式",
            _ => "Process display",
        },
        TextKey::SettingsTranscriptDisplayHelp => match locale {
            Locale::ZhCn => "单独显示命令工具，或与其他活动合并。不会影响工具执行和审批。",
            Locale::ZhTw => "單獨顯示命令工具，或與其他活動合併。不會影響工具執行和核准。",
            _ => {
                "Show command tools as separate rows or group them with other activity. Execution and approvals stay the same."
            }
        },
        TextKey::SettingsTranscriptCommandFirst => match locale {
            Locale::ZhCn => "命令优先",
            Locale::ZhTw => "命令優先",
            _ => "Command first",
        },
        TextKey::SettingsTranscriptFullyFolded => match locale {
            Locale::ZhCn => "完全折叠",
            Locale::ZhTw => "完全摺疊",
            _ => "Fully folded",
        },
        TextKey::SettingsTranscriptLinkTarget => match locale {
            Locale::ZhCn => "消息中的网页链接打开方式",
            Locale::ZhTw => "訊息中的網頁連結開啟方式",
            _ => "Open web links in messages",
        },
        TextKey::SettingsTranscriptLinkEmbedded => match locale {
            Locale::ZhCn => "内置浏览器",
            Locale::ZhTw => "內建瀏覽器",
            _ => "Built-in browser",
        },
        TextKey::SettingsTranscriptLinkExternal => match locale {
            Locale::ZhCn => "系统浏览器",
            Locale::ZhTw => "系統瀏覽器",
            _ => "System browser",
        },
        TextKey::ContextRemainingSuffix => match locale {
            Locale::ZhCn => "剩余",
            Locale::ZhTw => "剩餘",
            _ => "remaining",
        },
        TextKey::SettingsSidebarLoadMore => match locale {
            Locale::ZhCn => "加载更多",
            Locale::ZhTw => "載入更多",
            _ => "Load more",
        },
        TextKey::SettingsSidebarRunningBadge => match locale {
            Locale::ZhCn => "运行中会话计数",
            Locale::ZhTw => "執行中對話計數",
            _ => "Running sessions badge",
        },
        TextKey::SettingsVoiceEnableBeforeRecording => match locale {
            Locale::ZhCn => "请先在设置 → 语音中启用麦克风听写。",
            Locale::ZhTw => "請先在設定 → 語音中啟用麥克風聽寫。",
            _ => "Enable microphone dictation in Settings > Voice to record.",
        },
        TextKey::SettingsVoiceMissingProvider => match locale {
            Locale::ZhCn => "服务商不可用",
            Locale::ZhTw => "提供者無法使用",
            _ => "Unavailable provider",
        },
        TextKey::SettingsDisplay => match locale {
            Locale::ZhCn => "显示",
            Locale::ZhTw => "顯示",
            _ => "Display",
        },
        TextKey::SettingsInput => match locale {
            Locale::ZhCn => "输入",
            Locale::ZhTw => "輸入",
            _ => "Input",
        },
        TextKey::SettingsSidebar => match locale {
            Locale::ZhCn => "侧边栏",
            Locale::ZhTw => "側邊欄",
            _ => "Sidebar",
        },
        TextKey::SettingsSidebarIndicators => match locale {
            Locale::ZhCn => "会话运行图标动画",
            Locale::ZhTw => "對話執行圖示動畫",
            _ => "Animate running session icons",
        },
        TextKey::SettingsSidebarTimestamps => match locale {
            Locale::ZhCn => "会话时间",
            Locale::ZhTw => "對話時間",
            _ => "Session timestamps",
        },
        TextKey::SettingsInterfaceFont => match locale {
            Locale::ZhCn => "界面字体",
            Locale::ZhTw => "介面字型",
            _ => "Interface font",
        },
        TextKey::SettingsReplySize => match locale {
            Locale::ZhCn => "回复字号",
            Locale::ZhTw => "回覆字級",
            _ => "Reply text size",
        },
        TextKey::SettingsAutoCollapseThinking => match locale {
            Locale::ZhCn => "默认紧凑显示思考摘要",
            Locale::ZhTw => "預設緊湊顯示思考摘要",
            _ => "Compact thinking by default",
        },
        TextKey::SettingsContextUsage => match locale {
            Locale::ZhCn => "显示上下文用量",
            Locale::ZhTw => "顯示上下文用量",
            _ => "Show context usage",
        },
        TextKey::SettingsEnterToSend => match locale {
            Locale::ZhCn => "回车发送",
            Locale::ZhTw => "Enter 送出",
            _ => "Enter to send",
        },
        TextKey::SettingsEnterToSendHelp => match locale {
            Locale::ZhCn => "关闭后，回车换行。使用 Ctrl+Enter 或 ⌘+Enter 发送。",
            Locale::ZhTw => "關閉後，Enter 換行。使用 Ctrl+Enter 或 ⌘+Enter 送出。",
            _ => "When disabled, Enter inserts a new line. Use Ctrl+Enter or ⌘+Enter to send.",
        },
        TextKey::SettingsResetAllShortcuts => match locale {
            Locale::ZhCn => "重置所有快捷键",
            Locale::ZhTw => "重設所有快捷鍵",
            _ => "Reset all shortcuts",
        },
        TextKey::SettingsVoiceMicrophone => match locale {
            Locale::ZhCn => "启用麦克风听写",
            Locale::ZhTw => "啟用麥克風聽寫",
            _ => "Enable microphone dictation",
        },
        TextKey::SettingsVoiceMicrophoneHelp => match locale {
            Locale::ZhCn => "从输入框录音并将转写结果插入草稿，不会自动发送消息。",
            Locale::ZhTw => "從輸入框錄音並將轉寫結果插入草稿，不會自動送出訊息。",
            _ => {
                "Record from the composer and insert the transcription as a draft. This does not send a message."
            }
        },
        TextKey::SettingsVoiceProvider => match locale {
            Locale::ZhCn => "转写服务商",
            Locale::ZhTw => "轉寫提供者",
            _ => "Transcription provider",
        },
        TextKey::SettingsVoiceActiveProvider => match locale {
            Locale::ZhCn => "当前聊天服务商",
            Locale::ZhTw => "目前聊天提供者",
            _ => "Active chat provider",
        },
        TextKey::SettingsInterface => match locale {
            Locale::En => "Interface",
            Locale::ZhCn => "界面",
            Locale::ZhTw => "介面",
            Locale::Ja => "インターフェース",
            Locale::Ko => "인터페이스",
            Locale::De => "Oberfläche",
            Locale::Es => "Interfaz",
            Locale::Fr => "Interface",
            Locale::PtBr => "Interface",
        },
        TextKey::SettingsVoice => match locale {
            Locale::En => "Voice",
            Locale::ZhCn => "语音",
            Locale::ZhTw => "語音",
            Locale::Ja => "音声",
            Locale::Ko => "음성",
            Locale::De => "Spracheingabe",
            Locale::Es => "Voz",
            Locale::Fr => "Voix",
            Locale::PtBr => "Voz",
        },
        TextKey::SettingsBehavior => match locale {
            Locale::En => "Behavior",
            Locale::ZhCn => "行为",
            Locale::ZhTw => "行為",
            Locale::Ja => "動作",
            Locale::Ko => "동작",
            Locale::De => "Verhalten",
            Locale::Es => "Comportamiento",
            Locale::Fr => "Comportement",
            Locale::PtBr => "Comportamento",
        },
        TextKey::SettingsModels => match locale {
            Locale::En => "Models",
            Locale::ZhCn => "模型",
            Locale::ZhTw => "模型",
            Locale::Ja => "モデル",
            Locale::Ko => "모델",
            Locale::De => "Modelle",
            Locale::Es => "Modelos",
            Locale::Fr => "Modèles",
            Locale::PtBr => "Modelos",
        },
        TextKey::SettingsInstructions => match locale {
            Locale::En => "Instructions",
            Locale::ZhCn => "指令",
            Locale::ZhTw => "指令",
            Locale::Ja => "指示",
            Locale::Ko => "지침",
            Locale::De => "Anweisungen",
            Locale::Es => "Instrucciones",
            Locale::Fr => "Instructions",
            Locale::PtBr => "Instruções",
        },
        TextKey::SettingsSystem => match locale {
            Locale::En => "System",
            Locale::ZhCn => "系统",
            Locale::ZhTw => "系統",
            Locale::Ja => "システム",
            Locale::Ko => "시스템",
            Locale::De => "System",
            Locale::Es => "Sistema",
            Locale::Fr => "Système",
            Locale::PtBr => "Sistema",
        },
        TextKey::SettingsCloudSync => match locale {
            Locale::En => "Cloud sync",
            Locale::ZhCn => "云同步",
            Locale::ZhTw => "雲端同步",
            Locale::Ja => "クラウド同期",
            Locale::Ko => "클라우드 동기화",
            Locale::De => "Cloud-Synchronisierung",
            Locale::Es => "Sincronización en la nube",
            Locale::Fr => "Synchronisation cloud",
            Locale::PtBr => "Sincronização na nuvem",
        },
        TextKey::SettingsRemoteHosts => match locale {
            Locale::En => "Remote Hosts",
            Locale::ZhCn => "远程主机",
            Locale::ZhTw => "遠端主機",
            Locale::Ja => "リモートホスト",
            Locale::Ko => "원격 호스트",
            Locale::De => "Remote-Hosts",
            Locale::Es => "Hosts remotos",
            Locale::Fr => "Hôtes distants",
            Locale::PtBr => "Hosts remotos",
        },
        TextKey::SettingsInfo => match locale {
            Locale::En => "Info",
            Locale::ZhCn => "信息",
            Locale::ZhTw => "資訊",
            Locale::Ja => "情報",
            Locale::Ko => "정보",
            Locale::De => "Info",
            Locale::Es => "Información",
            Locale::Fr => "Informations",
            Locale::PtBr => "Informações",
        },
        TextKey::SettingsSchedules => match locale {
            Locale::En => "Scheduled tasks",
            Locale::ZhCn => "定时任务",
            Locale::ZhTw => "排程任務",
            Locale::Ja => "スケジュール",
            Locale::Ko => "예약 작업",
            Locale::De => "Geplante Aufgaben",
            Locale::Es => "Tareas programadas",
            Locale::Fr => "Tâches planifiées",
            Locale::PtBr => "Tarefas agendadas",
        },
        TextKey::SettingsGroupExtensions => match locale {
            Locale::En => "Extensions",
            Locale::ZhCn => "扩展",
            Locale::ZhTw => "擴充",
            Locale::Ja => "拡張機能",
            Locale::Ko => "확장",
            Locale::De => "Erweiterungen",
            Locale::Es => "Extensiones",
            Locale::Fr => "Extensions",
            Locale::PtBr => "Extensões",
        },
        TextKey::CloseSettings => match locale {
            Locale::En => "Close settings",
            Locale::ZhCn => "关闭设置",
            Locale::ZhTw => "關閉設定",
            Locale::Ja => "設定を閉じる",
            Locale::Ko => "설정 닫기",
            Locale::De => "Einstellungen schließen",
            Locale::Es => "Cerrar configuración",
            Locale::Fr => "Fermer les paramètres",
            Locale::PtBr => "Fechar configurações",
        },
        TextKey::SettingsExperimental => match locale {
            Locale::En => "Experimental",
            Locale::ZhCn => "实验性",
            Locale::ZhTw => "實驗性",
            Locale::Ja => "試験的",
            Locale::Ko => "실험적",
            Locale::De => "Experimentell",
            Locale::Es => "Experimental",
            Locale::Fr => "Expérimental",
            Locale::PtBr => "Experimental",
        },
        TextKey::SettingsGroupSystem => match locale {
            Locale::En => "System",
            Locale::ZhCn => "系统",
            Locale::ZhTw => "系統",
            Locale::Ja => "システム",
            Locale::Ko => "시스템",
            Locale::De => "System",
            Locale::Es => "Sistema",
            Locale::Fr => "Système",
            Locale::PtBr => "Sistema",
        },
        TextKey::TabAi => match locale {
            Locale::En => "AI & Capabilities",
            Locale::ZhCn => "AI 与能力",
            Locale::ZhTw => "AI 與能力",
            Locale::Ja => "AI と機能",
            Locale::Ko => "AI 및 기능",
            Locale::De => "KI & Funktionen",
            Locale::Es => "IA y capacidades",
            Locale::Fr => "IA et capacités",
            Locale::PtBr => "IA e recursos",
        },
        TextKey::DefaultModelTitle => match locale {
            Locale::En => "Default model",
            Locale::ZhCn => "默认模型",
            Locale::ZhTw => "預設模型",
            Locale::Ja => "デフォルトモデル",
            Locale::Ko => "기본 모델",
            Locale::De => "Standardmodell",
            Locale::Es => "Modelo predeterminado",
            Locale::Fr => "Modèle par défaut",
            Locale::PtBr => "Modelo padrão",
        },
        TextKey::AiServicesTitle => match locale {
            Locale::En => "AI services",
            Locale::ZhCn => "AI 服务",
            Locale::ZhTw => "AI 服務",
            Locale::Ja => "AI サービス",
            Locale::Ko => "AI 서비스",
            Locale::De => "KI-Dienste",
            Locale::Es => "Servicios de IA",
            Locale::Fr => "Services IA",
            Locale::PtBr => "Serviços de IA",
        },
        TextKey::AddService => match locale {
            Locale::En => "Add service",
            Locale::ZhCn => "添加服务",
            Locale::ZhTw => "新增服務",
            Locale::Ja => "サービスを追加",
            Locale::Ko => "서비스 추가",
            Locale::De => "Dienst hinzufügen",
            Locale::Es => "Añadir servicio",
            Locale::Fr => "Ajouter un service",
            Locale::PtBr => "Adicionar serviço",
        },
        TextKey::DefaultBadge => match locale {
            Locale::En => "Default",
            Locale::ZhCn => "默认",
            Locale::ZhTw => "預設",
            Locale::Ja => "デフォルト",
            Locale::Ko => "기본",
            Locale::De => "Standard",
            Locale::Es => "Predeterminado",
            Locale::Fr => "Par défaut",
            Locale::PtBr => "Padrão",
        },
        TextKey::SetAsDefault => match locale {
            Locale::En => "Set as default",
            Locale::ZhCn => "设为默认",
            Locale::ZhTw => "設為預設",
            Locale::Ja => "デフォルトに設定",
            Locale::Ko => "기본으로 설정",
            Locale::De => "Als Standard festlegen",
            Locale::Es => "Establecer como predeterminado",
            Locale::Fr => "Définir par défaut",
            Locale::PtBr => "Definir como padrão",
        },
        TextKey::MoveUp => match locale {
            Locale::En => "Move up",
            Locale::ZhCn => "上移",
            Locale::ZhTw => "上移",
            Locale::Ja => "上へ移動",
            Locale::Ko => "위로 이동",
            Locale::De => "Nach oben",
            Locale::Es => "Subir",
            Locale::Fr => "Monter",
            Locale::PtBr => "Mover para cima",
        },
        TextKey::MoveDown => match locale {
            Locale::En => "Move down",
            Locale::ZhCn => "下移",
            Locale::ZhTw => "下移",
            Locale::Ja => "下へ移動",
            Locale::Ko => "아래로 이동",
            Locale::De => "Nach unten",
            Locale::Es => "Bajar",
            Locale::Fr => "Descendre",
            Locale::PtBr => "Mover para baixo",
        },
        TextKey::ModelsConfiguredSuffix => match locale {
            Locale::En => "models",
            Locale::ZhCn => "个模型",
            Locale::ZhTw => "個模型",
            Locale::Ja => "モデル",
            Locale::Ko => "개 모델",
            Locale::De => "Modelle",
            Locale::Es => "modelos",
            Locale::Fr => "modèles",
            Locale::PtBr => "modelos",
        },
        TextKey::EditServiceTitle => match locale {
            Locale::En => "Edit service",
            Locale::ZhCn => "编辑服务",
            Locale::ZhTw => "編輯服務",
            Locale::Ja => "サービスを編集",
            Locale::Ko => "서비스 편집",
            Locale::De => "Dienst bearbeiten",
            Locale::Es => "Editar servicio",
            Locale::Fr => "Modifier le service",
            Locale::PtBr => "Editar serviço",
        },
        TextKey::CapabilityReasoning => match locale {
            Locale::En => "Reasoning",
            Locale::ZhCn => "深度推理",
            Locale::ZhTw => "深度推理",
            Locale::Ja => "推論",
            Locale::Ko => "심층 추론",
            Locale::De => "Schlussfolgern",
            Locale::Es => "Razonamiento",
            Locale::Fr => "Raisonnement",
            Locale::PtBr => "Raciocínio",
        },
        TextKey::AvailableModelsSection => match locale {
            Locale::En => "Available models",
            Locale::ZhCn => "可用模型",
            Locale::ZhTw => "可用模型",
            Locale::Ja => "利用可能なモデル",
            Locale::Ko => "사용 가능한 모델",
            Locale::De => "Verfügbare Modelle",
            Locale::Es => "Modelos disponibles",
            Locale::Fr => "Modèles disponibles",
            Locale::PtBr => "Modelos disponíveis",
        },
        TextKey::AiAgentDefaultsTitle => match locale {
            Locale::En => "Agent defaults",
            Locale::ZhCn => "智能体默认设置",
            Locale::ZhTw => "智慧體預設設定",
            Locale::Ja => "エージェントの既定値",
            Locale::Ko => "에이전트 기본값",
            Locale::De => "Agent-Standardwerte",
            Locale::Es => "Valores predeterminados del agente",
            Locale::Fr => "Valeurs par défaut de l'agent",
            Locale::PtBr => "Padrões do agente",
        },
        TextKey::AgentDefaultPermissionHelp => match locale {
            Locale::ZhCn => "仅用于新会话，不改动已打开会话的权限。",
            Locale::ZhTw => "僅用於新工作階段，不變更已開啟工作階段的權限。",
            _ => "Applies to new sessions, without changing permissions in open sessions.",
        },
        TextKey::SessionAutoArchiveLabel => match locale {
            Locale::ZhCn => "自动归档不活跃会话",
            Locale::ZhTw => "自動封存不活躍的工作階段",
            _ => "Auto-archive inactive sessions",
        },
        TextKey::SessionAutoArchiveHelp => match locale {
            Locale::ZhCn => {
                "启动时归档超过此期限的闲置主会话，不删除记录，也不处理带工作树的会话。"
            }
            Locale::ZhTw => {
                "啟動時封存逾期的閒置主工作階段，不刪除記錄，也不處理含工作樹的工作階段。"
            }
            _ => {
                "At startup, archive inactive top-level chats after this interval. Chats with worktrees are kept and no history is deleted."
            }
        },
        TextKey::DefaultAgentModeLabel => match locale {
            Locale::En => "Default mode",
            Locale::ZhCn => "默认模式",
            Locale::ZhTw => "預設模式",
            Locale::Ja => "既定のモード",
            Locale::Ko => "기본 모드",
            Locale::De => "Standardmodus",
            Locale::Es => "Modo predeterminado",
            Locale::Fr => "Mode par défaut",
            Locale::PtBr => "Modo padrão",
        },
        TextKey::DefaultThinkingLabel => match locale {
            Locale::En => "Default reasoning level",
            Locale::ZhCn => "默认推理档位",
            Locale::ZhTw => "預設推理等級",
            Locale::Ja => "既定の推論レベル",
            Locale::Ko => "기본 추론 수준",
            Locale::De => "Standard-Denkstufe",
            Locale::Es => "Nivel de razonamiento",
            Locale::Fr => "Niveau de raisonnement",
            Locale::PtBr => "Nível de raciocínio",
        },
        TextKey::WebSearchTitle => match locale {
            Locale::En => "Web search",
            Locale::ZhCn => "联网搜索",
            Locale::ZhTw => "聯網搜尋",
            Locale::Ja => "ウェブ検索",
            Locale::Ko => "웹 검색",
            Locale::De => "Websuche",
            Locale::Es => "Búsqueda web",
            Locale::Fr => "Recherche web",
            Locale::PtBr => "Pesquisa na web",
        },
        TextKey::WebSearchBackendLabel => match locale {
            Locale::En => "Search backend",
            Locale::ZhCn => "搜索后端",
            Locale::ZhTw => "搜尋後端",
            Locale::Ja => "検索バックエンド",
            Locale::Ko => "검색 백엔드",
            Locale::De => "Such-Backend",
            Locale::Es => "Motor de búsqueda",
            Locale::Fr => "Moteur de recherche",
            Locale::PtBr => "Backend de pesquisa",
        },
        TextKey::WebSearchEndpointLabel => match locale {
            Locale::En => "Endpoint URL",
            Locale::ZhCn => "端点地址",
            Locale::ZhTw => "端點網址",
            Locale::Ja => "エンドポイント URL",
            Locale::Ko => "엔드포인트 URL",
            Locale::De => "Endpunkt-URL",
            Locale::Es => "URL del endpoint",
            Locale::Fr => "URL du point de terminaison",
            Locale::PtBr => "URL do endpoint",
        },
        TextKey::ToolBudgetTitle => match locale {
            Locale::En => "Dynamic tool budget",
            Locale::ZhCn => "动态工具预算",
            Locale::ZhTw => "動態工具預算",
            Locale::Ja => "動的ツール予算",
            Locale::Ko => "동적 도구 예산",
            Locale::De => "Dynamisches Tool-Budget",
            Locale::Es => "Presupuesto dinámico de herramientas",
            Locale::Fr => "Budget d'outils dynamique",
            Locale::PtBr => "Orçamento dinâmico de ferramentas",
        },
        TextKey::ToolBudgetEnabledLabel => match locale {
            Locale::En => "Enable lazy tool activation",
            Locale::ZhCn => "启用懒加载工具",
            Locale::ZhTw => "啟用延遲載入工具",
            Locale::Ja => "ツールの遅延有効化",
            Locale::Ko => "지연 도구 활성화",
            Locale::De => "Verzögerte Tool-Aktivierung",
            Locale::Es => "Activar carga diferida de herramientas",
            Locale::Fr => "Activer l'activation différée des outils",
            Locale::PtBr => "Ativar ativação tardia de ferramentas",
        },
        TextKey::ToolBudgetMaxLabel => match locale {
            Locale::En => "Max direct tools",
            Locale::ZhCn => "直发工具上限",
            Locale::ZhTw => "直接工具上限",
            Locale::Ja => "直接送信ツール上限",
            Locale::Ko => "직접 전송 도구 상한",
            Locale::De => "Max. direkte Tools",
            Locale::Es => "Máximo de herramientas directas",
            Locale::Fr => "Outils directs max",
            Locale::PtBr => "Máximo de ferramentas diretas",
        },
        TextKey::ImageGenTitle => match locale {
            Locale::En => "Image generation",
            Locale::ZhCn => "图像生成",
            Locale::ZhTw => "圖像生成",
            Locale::Ja => "画像生成",
            Locale::Ko => "이미지 생성",
            Locale::De => "Bilderzeugung",
            Locale::Es => "Generación de imágenes",
            Locale::Fr => "Génération d'images",
            Locale::PtBr => "Geração de imagens",
        },
        TextKey::ImageGenModelLabel => match locale {
            Locale::En => "Image model",
            Locale::ZhCn => "生图模型",
            Locale::ZhTw => "生圖模型",
            Locale::Ja => "画像モデル",
            Locale::Ko => "이미지 모델",
            Locale::De => "Bildmodell",
            Locale::Es => "Modelo de imagen",
            Locale::Fr => "Modèle d'image",
            Locale::PtBr => "Modelo de imagem",
        },
        TextKey::ImageGenSizeLabel => match locale {
            Locale::En => "Image size",
            Locale::ZhCn => "图像尺寸",
            Locale::ZhTw => "圖像尺寸",
            Locale::Ja => "画像サイズ",
            Locale::Ko => "이미지 크기",
            Locale::De => "Bildgröße",
            Locale::Es => "Tamaño de imagen",
            Locale::Fr => "Taille de l'image",
            Locale::PtBr => "Tamanho da imagem",
        },
        TextKey::ImageGenQualityLabel => match locale {
            Locale::En => "Image quality",
            Locale::ZhCn => "图像质量",
            Locale::ZhTw => "圖像品質",
            Locale::Ja => "画像品質",
            Locale::Ko => "이미지 품질",
            Locale::De => "Bildqualität",
            Locale::Es => "Calidad de imagen",
            Locale::Fr => "Qualité de l'image",
            Locale::PtBr => "Qualidade da imagem",
        },
        TextKey::VoiceTitle => match locale {
            Locale::En => "Voice & Whisper",
            Locale::ZhCn => "语音与 Whisper",
            Locale::ZhTw => "語音與 Whisper",
            Locale::Ja => "音声と Whisper",
            Locale::Ko => "음성 및 Whisper",
            Locale::De => "Sprache & Whisper",
            Locale::Es => "Voz y Whisper",
            Locale::Fr => "Voix et Whisper",
            Locale::PtBr => "Voz e Whisper",
        },
        TextKey::VoiceSttModelLabel => match locale {
            Locale::En => "Speech-to-text model",
            Locale::ZhCn => "语音识别模型",
            Locale::ZhTw => "語音辨識模型",
            Locale::Ja => "音声認識モデル",
            Locale::Ko => "음성 인식 모델",
            Locale::De => "Spracherkennungsmodell",
            Locale::Es => "Modelo de voz a texto",
            Locale::Fr => "Modèle de reconnaissance vocale",
            Locale::PtBr => "Modelo de fala para texto",
        },
        TextKey::VoiceLanguageLabel => match locale {
            Locale::En => "Language hint",
            Locale::ZhCn => "语言提示",
            Locale::ZhTw => "語言提示",
            Locale::Ja => "言語ヒント",
            Locale::Ko => "언어 힌트",
            Locale::De => "Sprachhinweis",
            Locale::Es => "Idioma sugerido",
            Locale::Fr => "Langue suggérée",
            Locale::PtBr => "Idioma sugerido",
        },
        TextKey::VoiceUseLocalLabel => match locale {
            Locale::En => "Use local Whisper",
            Locale::ZhCn => "使用本地 Whisper",
            Locale::ZhTw => "使用本機 Whisper",
            Locale::Ja => "ローカル Whisper を使用",
            Locale::Ko => "로컬 Whisper 사용",
            Locale::De => "Lokales Whisper verwenden",
            Locale::Es => "Usar Whisper local",
            Locale::Fr => "Utiliser Whisper local",
            Locale::PtBr => "Usar Whisper local",
        },
        TextKey::VoiceLocalBinLabel => match locale {
            Locale::En => "Whisper executable",
            Locale::ZhCn => "Whisper 可执行文件",
            Locale::ZhTw => "Whisper 執行檔",
            Locale::Ja => "Whisper 実行ファイル",
            Locale::Ko => "Whisper 실행 파일",
            Locale::De => "Whisper-Programmdatei",
            Locale::Es => "Ejecutable de Whisper",
            Locale::Fr => "Exécutable Whisper",
            Locale::PtBr => "Executável do Whisper",
        },
        TextKey::VoiceLocalModelLabel => match locale {
            Locale::En => "Local model path",
            Locale::ZhCn => "本地模型路径",
            Locale::ZhTw => "本機模型路徑",
            Locale::Ja => "ローカルモデルパス",
            Locale::Ko => "로컬 모델 경로",
            Locale::De => "Lokaler Modellpfad",
            Locale::Es => "Ruta del modelo local",
            Locale::Fr => "Chemin du modèle local",
            Locale::PtBr => "Caminho do modelo local",
        },
        TextKey::CloseToTrayLabel => match locale {
            Locale::En => "Close to tray",
            Locale::ZhCn => "关闭时最小化到托盘",
            Locale::ZhTw => "關閉時最小化到系統匣",
            Locale::Ja => "トレイに最小化",
            Locale::Ko => "트레이로 최소화",
            Locale::De => "In den Infobereich schließen",
            Locale::Es => "Cerrar a la bandeja",
            Locale::Fr => "Réduire dans la barre",
            Locale::PtBr => "Fechar para a bandeja",
        },
        TextKey::CloseToTrayDesc => match locale {
            Locale::En => "Hide the window to the system tray instead of quitting.",
            Locale::ZhCn => "关闭窗口时隐藏到系统托盘，而不是退出应用。",
            Locale::ZhTw => "關閉視窗時隱藏到系統匣，而不是結束應用程式。",
            Locale::Ja => "終了せずにシステムトレイへ隠します。",
            Locale::Ko => "앱을 종료하지 않고 시스템 트레이로 숨깁니다.",
            Locale::De => "Fenster im Infobereich ausblenden statt beenden.",
            Locale::Es => "Ocultar la ventana en la bandeja del sistema en lugar de salir.",
            Locale::Fr => "Masquer la fenêtre dans la barre système au lieu de quitter.",
            Locale::PtBr => "Ocultar a janela na bandeja do sistema em vez de sair.",
        },
        TextKey::KeepAwakeLabel => match locale {
            Locale::En => "Keep computer awake",
            Locale::ZhCn => "保持系统唤醒",
            Locale::ZhTw => "保持系統喚醒",
            Locale::Ja => "スリープを防止",
            Locale::Ko => "절전 방지",
            Locale::De => "Rechner wach halten",
            Locale::Es => "Mantener el equipo activo",
            Locale::Fr => "Garder l'ordinateur éveillé",
            Locale::PtBr => "Manter o computador ativo",
        },
        TextKey::KeepAwakeDesc => match locale {
            Locale::En => "Prevent sleep while an agent turn is running.",
            Locale::ZhCn => "智能体执行任务时阻止系统休眠。",
            Locale::ZhTw => "智慧體執行任務時阻止系統休眠。",
            Locale::Ja => "エージェントの実行中はスリープしません。",
            Locale::Ko => "에이전트 작업 실행 중 절전을 방지합니다.",
            Locale::De => "Ruhezustand während Agent-Läufen verhindern.",
            Locale::Es => "Evitar la suspensión mientras el agente trabaja.",
            Locale::Fr => "Empêcher la veille pendant l'exécution de l'agent.",
            Locale::PtBr => "Impedir a suspensão enquanto o agente executa.",
        },
        TextKey::TurnCeilingTitle => match locale {
            Locale::En => "Per-turn permission ceiling",
            Locale::ZhCn => "回合权限上限",
            Locale::ZhTw => "回合權限上限",
            Locale::Ja => "ターン権限の上限",
            Locale::Ko => "턴 권한 상한",
            Locale::De => "Berechtigungsobergrenze pro Runde",
            Locale::Es => "Límite de permisos por turno",
            Locale::Fr => "Plafond de permissions par tour",
            Locale::PtBr => "Limite de permissões por turno",
        },
        TextKey::TurnCeilingReadOnly => match locale {
            Locale::En => "Read only",
            Locale::ZhCn => "只读",
            Locale::ZhTw => "唯讀",
            Locale::Ja => "読み取り専用",
            Locale::Ko => "읽기 전용",
            Locale::De => "Nur lesen",
            Locale::Es => "Solo lectura",
            Locale::Fr => "Lecture seule",
            Locale::PtBr => "Somente leitura",
        },
        TextKey::TurnCeilingAllowEdits => match locale {
            Locale::En => "Allow edits",
            Locale::ZhCn => "允许编辑",
            Locale::ZhTw => "允許編輯",
            Locale::Ja => "編集を許可",
            Locale::Ko => "편집 허용",
            Locale::De => "Bearbeitungen erlauben",
            Locale::Es => "Permitir ediciones",
            Locale::Fr => "Autoriser les modifications",
            Locale::PtBr => "Permitir edições",
        },
        TextKey::TurnCeilingFull => match locale {
            Locale::En => "Full access",
            Locale::ZhCn => "完全访问",
            Locale::ZhTw => "完全存取",
            Locale::Ja => "フルアクセス",
            Locale::Ko => "전체 액세스",
            Locale::De => "Vollzugriff",
            Locale::Es => "Acceso completo",
            Locale::Fr => "Accès complet",
            Locale::PtBr => "Acesso total",
        },
        TextKey::ExternalGrantsTitle => match locale {
            Locale::En => "External path grants",
            Locale::ZhCn => "工作区外路径授权",
            Locale::ZhTw => "工作區外路徑授權",
            Locale::Ja => "ワークスペース外のパス許可",
            Locale::Ko => "작업 공간 외 경로 허용",
            Locale::De => "Freigaben außerhalb des Arbeitsbereichs",
            Locale::Es => "Permisos de rutas externas",
            Locale::Fr => "Autorisations de chemins externes",
            Locale::PtBr => "Permissões de caminhos externos",
        },
        TextKey::ExternalGrantsEmpty => match locale {
            Locale::En => "No external paths granted",
            Locale::ZhCn => "尚未授权任何外部路径",
            Locale::ZhTw => "尚未授權任何外部路徑",
            Locale::Ja => "許可された外部パスはありません",
            Locale::Ko => "허용된 외부 경로가 없습니다",
            Locale::De => "Keine externen Pfade freigegeben",
            Locale::Es => "No se han autorizado rutas externas",
            Locale::Fr => "Aucun chemin externe autorisé",
            Locale::PtBr => "Nenhum caminho externo autorizado",
        },
        TextKey::AddPathGrantLabel => match locale {
            Locale::En => "Add path",
            Locale::ZhCn => "添加路径",
            Locale::ZhTw => "新增路徑",
            Locale::Ja => "パスを追加",
            Locale::Ko => "경로 추가",
            Locale::De => "Pfad hinzufügen",
            Locale::Es => "Añadir ruta",
            Locale::Fr => "Ajouter un chemin",
            Locale::PtBr => "Adicionar caminho",
        },
        TextKey::TaskPromptLabel => match locale {
            Locale::En => "Task prompt",
            Locale::ZhCn => "任务指令 (Prompt)",
            Locale::ZhTw => "任務指令 (Prompt)",
            Locale::Ja => "タスク指示 (Prompt)",
            Locale::Ko => "작업 지시 (Prompt)",
            Locale::De => "Aufgaben-Prompt",
            Locale::Es => "Instrucción de tarea",
            Locale::Fr => "Instruction de tâche",
            Locale::PtBr => "Instrução da tarefa",
        },
        TextKey::VoiceRecordStartTip => match locale {
            Locale::En => "Start live voice input (/mic)",
            Locale::ZhCn => "开始实时语音输入 (/mic)",
            Locale::ZhTw => "開始即時語音輸入 (/mic)",
            Locale::Ja => "リアルタイム音声入力を開始 (/mic)",
            Locale::Ko => "실시간 음성 입력 시작 (/mic)",
            Locale::De => "Live-Spracheingabe starten (/mic)",
            Locale::Es => "Iniciar entrada de voz (/mic)",
            Locale::Fr => "Démarrer la dictée vocale (/mic)",
            Locale::PtBr => "Iniciar entrada de voz (/mic)",
        },
        TextKey::VoiceRecordStopTip => match locale {
            Locale::En => "Stop voice recording and transcribe",
            Locale::ZhCn => "停止录音并转写文字",
            Locale::ZhTw => "停止錄音並轉寫文字",
            Locale::Ja => "録音を停止して文字起こし",
            Locale::Ko => "녹음 중지 및 텍스트 변환",
            Locale::De => "Sprachaufnahme stoppen und transkribieren",
            Locale::Es => "Detener grabación y transcribir",
            Locale::Fr => "Arrêter l'enregistrement et transcrire",
            Locale::PtBr => "Parar gravação e transcrever",
        },
        TextKey::PreviewRendered => match locale {
            Locale::En => "Preview",
            Locale::ZhCn => "渲染",
            Locale::ZhTw => "渲染",
            Locale::Ja => "プレビュー",
            Locale::Ko => "미리보기",
            Locale::De => "Vorschau",
            Locale::Es => "Vista previa",
            Locale::Fr => "Aperçu",
            Locale::PtBr => "Visualizar",
        },
        TextKey::PreviewSource => match locale {
            Locale::En => "Source",
            Locale::ZhCn => "源码",
            Locale::ZhTw => "原始碼",
            Locale::Ja => "ソース",
            Locale::Ko => "소스",
            Locale::De => "Quelltext",
            Locale::Es => "Código",
            Locale::Fr => "Source",
            Locale::PtBr => "Código",
        },
        TextKey::PromptCancel => match locale {
            Locale::En => "Cancel",
            Locale::ZhCn => "取消",
            Locale::ZhTw => "取消",
            Locale::Ja => "キャンセル",
            Locale::Ko => "취소",
            Locale::De => "Abbrechen",
            Locale::Es => "Cancelar",
            Locale::Fr => "Annuler",
            Locale::PtBr => "Cancelar",
        },
        TextKey::PromptChooseFolder => match locale {
            Locale::En => "Choose folder…",
            Locale::ZhCn => "选择目录…",
            Locale::ZhTw => "選擇目錄…",
            Locale::Ja => "フォルダーを選択…",
            Locale::Ko => "폴더 선택…",
            Locale::De => "Ordner wählen…",
            Locale::Es => "Elegir carpeta…",
            Locale::Fr => "Choisir un dossier…",
            Locale::PtBr => "Escolher pasta…",
        },
        TextKey::WorkspaceUnavailableTitle => match locale {
            Locale::En => "Workspace unavailable. No session created.",
            Locale::ZhCn => "项目目录不可用，未创建会话",
            Locale::ZhTw => "專案目錄不可用，未建立對話",
            Locale::Ja => "ワークスペースが利用できないためセッションを作成できませんでした",
            Locale::Ko => "작업 공간을 사용할 수 없어 세션이 생성되지 않았습니다",
            Locale::De => "Arbeitsbereich nicht verfügbar. Keine Sitzung erstellt.",
            Locale::Es => "Espacio de trabajo no disponible. No se creó ninguna sesión.",
            Locale::Fr => "Espace de travail indisponible. Aucune session créée.",
            Locale::PtBr => "Espaço de trabalho indisponível. Nenhuma sessão criada.",
        },
        TextKey::DeleteFileTitle => match locale {
            Locale::En => "Permanently delete this file?",
            Locale::ZhCn => "永久删除此文件？",
            Locale::ZhTw => "永久刪除此檔案？",
            Locale::Ja => "このファイルを完全に削除しますか？",
            Locale::Ko => "이 파일을 영구적으로 삭제하시겠습니까?",
            Locale::De => "Diese Datei endgültig löschen?",
            Locale::Es => "¿Eliminar este archivo permanentemente?",
            Locale::Fr => "Supprimer définitivement ce fichier ?",
            Locale::PtBr => "Excluir este arquivo permanentemente?",
        },
        TextKey::DeleteFileConfirm => match locale {
            Locale::En => "Delete file",
            Locale::ZhCn => "删除文件",
            Locale::ZhTw => "刪除檔案",
            Locale::Ja => "ファイルを削除",
            Locale::Ko => "파일 삭제",
            Locale::De => "Datei löschen",
            Locale::Es => "Eliminar archivo",
            Locale::Fr => "Supprimer le fichier",
            Locale::PtBr => "Excluir arquivo",
        },
        TextKey::DeleteUntrackedTitle => match locale {
            Locale::En => "Git cannot restore this untracked file. Delete it?",
            Locale::ZhCn => "未跟踪的文件无法从 Git 恢复，确定删除？",
            Locale::ZhTw => "未追蹤的檔案無法從 Git 還原，確定刪除？",
            Locale::Ja => "未追跡のファイルは Git から復元できません。削除しますか？",
            Locale::Ko => "추적되지 않은 파일은 Git에서 복원할 수 없습니다. 삭제하시겠습니까?",
            Locale::De => "Git kann diese unversionierte Datei nicht wiederherstellen. Löschen?",
            Locale::Es => "Git no puede restaurar este archivo sin seguimiento. ¿Eliminarlo?",
            Locale::Fr => "Git ne peut pas restaurer ce fichier non suivi. Le supprimer ?",
            Locale::PtBr => "O Git não pode restaurar este arquivo não rastreado. Excluí-lo?",
        },
        TextKey::DeleteUntrackedConfirm => match locale {
            Locale::En => "Delete untracked file",
            Locale::ZhCn => "删除未跟踪文件",
            Locale::ZhTw => "刪除未追蹤檔案",
            Locale::Ja => "未追跡ファイルを削除",
            Locale::Ko => "미추적 파일 삭제",
            Locale::De => "Unversionierte Datei löschen",
            Locale::Es => "Eliminar archivo sin seguimiento",
            Locale::Fr => "Supprimer le fichier non suivi",
            Locale::PtBr => "Excluir arquivo não rastreado",
        },
        TextKey::DiscardChangesTitle => match locale {
            Locale::En => "Discard staged and unstaged changes and restore HEAD?",
            Locale::ZhCn => "丢弃已暂存和未暂存的修改，恢复到 HEAD？",
            Locale::ZhTw => "捨棄已暫存與未暫存的變更，還原至 HEAD？",
            Locale::Ja => "ステージ済みおよび未ステージの変更を破棄して HEAD に戻しますか？",
            Locale::Ko => {
                "스테이징된 변경과 미스테이징 변경을 모두 버리고 HEAD로 복원하시겠습니까?"
            }
            Locale::De => "Gestagte und ungestagte Änderungen verwerfen und HEAD wiederherstellen?",
            Locale::Es => "¿Descartar los cambios preparados y sin preparar y restaurar HEAD?",
            Locale::Fr => {
                "Abandonner les modifications indexées et non indexées et restaurer HEAD ?"
            }
            Locale::PtBr => "Descartar alterações preparadas e não preparadas e restaurar HEAD?",
        },
        TextKey::DiscardChangesConfirm => match locale {
            Locale::En => "Discard changes",
            Locale::ZhCn => "丢弃修改",
            Locale::ZhTw => "捨棄變更",
            Locale::Ja => "変更を破棄",
            Locale::Ko => "변경 버리기",
            Locale::De => "Änderungen verwerfen",
            Locale::Es => "Descartar cambios",
            Locale::Fr => "Abandonner les modifications",
            Locale::PtBr => "Descartar alterações",
        },
        TextKey::TrayShowQuench => match locale {
            Locale::En => "Show Quench",
            Locale::ZhCn => "显示 Quench",
            Locale::ZhTw => "顯示 Quench",
            Locale::Ja => "Quench を表示",
            Locale::Ko => "Quench 표시",
            Locale::De => "Quench anzeigen",
            Locale::Es => "Mostrar Quench",
            Locale::Fr => "Afficher Quench",
            Locale::PtBr => "Mostrar Quench",
        },
        TextKey::TrayQuit => match locale {
            Locale::En => "Quit",
            Locale::ZhCn => "退出",
            Locale::ZhTw => "結束",
            Locale::Ja => "終了",
            Locale::Ko => "종료",
            Locale::De => "Beenden",
            Locale::Es => "Salir",
            Locale::Fr => "Quitter",
            Locale::PtBr => "Sair",
        },
    }
}

/// Formats the body of the missing-workspace confirmation prompt in `locale`.
pub fn fmt_workspace_unavailable_detail(
    locale: Locale,
    workspace: &str,
    suggestion: &str,
) -> String {
    match locale {
        Locale::En => format!("{workspace}\nChoose a valid folder, for example {suggestion}"),
        Locale::ZhCn => format!("{workspace}\n请选择有效的目录。可选项目为 {suggestion}"),
        Locale::ZhTw => format!("{workspace}\n請選擇有效的目錄。可選專案為 {suggestion}"),
        Locale::Ja => {
            format!("{workspace}\n有効なフォルダーを選択してください（例: {suggestion}）")
        }
        Locale::Ko => format!("{workspace}\n유효한 폴더를 선택하세요(예: {suggestion})"),
        Locale::De => format!("{workspace}\nWählen Sie einen gültigen Ordner, z. B. {suggestion}"),
        Locale::Es => format!("{workspace}\nElige una carpeta válida, por ejemplo {suggestion}"),
        Locale::Fr => {
            format!("{workspace}\nChoisissez un dossier valide, par exemple {suggestion}")
        }
        Locale::PtBr => format!("{workspace}\nEscolha uma pasta válida, por exemplo {suggestion}"),
    }
}

/// Formats a compact ProcessActivityGroup summary header (`3 steps completed` / `Running step 2/3…`).
pub fn fmt_activity_group_summary(locale: Locale, count: usize, running: bool) -> String {
    if running {
        match locale {
            Locale::En => format!("Running {count} steps…"),
            Locale::ZhCn => format!("正在执行 {count} 项操作…"),
            Locale::ZhTw => format!("正在執行 {count} 項操作…"),
            Locale::Ja => format!("{count} 件の処理を実行中…"),
            Locale::Ko => format!("{count}개 작업 실행 중…"),
            Locale::De => format!("{count} Schritte laufen…"),
            Locale::Es => format!("Ejecutando {count} pasos…"),
            Locale::Fr => format!("{count} étapes en cours…"),
            Locale::PtBr => format!("Executando {count} etapas…"),
        }
    } else {
        match locale {
            Locale::En => format!("Completed {count} steps"),
            Locale::ZhCn => format!("已完成 {count} 项操作"),
            Locale::ZhTw => format!("已完成 {count} 項操作"),
            Locale::Ja => format!("{count} 件の処理を完了"),
            Locale::Ko => format!("{count}개 작업 완료"),
            Locale::De => format!("{count} Schritte abgeschlossen"),
            Locale::Es => format!("{count} pasos completados"),
            Locale::Fr => format!("{count} étapes terminées"),
            Locale::PtBr => format!("{count} etapas concluídas"),
        }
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
        Locale::De => format!("Kontext komprimiert · {before} → {after} Nachrichten"),
        Locale::Es => format!("Contexto compactado · {before} → {after} mensajes"),
        Locale::Fr => format!("Contexte compacté · {before} → {after} messages"),
        Locale::PtBr => format!("Contexto compactado · {before} → {after} mensagens"),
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

/// Retry counters on the wire include the original attempt in the ceiling only.
pub(crate) fn fmt_retry_step(locale: Locale, attempt: u32, max_attempts: u32) -> String {
    let limit = max_attempts.saturating_sub(1).max(attempt);
    format!("{} · {attempt}/{limit}", retry_step_label(locale))
}

pub(crate) fn retry_step_label(locale: Locale) -> &'static str {
    match locale {
        Locale::En => "Retrying model request",
        Locale::ZhCn => "正在重试模型请求",
        Locale::ZhTw => "正在重試模型請求",
        Locale::Ja => "モデル要求を再試行中",
        Locale::Ko => "모델 요청 재시도 중",
        Locale::De => "Modellanfrage wird wiederholt",
        Locale::Es => "Reintentando la solicitud al modelo",
        Locale::Fr => "Nouvel essai de la requête au modèle",
        Locale::PtBr => "Repetindo a solicitação ao modelo",
    }
}

/// Show the scheduled backoff, not a stale countdown or a raw server payload.
pub fn fmt_retry_notice(
    locale: Locale,
    attempt: u32,
    max_attempts: u32,
    delay_ms: u64,
    reason: &str,
) -> String {
    let backoff = match locale {
        Locale::En => "backoff",
        Locale::ZhCn => "退避间隔",
        Locale::ZhTw => "退避間隔",
        Locale::Ja => "待機間隔",
        Locale::Ko => "대기 간격",
        Locale::De => "Warteintervall",
        Locale::Es => "intervalo de espera",
        Locale::Fr => "délai",
        Locale::PtBr => "intervalo",
    };
    let mut label = fmt_retry_step(locale, attempt, max_attempts);
    if delay_ms > 0 {
        label.push_str(&format!(" · {backoff} {delay_ms} ms"));
    }
    // Never render arbitrary provider payloads during automatic recovery. The full terminal
    // error remains available in the failure card; these are bounded local classifications.
    let category = if reason.contains("higher output request") {
        Some(match locale {
            Locale::ZhCn => "截断恢复：尝试一次更高的已授权输出上限",
            Locale::ZhTw => "截斷恢復：嘗試一次更高的已授權輸出上限",
            _ => "Recovering truncation with one bounded higher output request",
        })
    } else if reason.contains("Output token limit") {
        Some(match locale {
            Locale::ZhCn => "输出截断，改用更小步骤",
            Locale::ZhTw => "輸出截斷，改用更小步驟",
            _ => "Output truncated; trying a smaller action",
        })
    } else if reason.contains("no tool was run")
        || reason.contains("malformed tool batch")
        || reason.contains("field not supported")
    {
        Some(match locale {
            Locale::ZhCn => "工具参数校正，尚未执行此批工具",
            Locale::ZhTw => "工具參數校正，尚未執行此批工具",
            _ => "Correcting tool arguments; this batch has not run",
        })
    } else if reason.contains("visible prefix") {
        Some(match locale {
            Locale::ZhCn => "验证已显示内容的一致性",
            Locale::ZhTw => "驗證已顯示內容的一致性",
            _ => "Checking consistency with the visible response",
        })
    } else if reason.starts_with("HTTP ") {
        Some(reason)
    } else if let Some(secs) = reason
        .strip_prefix("Provider idle for ")
        .and_then(|s| s.strip_suffix('s'))
    {
        return {
            let detail = match locale {
                Locale::ZhCn => format!("响应超时（{secs}s 无数据）"),
                Locale::ZhTw => format!("回應逾時（{secs}s 無資料）"),
                _ => format!("Timed out ({secs}s idle)"),
            };
            label.push_str(" · ");
            label.push_str(&detail);
            label
        };
    } else if reason == "unexpected EOF" || reason == "Stream ended prematurely" {
        Some(match locale {
            Locale::ZhCn => "响应流提前中断",
            Locale::ZhTw => "回應串流提前中斷",
            _ => "Stream interrupted early",
        })
    } else if reason == "Malformed SSE stream frame" {
        Some(match locale {
            Locale::ZhCn => "流式数据帧异常",
            Locale::ZhTw => "串流資料訊框異常",
            _ => "Malformed stream frame",
        })
    } else if reason == "Temporary transport error" {
        Some(match locale {
            Locale::ZhCn => "网络连接或上传中断",
            Locale::ZhTw => "網路連線或上傳中斷",
            _ => "Temporary transport error",
        })
    } else if reason.contains("Empty assistant response") {
        Some(match locale {
            Locale::ZhCn => "模型返回空响应，正在重试",
            Locale::ZhTw => "模型傳回空回應，正在重試",
            _ => "Empty response; retrying",
        })
    } else if reason == "Temporary provider interruption" {
        Some(match locale {
            Locale::ZhCn => "服务临时中断",
            Locale::ZhTw => "服務暫時中斷",
            _ => "Temporary interruption",
        })
    } else if reason == "受控账号服务器响应中断" {
        Some(reason)
    } else if reason == "Provider request failed" {
        Some(match locale {
            Locale::ZhCn => "请求失败",
            Locale::ZhTw => "請求失敗",
            _ => "Request failed",
        })
    } else {
        None
    };
    if let Some(category) = category {
        label.push_str(" · ");
        label.push_str(category);
    }
    label
}

/// Historical wording must not imply that an interrupted wait actually made a new request.
pub(crate) fn fmt_retry_history(locale: Locale, count: u32) -> String {
    let label = match locale {
        Locale::En => "Retries scheduled",
        Locale::ZhCn => "本轮已安排重试",
        Locale::ZhTw => "本輪已安排重試",
        Locale::Ja => "予定された再試行",
        Locale::Ko => "예약된 재시도",
        Locale::De => "Geplante Wiederholungen",
        Locale::Es => "Reintentos programados",
        Locale::Fr => "Réessais programmés",
        Locale::PtBr => "Novas tentativas agendadas",
    };
    format!("{label}: {count}")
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
        Locale::De => {
            format!("{source_branch} in {base_branch} gemergt: {changed_files} Datei(en), Commit ")
        }
        Locale::Es => format!(
            "{source_branch} fusionada en {base_branch}: {changed_files} archivo(s), commit "
        ),
        Locale::Fr => format!(
            "{source_branch} fusionnée dans {base_branch} : {changed_files} fichier(s), commit "
        ),
        Locale::PtBr => format!(
            "{source_branch} mesclada em {base_branch}: {changed_files} arquivo(s), commit "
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
        Locale::De => {
            format!("{path} hat nicht committete Änderungen — bitte zuerst committen oder stashen:")
        }
        Locale::Es => format!(
            "{path} tiene cambios sin confirmar — confírmalos o guárdalos en stash primero:"
        ),
        Locale::Fr => format!(
            "{path} contient des modifications non validées — validez-les ou remisez-les d'abord :"
        ),
        Locale::PtBr => {
            format!("{path} tem alterações não commitadas — faça commit ou stash primeiro:")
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
        Locale::De => format!(
            "Worktree {path} hat nicht committete Änderungen — Auto-Commit aktivieren oder zuerst committen:"
        ),
        Locale::Es => format!(
            "El worktree {path} tiene cambios sin confirmar — activa la confirmación automática o confírmalos primero:"
        ),
        Locale::Fr => format!(
            "Le worktree {path} contient des modifications non validées — activez la validation automatique ou validez-les d'abord :"
        ),
        Locale::PtBr => format!(
            "O worktree {path} tem alterações não commitadas — ative o commit automático ou faça commit primeiro:"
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
        Locale::De => format!(
            "Konflikt beim Mergen von {branch} in {base_branch} (sauber abgebrochen): {conflicts} Datei(en)"
        ),
        Locale::Es => format!(
            "Conflicto al fusionar {branch} en {base_branch} (abortado limpiamente): {conflicts} archivo(s)"
        ),
        Locale::Fr => format!(
            "Conflit lors de la fusion de {branch} dans {base_branch} (annulé proprement) : {conflicts} fichier(s)"
        ),
        Locale::PtBr => format!(
            "Conflito ao mesclar {branch} em {base_branch} (abortado com segurança): {conflicts} arquivo(s)"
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
        Locale::De => format!("{files} Datei(en) · +{insertions} −{deletions}"),
        Locale::Es => format!("{files} archivo(s) · +{insertions} −{deletions}"),
        Locale::Fr => format!("{files} fichier(s) · +{insertions} −{deletions}"),
        Locale::PtBr => format!("{files} arquivo(s) · +{insertions} −{deletions}"),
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
        Locale::De => format!("Turn {turn_id} abgebrochen"),
        Locale::Es => format!("turno {turn_id} cancelado"),
        Locale::Fr => format!("tour {turn_id} annulé"),
        Locale::PtBr => format!("turno {turn_id} cancelado"),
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
        Locale::De => format!("Turn {turn_id}: {message}"),
        Locale::Es => format!("turno {turn_id}: {message}"),
        Locale::Fr => format!("tour {turn_id} : {message}"),
        Locale::PtBr => format!("turno {turn_id}: {message}"),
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
        Locale::De => format!("Diff konnte nicht gelesen werden: {message}"),
        Locale::Es => format!("no se pudo leer el diff: {message}"),
        Locale::Fr => format!("impossible de lire le diff : {message}"),
        Locale::PtBr => format!("não foi possível ler o diff: {message}"),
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
        (Locale::De, Some(dir)) => format!("`{command}` in {dir} ausführen"),
        (Locale::De, None) => format!("`{command}` ausführen"),
        (Locale::Es, Some(dir)) => format!("Ejecutar `{command}` en {dir}"),
        (Locale::Es, None) => format!("Ejecutar `{command}`"),
        (Locale::Fr, Some(dir)) => format!("Exécuter `{command}` dans {dir}"),
        (Locale::Fr, None) => format!("Exécuter `{command}`"),
        (Locale::PtBr, Some(dir)) => format!("Executar `{command}` em {dir}"),
        (Locale::PtBr, None) => format!("Executar `{command}`"),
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
        Locale::De => format!("… {omitted} weitere Diff-Zeilen ausgelassen"),
        Locale::Es => format!("… {omitted} líneas de diff más omitidas"),
        Locale::Fr => format!("… {omitted} lignes de diff supplémentaires omises"),
        Locale::PtBr => format!("… mais {omitted} linhas de diff omitidas"),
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
        Locale::De => format!("{done}/{total} erledigt"),
        Locale::Es => format!("{done}/{total} hechas"),
        Locale::Fr => format!("{done}/{total} faites"),
        Locale::PtBr => format!("{done}/{total} concluídas"),
    }
}

/// Formats the "+N more" tail of the todo strip when items do not fit.
pub fn fmt_todo_hidden(locale: Locale, hidden: usize) -> String {
    match locale {
        Locale::En => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::ZhCn => format!("展开其余 {hidden} 项"),
        Locale::ZhTw => format!("展開其餘 {hidden} 項"),
        Locale::Ja => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::Ko => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::De => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::Es => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::Fr => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
        Locale::PtBr => format!("+{hidden} {}", t(locale, TextKey::TodoHidden)),
    }
}

/// Formats an elapsed duration in whole seconds as `HH:MM:SS` (`00:00:05`, `00:03:42`, `01:05:12`).
pub fn format_hms(total_secs: u64) -> String {
    let hours = total_secs / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// Converts a Unix epoch millisecond timestamp to local `(year, month, day, hour, minute)`
/// using the OS timezone APIs without adding external date dependencies.
fn local_ymd_hm(timestamp_ms: u64) -> Option<(i32, u32, u32, u32, u32)> {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Clone, Copy)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        unsafe extern "system" {
            fn FileTimeToLocalFileTime(ft: *const FileTime, local: *mut FileTime) -> i32;
            fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTimeWin) -> i32;
        }
        // Windows FILETIME counts 100-ns intervals since 1601-01-01 UTC.
        const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
        let ticks = EPOCH_DIFF_100NS.checked_add(timestamp_ms.checked_mul(10_000)?)?;
        let utc = FileTime {
            low: ticks as u32,
            high: (ticks >> 32) as u32,
        };
        let mut local = FileTime { low: 0, high: 0 };
        let mut st = SystemTimeWin::default();
        // SAFETY: `utc`, `local`, and `st` are valid stack-allocated POD structs.
        let ok = unsafe {
            FileTimeToLocalFileTime(&utc, &mut local) != 0
                && FileTimeToSystemTime(&local, &mut st) != 0
        };
        ok.then_some((
            i32::from(st.year),
            u32::from(st.month),
            u32::from(st.day),
            u32::from(st.hour),
            u32::from(st.minute),
        ))
    }
    #[cfg(unix)]
    {
        let secs = (timestamp_ms / 1_000) as libc::time_t;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
        // SAFETY: `secs` and `tm` are valid pointers; `localtime_r` is thread-safe.
        let ptr = unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let tm = unsafe { tm.assume_init() };
        Some((
            tm.tm_year + 1900,
            (tm.tm_mon + 1) as u32,
            tm.tm_mday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
        ))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = timestamp_ms;
        None
    }
}

/// Days since 1970-01-01 of a timestamp's local calendar date.
pub(crate) fn local_day_number(timestamp_ms: u64) -> Option<i64> {
    let (year, month, day, _, _) = local_ymd_hm(timestamp_ms)?;
    // Civil-date arithmetic with March as the first month, so leap days fall at year end.
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * shifted + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// Formats a turn's local completion timestamp (`16:52` today, `12-29 16:52` on other days).
pub fn format_completion_time(timestamp_ms: u64, now_ms: u64) -> Option<String> {
    if timestamp_ms == 0 {
        return None;
    }
    let (y, m, d, hh, mm) = local_ymd_hm(timestamp_ms)?;
    if let Some((ny, nm, nd, _, _)) = local_ymd_hm(now_ms)
        && (y, m, d) == (ny, nm, nd)
    {
        return Some(format!("{hh:02}:{mm:02}"));
    }
    Some(format!("{m:02}-{d:02} {hh:02}:{mm:02}"))
}

/// Formats the live activity row shown while the model thinks (`Thinking · 00:00:03`).
pub fn fmt_thinking_elapsed(locale: Locale, secs: u64) -> String {
    let timer = format_hms(secs);
    match locale {
        Locale::En => format!("Thinking · {timer}"),
        Locale::ZhCn => format!("思考中 · {timer}"),
        Locale::ZhTw => format!("思考中 · {timer}"),
        Locale::Ja => format!("思考中 · {timer}"),
        Locale::Ko => format!("생각 중 · {timer}"),
        Locale::De => format!("Denkt nach · {timer}"),
        Locale::Es => format!("Pensando · {timer}"),
        Locale::Fr => format!("Réflexion · {timer}"),
        Locale::PtBr => format!("Pensando · {timer}"),
    }
}

/// Formats the inline subagent topology card header, surfacing the fan-out width.
pub fn fmt_subagent_topology(locale: Locale, workers: usize) -> String {
    if workers <= 1 {
        match locale {
            Locale::En => "Subagent".to_string(),
            Locale::ZhCn => "子代理".to_string(),
            Locale::ZhTw => "子代理".to_string(),
            Locale::Ja => "サブエージェント".to_string(),
            Locale::Ko => "서브 에이전트".to_string(),
            Locale::De => "Subagent".to_string(),
            Locale::Es => "Subagente".to_string(),
            Locale::Fr => "Sous-agent".to_string(),
            Locale::PtBr => "Subagente".to_string(),
        }
    } else {
        match locale {
            Locale::En => format!("Subagents · {workers} parallel"),
            Locale::ZhCn => format!("子代理 · {workers} 路并行"),
            Locale::ZhTw => format!("子代理 · {workers} 路並行"),
            Locale::Ja => format!("サブエージェント · {workers} 並列"),
            Locale::Ko => format!("서브 에이전트 · {workers}개 병렬"),
            Locale::De => format!("Subagenten · {workers} parallel"),
            Locale::Es => format!("Subagentes · {workers} en paralelo"),
            Locale::Fr => format!("Sous-agents · {workers} en parallèle"),
            Locale::PtBr => format!("Subagentes · {workers} em paralelo"),
        }
    }
}

/// Formats the turn footer context-window pill (`Context 42%`).
pub fn fmt_context_usage(locale: Locale, pct: impl std::fmt::Display) -> String {
    match locale {
        Locale::En => format!("Context {pct}%"),
        Locale::ZhCn => format!("上下文 {pct}%"),
        Locale::ZhTw => format!("上下文 {pct}%"),
        Locale::Ja => format!("コンテキスト {pct}%"),
        Locale::Ko => format!("컨텍스트 {pct}%"),
        Locale::De => format!("Kontext {pct}%"),
        Locale::Es => format!("Contexto {pct}%"),
        Locale::Fr => format!("Contexte {pct}%"),
        Locale::PtBr => format!("Contexto {pct}%"),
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
        || trimmed == "Neue Sitzung"
        || trimmed == "Nueva sesión"
        || trimmed == "Nouvelle session"
        || trimmed == "Nova sessão"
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
        assert_eq!(resolve_locale("fr-FR"), Locale::Fr);
        assert_eq!(resolve_locale("fr_CA.UTF-8"), Locale::Fr);
        assert_eq!(resolve_locale("de-DE"), Locale::De);
        assert_eq!(resolve_locale("de_AT.UTF-8"), Locale::De);
        assert_eq!(resolve_locale("es-ES"), Locale::Es);
        assert_eq!(resolve_locale("es-419"), Locale::Es);
        assert_eq!(resolve_locale("pt-BR"), Locale::PtBr);
        assert_eq!(resolve_locale("pt_BR.UTF-8"), Locale::PtBr);
        assert_eq!(resolve_locale("pt-br"), Locale::PtBr);
        assert_eq!(resolve_locale("pt"), Locale::PtBr);
        assert_eq!(resolve_locale("pt-PT"), Locale::PtBr);
        assert_eq!(resolve_locale(""), Locale::En);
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
    #[test]
    fn locale_codes_are_unique_and_round_trip() {
        assert_eq!(ALL_LOCALES.len(), 9, "nine languages must ship");
        let mut codes: Vec<&'static str> = Vec::new();
        for locale in ALL_LOCALES {
            let code = locale.code();
            assert!(!code.is_empty(), "{locale:?} must expose a stable code");
            assert!(
                !codes.contains(&code),
                "{code:?} must not be shared by two locales"
            );
            codes.push(code);
            assert_eq!(resolve_locale(code), locale, "{code:?} must round-trip");
            assert_eq!(
                LanguageSetting::from_setting(Some(code)),
                LanguageSetting::Fixed(locale),
                "{code:?} must persist and load"
            );
            assert!(!locale.native_name().is_empty());
        }
    }

    #[test]
    fn every_new_locale_translates_every_text_key() {
        for locale in [Locale::De, Locale::Es, Locale::Fr, Locale::PtBr] {
            assert!(ALL_LOCALES.contains(&locale), "{locale:?} must ship");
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
    fn new_locales_are_not_copies_of_english() {
        // Guards against shipping a new locale whose strings were never translated.
        for locale in [Locale::De, Locale::Es, Locale::Fr, Locale::PtBr] {
            let translated = ALL_TEXT_KEYS
                .iter()
                .filter(|key| t(locale, **key) != t(Locale::En, **key))
                .count();
            assert!(
                translated > ALL_TEXT_KEYS.len() / 2,
                "{locale:?} must translate most keys, only {translated} differ from English"
            );
            assert_ne!(
                t(locale, TextKey::WelcomeTitle),
                t(Locale::En, TextKey::WelcomeTitle)
            );
            assert_ne!(
                t(locale, TextKey::Settings),
                t(Locale::En, TextKey::Settings)
            );
            assert_ne!(t(locale, TextKey::Cancel), t(Locale::En, TextKey::Cancel));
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

#[test]
fn format_completion_time_handles_same_day_other_day_and_zero() {
    assert_eq!(format_completion_time(0, 1_000_000), None);
    let ts = 1_767_000_000_000u64;
    let same_day = format_completion_time(ts, ts + 60_000).expect("same day");
    assert_eq!(same_day.len(), 5, "expected HH:MM, got {same_day:?}");
    assert_eq!(same_day.as_bytes()[2], b':');

    let other_day = format_completion_time(ts, ts + 2 * 86_400_000).expect("other day");
    assert_eq!(
        other_day.len(),
        11,
        "expected MM-DD HH:MM, got {other_day:?}"
    );
    assert_eq!(other_day.as_bytes()[2], b'-');
    assert_eq!(other_day.as_bytes()[5], b' ');
    assert_eq!(other_day.as_bytes()[8], b':');
}
