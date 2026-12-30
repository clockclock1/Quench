//! Bottom-docked input capsule centered at the conversation's reading width.
//!
//! The command bar keeps workspace and permission state separate from model and turn actions:
//! - Above capsule: queued follow-up prompts strip (Move-Up / Edit / Remove) + anchored popovers
//!   (`/` slash commands, `@` workspace file mentions, Agent Mode, Permission Policy, Model);
//! - Inside upper shell: removable attached-file pills + transparent auto-growing [`Textarea`]
//!   (`42..=180` px) with native IME guard;
//! - Full-width editor above a compact command toolbar at every window width:
//!   - Left: `[+]` attach files + Mode chip (`Agent` / `Plan` / `Goal`) + Permission chip
//!     (`Ask` / `Accept Edits` / `Auto`);
//!   - Right: inline Context `%` inspector pill + Model chip + `Send` /
//!     `Queue` (`↑`) and `Stop` (`■`) buttons.

use super::controls::FocusVisibleButton as _;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::base::slider::{Slider, SliderIndicator, SliderState, SliderTrack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window,
    div, px,
};
use quench_core::compaction::ContextCompactionPolicy;
use quench_core::{AgentMode, AppSettings, PermissionMode, ThinkingLevel};

use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{QueuedPrompt, SlashCommand, matching_slash_commands_for_locale};
use crate::theme::{
    CARD_RADIUS, COMPOSER_BOTTOM_MARGIN, COMPOSER_TOOLBAR_HEIGHT, ITEM_RADIUS, PILL_RADIUS,
    SEND_BUTTON_SIZE, TEXT_MICRO_PX, TEXT_MONO_PX, TEXT_SMALL_PX, ThemeTokens,
};
use crate::views::top_bar::context_percent_label;

/// What the composer asks the app to do after one key or click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerIntent {
    /// Send the composer text or queue it while busy.
    Send(String),
    /// Cancel the running turn.
    Stop,
    /// The user pasted: attach an image from the clipboard when there is one.
    Paste,
    /// Ignore the event.
    None,
}

/// Decides what an `Enter` press means.
///
/// `secondary` (Shift+Enter) keeps the newline and `ime_composing` (live IME composition, where
/// `Enter` confirms the candidate) is swallowed; bare `Enter` sends, and whitespace-only text is
/// never sent.
pub fn enter_intent(text: &str, secondary: bool, ime_composing: bool) -> ComposerIntent {
    if ime_composing || secondary {
        return ComposerIntent::None;
    }
    let text = crate::state::composer_text(text);
    if text.is_empty() {
        ComposerIntent::None
    } else {
        ComposerIntent::Send(text.to_owned())
    }
}

/// Physical modifier chord, intercepted before the textarea can insert a newline.
pub(crate) fn is_supplement_chord(key: &gpui_kit::Keystroke) -> bool {
    let m = &key.modifiers;
    key.key == "enter"
        && !m.alt
        && !m.shift
        && ((m.control && !m.platform) || (cfg!(target_os = "macos") && m.platform && !m.control))
}

/// Queue chord (`Ctrl+Shift+Enter` / `⌘+Shift+Enter`), giving users a keyboard shortcut to
/// queue a follow-up while busy even when `enter_to_send` is disabled.
pub(crate) fn is_queue_chord(key: &gpui_kit::Keystroke) -> bool {
    let m = &key.modifiers;
    key.key == "enter"
        && !m.alt
        && m.shift
        && ((m.control && !m.platform) || (cfg!(target_os = "macos") && m.platform && !m.control))
}

fn enter_sends(enter_to_send: bool, modified_enter: bool, shift: bool) -> bool {
    !shift
        && (if enter_to_send {
            !modified_enter
        } else {
            modified_enter
        })
}

/// Primary button label: Stop while the agent is busy, otherwise Send.
pub fn primary_label(busy: bool) -> &'static str {
    if busy { "Stop" } else { "Send" }
}

/// One line plus a caret gutter. Additional display lines grow up to 180 px.
pub fn dynamic_textarea_height(text: &str) -> f32 {
    field_height(text.split('\n').take(9).count(), 1.)
}

fn field_height(display_rows: usize, font_scale: f32) -> f32 {
    let line = 21. * font_scale.clamp(0.75, 2.);
    (21. + line * display_rows.clamp(1, 9) as f32).min(180.)
}

/// The input may still edit the draft while its destination cannot send.
fn submit_destination_ready(needs_model_setup: bool, preview_pending: bool) -> bool {
    !needs_model_setup && !preview_pending
}

/// Text, file references and image bytes are each valid message payloads.
pub(crate) fn has_composer_payload(text: &str, files: &[String], image_count: usize) -> bool {
    !text.trim().is_empty() || !files.is_empty() || image_count > 0
}

fn composer_footer_height(hint_text_px: f32) -> f32 {
    COMPOSER_BOTTOM_MARGIN.max(hint_text_px * 1.4)
}

fn queue_rows_max_height(viewport_height: f32) -> f32 {
    (viewport_height * 0.22).clamp(64.0, 152.0)
}

/// Budget the idle mic in the compact row. Only extra controls such as
/// Cancel recording, Stop, and Context require the larger breakpoint.
fn split_composer_toolbar(
    toolbar_width: f32,
    control_height: f32,
    voice_active: bool,
    busy: bool,
    context_visible: bool,
) -> bool {
    let button = control_height + 4.;
    // Compact one-line controls omit the long action labels/chevrons; their
    // actual minimum fits in 370px after the shared chat gutter is applied.
    let required = 370.
        + 5. * (control_height - 32.).max(0.)
        + if voice_active { button } else { 0. }
        + if busy { button } else { 0. }
        + if context_visible { 48. } else { 0. };
    toolbar_width < required
}

fn composer_submit_label(locale: Locale, busy: bool) -> &'static str {
    let (send, queue) = match locale {
        Locale::En => ("Send", "Queue"),
        Locale::ZhCn => ("发送", "排队"),
        Locale::ZhTw => ("傳送", "排隊"),
        Locale::Ja => ("送信", "キュー"),
        Locale::Ko => ("보내기", "대기열"),
        Locale::De => ("Senden", "Einreihen"),
        Locale::Es => ("Enviar", "Encolar"),
        Locale::Fr => ("Envoyer", "En file"),
        Locale::PtBr => ("Enviar", "Enfileirar"),
    };
    if busy { queue } else { send }
}

fn composer_submit_hint(locale: Locale, busy: bool, enter_to_send: bool) -> SharedString {
    let tip = t(
        locale,
        if busy {
            TextKey::QueuePromptTip
        } else {
            TextKey::SendTip
        },
    );
    let key = if cfg!(target_os = "macos") {
        "⌘+Enter"
    } else {
        "Ctrl+Enter"
    };
    let queue_key = if cfg!(target_os = "macos") {
        "⌘+Shift+Enter"
    } else {
        "Ctrl+Shift+Enter"
    };
    let (title, _) = tip.rsplit_once(" (").unwrap_or((tip, ""));
    if busy {
        let queue = if enter_to_send {
            tip.to_owned()
        } else {
            format!("{title} ({queue_key})")
        };
        return format!(
            "{queue} · {} ({key})",
            t(locale, TextKey::SendSupplementTip)
        )
        .into();
    }
    if enter_to_send {
        tip.into()
    } else {
        format!("{title} ({key})").into()
    }
}

fn permission_icon(mode: PermissionMode, color: Hsla) -> gpui_kit::component::Icon {
    match mode {
        PermissionMode::Ask => Icons::shield(14., color),
        PermissionMode::AcceptEdits => Icons::shield_check(14., color),
        PermissionMode::Auto => Icons::zap(14., color),
    }
}

pub(super) fn permission_description(mode: PermissionMode) -> TextKey {
    match mode {
        PermissionMode::Ask => TextKey::PermAskDesc,
        PermissionMode::AcceptEdits => TextKey::PermAcceptEditsDesc,
        PermissionMode::Auto => TextKey::PermAutoDesc,
    }
}

/// Localized label for an [`AgentMode`].
pub fn agent_mode_label(locale: Locale, mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::Agent => t(locale, TextKey::ModeAgent),
        AgentMode::Plan => t(locale, TextKey::ModePlan),
        AgentMode::Goal => t(locale, TextKey::ModeGoal),
    }
}

/// Localized label for a [`PermissionMode`].
pub fn permission_mode_label(locale: Locale, mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => t(locale, TextKey::PermAsk),
        PermissionMode::AcceptEdits => t(locale, TextKey::PermAcceptEdits),
        PermissionMode::Auto => t(locale, TextKey::PermAuto),
    }
}

/// Goal automates permitted local tools; web reads retain separate scoped approvals.
fn permission_chip_copy(
    locale: Locale,
    mode: AgentMode,
    saved: PermissionMode,
) -> (&'static str, SharedString) {
    let label = permission_mode_label(locale, saved);
    match mode {
        AgentMode::Goal => (
            t(locale, TextKey::PermGoalPolicy),
            t(locale, TextKey::PermLockedInGoal).into(),
        ),
        AgentMode::Plan => (label, t(locale, TextKey::PermPlanReadOnly).into()),
        AgentMode::Agent => (label, t(locale, permission_description(saved)).into()),
    }
}

/// Shortens a model identifier for the compact composer toolbar.
///
/// Provider prefixes such as `group/` carry no signal once the toolbar is tight, so the
/// segment after the last `/` is kept. Very long ids are still ellipsized by the caller.
pub fn compact_model_name(model: &str) -> &str {
    match model.rsplit_once('/') {
        Some((_, tail)) if !tail.is_empty() => tail,
        _ => model,
    }
}

/// Returns the model-pill label max width so the active model remains recognizable even when
/// the right Work Drawer narrows the center column.
pub fn composer_model_label_max_width(column_width: f32, compact_toolbar: bool) -> f32 {
    if column_width < 440.0 {
        72.0
    } else if compact_toolbar {
        128.0
    } else {
        210.0
    }
}
/// Subscribes to the textarea and translates its events into [`ComposerIntent`]s and draft updates.
pub fn subscribe(
    textarea: &Entity<TextareaState>,
    window: &Window,
    cx: &mut Context<crate::QuenchApp>,
    on_intent: impl FnMut(&mut crate::QuenchApp, ComposerIntent, &mut Context<crate::QuenchApp>) -> bool
    + 'static,
) -> Subscription {
    let mut on_intent = on_intent;
    cx.subscribe_in(
        textarea,
        window,
        move |this: &mut crate::QuenchApp, state, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { secondary, shift } => {
                let ime_composing = state.update(cx, |state, cx| {
                    gpui_kit::EntityInputHandler::marked_text_range(state, window, cx).is_some()
                });
                let text = state.read(cx).value().to_string();
                let blocked_mod = !enter_sends(
                    this.workbench().settings.enter_to_send.unwrap_or(true),
                    *secondary,
                    *shift,
                );
                let has_attachments = !this.workbench().active_attachments().is_empty()
                    || this.pending_image_count() > 0;
                let intent = if !blocked_mod
                    && !ime_composing
                    && text.trim().is_empty()
                    && has_attachments
                {
                    ComposerIntent::Send(String::new())
                } else {
                    enter_intent(&text, blocked_mod, ime_composing)
                };
                if matches!(intent, ComposerIntent::Send(_)) {
                    // An unavailable destination or open IME never consumes the editor.
                    // The actual queue/runtime acceptance decides whether to clear it.
                    if !this.composer_submission_ready() {
                        return;
                    }
                    if on_intent(this, intent, cx) {
                        state.update(cx, |state, cx| {
                            state.set_value("", window, cx);
                        });
                        this.on_composer_text_changed("", cx);
                    }
                } else {
                    on_intent(this, intent, cx);
                }
            }
            InputEvent::Change => {
                let text = state.read(cx).value().to_string();
                this.on_composer_text_changed(&text, cx);
            }
            InputEvent::Focus | InputEvent::Blur => {
                cx.notify();
            }
        },
    )
}

type DropHandler = Rc<dyn Fn(Vec<std::path::PathBuf>, &mut App)>;
type PasteHandler = Rc<dyn Fn(&gpui_kit::ClipboardItem, &mut Window, &mut App) -> bool>;
type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

/// The inspector includes lifetime usage even when the current prompt is tiny.
/// On a crowded toolbar keep an icon trigger instead of suppressing the inspector.
pub(super) fn context_inspector_trigger(
    locale: Locale,
    ratio: f32,
    remaining: bool,
    compact: bool,
    policy: ContextCompactionPolicy,
    toggle: Option<Handler>,
    tokens: &ThemeTokens,
) -> Button {
    let ratio = ratio.clamp(0., 1.);
    let pct = context_percent_label(if remaining { 1. - ratio } else { ratio });
    let title = t(locale, TextKey::ContextWindowTitle);
    let suffix = t(
        locale,
        if remaining {
            TextKey::ContextRemainingSuffix
        } else {
            TextKey::ContextUsedSuffix
        },
    );
    let color = super::context_popover::pressure_color(policy, ratio, tokens);
    let icon_only = compact && ratio < 0.01;
    let steel = tokens.is_steel();
    Button::new("composer-context-chip")
        .debug_selector(|| "composer-context-chip".into())
        .small()
        .ghost()
        .h(px(26.))
        .px(px(if icon_only {
            4.
        } else if steel {
            9.
        } else {
            7.
        }))
        .rounded(px(if steel { 9. } else { ITEM_RADIUS }))
        .when(steel, |b| {
            b.bg(tokens.surface_deep)
                .border_1()
                .border_color(tokens.border)
        })
        .tab_stop(true)
        .accessibility_label(format!("{title} · {pct} {suffix}"))
        .tooltip(title)
        .on_click(move |_, win, cx| call(&toggle, win, cx))
        .child(if icon_only {
            Icons::layers(13., color).into_any_element()
        } else if steel {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .w(px(36.))
                        .h(px(5.))
                        .rounded_full()
                        .bg(tokens.border)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(px((36. * ratio.clamp(0.04, 1.0)).round()))
                                .rounded_full()
                                .bg(color),
                        ),
                )
                .child(
                    Label::new(SharedString::from(pct))
                        .id("composer-ctx-pct-label")
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(div().size(px(5.)).rounded_full().bg(color))
                .child(
                    Label::new(SharedString::from(pct))
                        .id("composer-ctx-pct-label")
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary),
                )
                .into_any_element()
        })
}

type SlashHandler = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
type MentionHandler = Rc<dyn Fn(crate::state::MentionCandidate, &mut Window, &mut App)>;
type ImageHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;
type StringHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type AgentModeHandler = Rc<dyn Fn(AgentMode, &mut Window, &mut App)>;
type PermissionModeHandler = Rc<dyn Fn(PermissionMode, &mut Window, &mut App)>;
type ThinkingLevelHandler = Rc<dyn Fn(ThinkingLevel, &mut Window, &mut App)>;
type QueueHandler = Rc<dyn Fn(u64, &mut Window, &mut App)>;
type QueueReorderHandler = Rc<dyn Fn(u64, u64, &mut Window, &mut App)>;
type WithdrawSteerHandler =
    Rc<dyn Fn(quench_core::TurnId, u64, crate::state::WithdrawIntent, &mut Window, &mut App)>;

#[derive(Clone, Copy)]
struct DraggedQueuedPrompt {
    id: u64,
}

struct QueuedDragPreview {
    label: SharedString,
    fg: Hsla,
    bg: Hsla,
    border: Hsla,
}

impl gpui_kit::Render for QueuedDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(5.0))
            .max_w(px(280.0))
            .rounded(px(ITEM_RADIUS))
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .text_size(px(TEXT_SMALL_PX))
            .text_color(self.fg)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(self.label.clone())
    }
}

/// Actions emitted by the floating composer capsule.
#[derive(Clone, Default)]
pub struct ComposerActions {
    /// Reclaim native keyboard focus on a truthful editor click; preserve caret/selection.
    pub focus_editor: Option<Handler>,
    /// Primary Send (idle) / Queue (busy) button click.
    pub primary: Option<Handler>,
    /// Stop button click while busy.
    pub stop: Option<Handler>,
    /// Live microphone voice recording toggle.
    pub toggle_voice: Option<Handler>,
    pub cancel_voice: Option<Handler>,
    /// `[+]` file attachment picker button.
    pub attach_files: Option<Handler>,
    /// Native file drops use the same bridge validation as the file picker.
    pub drop_paths: Option<DropHandler>,
    /// Intercepts clipboard image or file-path pastes before plain-text fallback.
    pub paste_clipboard: Option<PasteHandler>,
    /// Removes one staged attachment pill.
    pub remove_attachment: Option<StringHandler>,
    /// Remove only the selected staged image.
    pub remove_image: Option<ImageHandler>,
    /// Opens the staged image preview lightbox.
    pub preview_image: Option<ImageHandler>,
    /// Opens / closes Agent Mode popover.
    pub toggle_mode_menu: Option<Handler>,
    /// Selects an Agent Mode (`Agent`, `Plan`, `Goal`).
    pub select_agent_mode: Option<AgentModeHandler>,
    /// Opens / closes Permission Policy popover.
    pub toggle_permission_menu: Option<Handler>,
    /// Selects a Permission Policy (`Ask`, `AcceptEdits`, `Auto`).
    pub select_permission_mode: Option<PermissionModeHandler>,
    /// Opens / closes Thinking Level popover.
    /// Selects a Thinking Level (`Off`, `Low`, `Medium`, `High`).
    pub select_thinking_level: Option<ThinkingLevelHandler>,
    /// Context `%` inline pill click (toggles Context Inspector).
    pub toggle_context_inspector: Option<Handler>,
    /// Model capsule click (toggles quick profile switcher).
    pub toggle_model_menu: Option<Handler>,
    pub select_model: Option<ComposerModelHandler>,
    pub select_model_source: Option<ModelSourceHandler>,
    /// Refreshes the active/selected provider's model catalog in the background.
    pub refresh_models: Option<Handler>,
    /// Opens Settings -> Providers from the popover.
    pub open_settings: Option<Handler>,
    /// Runs a slash command chosen from the `/` autocomplete popup.
    pub run_slash_command: Option<SlashHandler>,
    /// Inserts one `@path` picked from the file mention popup.
    pub pick_mention: Option<MentionHandler>,
    /// Promotes a queued prompt one position closer to the front.
    pub promote_queued: Option<QueueHandler>,
    /// Restores a queued prompt back into the draft textarea.
    pub edit_queued: Option<QueueHandler>,
    /// Discards a queued prompt.
    pub remove_queued: Option<QueueHandler>,
    /// Clears all removable queued/held prompts.
    pub clear_queued: Option<Handler>,
    /// Steers the running turn with the current composer draft.
    pub steer_draft: Option<Handler>,
    /// Requests atomic withdrawal of an unconsumed mid-turn supplement.
    pub withdraw_steer: Option<WithdrawSteerHandler>,
    /// Moves a queued prompt one position further back.
    pub demote_queued: Option<QueueHandler>,
    /// Reorders a queued prompt onto another queued prompt's slot via drag-and-drop.
    pub reorder_queued: Option<QueueReorderHandler>,
    /// Delivers a queued prompt to the current turn's next model step without cancelling it.
    pub send_queued_now: Option<QueueHandler>,
}

/// Snapshot of state rendered inside [`render`].
pub struct ComposerProps<'a> {
    pub locale: Locale,
    pub textarea: Entity<TextareaState>,
    pub draft_text: &'a str,
    pub busy: bool,
    /// The selected history is still being resolved; this draft is editable but cannot send.
    pub session_preview_pending: bool,
    /// Execution choices require a session owner and are immutable during an active turn.
    pub selections_locked: bool,
    /// Unlike agent mode, permission can change while a turn is running.
    pub permission_selection_locked: bool,
    pub model_selection_locked: bool,
    pub execution_save_pending: bool,
    pub focused: bool,
    /// Available logical height of the workbench window.
    pub viewport_height: f32,
    pub viewport_width: f32,
    pub model_name: &'a str,
    pub needs_model_setup: bool,
    pub settings: &'a AppSettings,
    pub agent_mode: AgentMode,
    pub permission_mode: PermissionMode,
    pub thinking_level: ThinkingLevel,
    pub mode_menu_open: bool,
    pub permission_menu_open: bool,
    pub model_menu_open: bool,
    pub model_search_input: Entity<InputState>,
    pub model_query: &'a str,
    pub model_highlight: Option<usize>,
    pub model_scroll: gpui_kit::ScrollHandle,
    pub reasoning_slider: Entity<SliderState>,
    pub reasoning_preview: usize,
    pub reasoning_focus: gpui_kit::FocusHandle,
    pub model_source: Option<&'a ComposerModelSource>,
    pub model_recents: &'a [(String, String)],
    pub model_save_pending: bool,
    pub refreshing_models: bool,
    pub model_picker_focus: gpui_kit::FocusHandle,
    pub mode_picker_focus: gpui_kit::FocusHandle,
    pub mode_row_focus: [gpui_kit::FocusHandle; 3],
    pub permission_picker_focus: gpui_kit::FocusHandle,
    pub permission_row_focus: [gpui_kit::FocusHandle; 3],
    /// Approximate decoded size of the staged images, shown in the chip tooltip.
    pub image_bytes: usize,
    /// First staged image data URL, decoded into a real thumbnail inside the composer chip.
    pub image_preview_url: Option<&'a str>,
    pub attachments: &'a [String],
    /// Number of inline vision images staged for the next message.
    pub image_count: usize,
    pub queued_prompts: &'a [QueuedPrompt],
    /// Direct mid-turn supplements (`Ctrl+Enter`) awaiting runtime acknowledgment.
    /// Displayed in the pending strip above the composer, strictly outside the FIFO queue.
    pub pending_supplements: &'a [QueuedPrompt],
    pub mention_query: Option<&'a str>,
    pub mention_candidates: &'a [crate::state::MentionCandidate],
    /// Highlighted row in the `@` mention popover.
    pub mention_selected: usize,
    /// Highlighted row in the `/` slash command popover.
    pub slash_selected: usize,
    pub show_context_pill: bool,
    pub context_ratio: f32,
    pub context_compaction_policy: ContextCompactionPolicy,
    pub retrying: Option<String>,
    /// Set when the user dismissed the autocomplete panel with `Esc`.
    pub completion_dismissed: bool,
    /// True when the composer needs compact controls to prevent clipping.
    pub compact_toolbar: bool,
    /// True while live microphone voice recording is active.
    pub voice_enabled: bool,
    pub voice_recording: bool,
    pub voice_transcribing: bool,
    /// Monotonic counter bumped each time a message is accepted, driving the send-button pulse.
    pub send_epoch: u64,
}

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

fn mode_icon(mode: AgentMode, color: Hsla) -> gpui_kit::component::Icon {
    match mode {
        AgentMode::Agent => Icons::bot(13.0, color),
        AgentMode::Plan => Icons::compass(13.0, color),
        AgentMode::Goal => Icons::target(13.0, color),
    }
}

type ModelSourceHandler = Rc<dyn Fn(ComposerModelSource, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerModelSource {
    Recent,
    Profile(String),
}

pub(crate) fn scoped_model_choices(
    settings: &AppSettings,
    query: &str,
    source: Option<&ComposerModelSource>,
    recents: &[(String, String)],
) -> Vec<ComposerModelChoice> {
    let choices = composer_model_choices(settings, query);
    if !query.trim().is_empty() {
        return choices;
    }
    match source {
        Some(ComposerModelSource::Recent) => recents
            .iter()
            .filter_map(|(profile, model)| {
                choices
                    .iter()
                    .find(|choice| choice.profile_id == *profile && choice.model == *model)
                    .cloned()
            })
            .collect(),
        Some(ComposerModelSource::Profile(profile))
            if settings.profiles.iter().any(|p| p.id == *profile) =>
        {
            choices
                .into_iter()
                .filter(|choice| choice.profile_id == *profile)
                .collect()
        }
        _ => choices,
    }
}

type ComposerModelHandler = Rc<dyn Fn(ComposerModelChoice, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerModelChoice {
    pub profile_id: String,
    pub profile_name: String,
    pub model: String,
    pub alias: Option<String>,
    pub selected: bool,
}

pub(crate) fn composer_model_choices(
    settings: &AppSettings,
    query: &str,
) -> Vec<ComposerModelChoice> {
    let words: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut choices = Vec::new();
    for profile in &settings.profiles {
        let mut seen = std::collections::HashSet::new();
        for model in std::iter::once(&profile.model).chain(&profile.available_models) {
            if model.trim().is_empty() || !seen.insert(model) {
                continue;
            }
            let alias = settings
                .provider_model_override(&profile.id, model)
                .and_then(|config| config.alias.clone());
            let haystack = format!(
                "{} {} {} {}",
                profile.name,
                profile.id,
                model,
                alias.as_deref().unwrap_or("")
            )
            .to_lowercase();
            if words.iter().all(|word| haystack.contains(word)) {
                choices.push(ComposerModelChoice {
                    profile_id: profile.id.clone(),
                    profile_name: profile.name.clone(),
                    model: model.clone(),
                    alias,
                    selected: settings.active_profile_id.as_deref() == Some(profile.id.as_str())
                        && profile.model == *model,
                });
            }
        }
    }
    choices
}

/// Preserve legacy custom-endpoint choices when no specific tiers are advertised.
pub(crate) const LEGACY_THINKING_LEVELS: [ThinkingLevel; 4] = ThinkingLevel::LEGACY;

pub(crate) fn composer_thinking_levels(settings: &AppSettings) -> Vec<ThinkingLevel> {
    // Exact advertised/model override tiers win. Unknown endpoints keep legacy
    // choices instead of gaining new, unconfirmed wire values.
    let Some(profile) = settings.active_profile() else {
        return vec![];
    };
    let data = settings.effective_model_metadata(&profile.id, &profile.model);
    if data.supports_reasoning == Some(false) {
        return vec![ThinkingLevel::Off];
    }
    if let Some(levels) = &data.reasoning_levels {
        return ThinkingLevel::ALL
            .into_iter()
            .filter(|level| *level == ThinkingLevel::Off || levels.contains(level))
            .collect();
    }
    LEGACY_THINKING_LEVELS.to_vec()
}

/// A configured source remains a real filter even when it is the only profile.
fn composer_model_picker_layout(viewport_width: f32, has_profiles: bool) -> (bool, f32) {
    let show_rail = has_profiles && viewport_width >= 360.;
    let width: f32 = if show_rail { 464. } else { 340. };
    (show_rail, width.min(viewport_width - 24.).max(100.))
}

/// One native scroll viewport per completion kind. Pointer scrolling never
/// changes the highlighted keyboard row or gets pulled back on repaint.
#[derive(Default)]
struct CompletionListViewport {
    scroll: gpui_kit::ScrollHandle,
    previous: std::cell::RefCell<Option<(String, Vec<String>, usize)>>,
}

impl CompletionListViewport {
    fn sync(&self, content: Option<(&str, Vec<String>, usize)>) {
        let mut previous = self.previous.borrow_mut();
        let Some((query, rows, highlight)) = content else {
            if previous.take().is_some() {
                self.scroll.set_offset(Default::default());
                self.scroll.scroll_to_item(0);
            }
            return;
        };
        let highlight = highlight.min(rows.len().saturating_sub(1));
        let changed_list = previous
            .as_ref()
            .is_none_or(|(old_query, old_rows, _)| old_query != query || *old_rows != rows);
        let moved = previous
            .as_ref()
            .is_none_or(|(_, _, old)| *old != highlight);
        if changed_list {
            self.scroll.set_offset(Default::default());
        }
        if changed_list || moved {
            // Child zero is the heading. Include it when returning to the
            // first result; otherwise reveal only enough to show the full row.
            self.scroll
                .scroll_to_item(if highlight == 0 { 0 } else { highlight + 1 });
        }
        *previous = Some((query.to_owned(), rows, highlight));
    }
}

/// The opaque, stationary hitbox wraps the inner native scroll viewport.
/// Bubble scrolling reaches the inner viewport first and is then always
/// consumed here, including when no further offset is possible.
fn completion_surface(
    id: &'static str,
    animation: &'static str,
    menu: impl IntoElement + Styled + 'static,
    reduced_motion: bool,
) -> gpui_kit::AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_row()
        .justify_start()
        .w_full()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_mouse_down(gpui_kit::MouseButton::Right, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_mouse_up(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_mouse_up(gpui_kit::MouseButton::Right, |_, _, cx| {
            cx.stop_propagation()
        })
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(crate::motion::enter_in_place(
            menu,
            animation,
            reduced_motion,
        ))
        .into_any_element()
}

fn completion_heading(
    id: &'static str,
    key: &'static str,
    title: &'static str,
    count: usize,
    t: &ThemeTokens,
) -> impl IntoElement {
    div()
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(7.))
        .py(px(6.))
        .mb(px(3.))
        .border_b_1()
        .border_color(t.border_subtle)
        .child(
            div()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(t.accent_tint)
                .text_color(t.accent)
                .text_size(t.ui_text(TEXT_MONO_PX))
                .child(key),
        )
        .child(
            Label::new(title)
                .id(id)
                .flex_1()
                .text_color(t.text_primary)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_size(t.ui_text(TEXT_SMALL_PX)),
        )
        .child(
            div()
                .text_color(t.text_muted)
                .text_size(t.ui_text(TEXT_MICRO_PX))
                .child(count.to_string()),
        )
}

fn picker_title(id: &'static str, label: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(9.))
        .py(px(if tokens.is_steel() { 6. } else { 7. }))
        .when(!tokens.is_steel(), |row| {
            row.child(
                div()
                    .flex_none()
                    .w(px(3.))
                    .h(px(11.))
                    .rounded(px(2.))
                    .bg(tokens.accent),
            )
        })
        .child(
            Label::new(label)
                .id(id)
                .font_weight(if tokens.is_steel() {
                    gpui_kit::FontWeight::BOLD
                } else {
                    gpui_kit::FontWeight::SEMIBOLD
                })
                .text_size(tokens.ui_text(if tokens.is_steel() {
                    TEXT_MICRO_PX
                } else {
                    TEXT_SMALL_PX
                }))
                .text_color(if tokens.is_steel() {
                    tokens.text_muted
                } else {
                    tokens.text_primary
                }),
        )
}

fn picker_option(
    label_id: (&'static str, usize),
    description_id: (&'static str, usize),
    label: &'static str,
    description: &'static str,
    icon: gpui_kit::component::Icon,
    selected: bool,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .size(px(26.))
                .rounded(px(7.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .bg(if selected {
                    if tokens.is_steel() {
                        tokens.active
                    } else {
                        tokens.accent_tint
                    }
                } else {
                    tokens.tile
                })
                .child(icon),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    Label::new(label)
                        .id(label_id)
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(description)
                        .id(description_id)
                        .whitespace_normal()
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary),
                ),
        )
        .child(
            div()
                .flex_none()
                .pt(px(2.))
                .w(px(13.))
                .children(selected.then(|| Icons::check(13., tokens.accent))),
        )
}

fn popup_anchor(menu: impl IntoElement, align_end: bool, lift_px: f32) -> impl IntoElement {
    let anchor = if align_end {
        gpui_kit::Anchor::BottomRight
    } else {
        gpui_kit::Anchor::BottomLeft
    };
    div()
        .absolute()
        .top_0()
        .when(align_end, |el| el.right_0())
        .when(!align_end, |el| el.left_0())
        .w(px(0.))
        .h(px(0.))
        .child(
            gpui_kit::deferred(
                gpui_kit::anchored()
                    .anchor(anchor)
                    .offset(gpui_kit::point(px(0.), px(-lift_px.max(6.))))
                    .snap_to_window_with_margin(px(12.))
                    .child(menu),
            )
            .with_priority(3),
        )
}

fn thinking_level_label(locale: Locale, level: ThinkingLevel) -> &'static str {
    t(locale, crate::i18n::thinking_level_key(level))
}

fn thinking_level_accessibility(locale: Locale, level: ThinkingLevel) -> SharedString {
    format!(
        "{}: {}",
        t(locale, TextKey::CapabilityReasoning),
        thinking_level_label(locale, level)
    )
    .into()
}

/// Footer hint shown under an open autocomplete panel: `Tab to accept · Esc to ignore`.
fn completion_hint(locale: Locale, tokens: &ThemeTokens) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .px(px(8.0))
        .pt(px(4.0))
        .child(
            Label::new(t(locale, TextKey::SuggestionHint))
                .id("completion-hint-label")
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        )
}

/// Renders the composer and its queued prompts, autocomplete, and configuration popovers.
///
/// The body builds a deep element tree by value, so it is delegated to [`render_capsule`] and erased
/// to `AnyElement` here. Building it directly in this frame allocated ~660 KB of stack, which tripped
/// `clippy::large_stack_frames` and risked overflowing on smaller stacks.
pub fn render(
    props: ComposerProps<'_>,
    actions: ComposerActions,
    tokens: &ThemeTokens,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    render_with_dock(props, ComposerDock::default(), actions, tokens, window, cx)
}

/// What the Mist shell attaches to the composer. Other styles leave it at the default.
#[derive(Default)]
pub(crate) struct ComposerDock {
    /// Checklist header drawn inside the top of the capsule.
    pub header: Option<gpui_kit::AnyElement>,
    /// A card directly above already draws the top edge.
    pub joined: bool,
    /// The home screen always offers the roomy form.
    pub roomy: bool,
    /// Project picker of the home form.
    pub project: Option<gpui_kit::AnyElement>,
}

/// Same as [`render`], with the surfaces Mist docks onto the capsule.
pub(crate) fn render_with_dock(
    props: ComposerProps<'_>,
    dock: ComposerDock,
    actions: ComposerActions,
    tokens: &ThemeTokens,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    render_capsule(props, dock, actions, tokens, window, cx).into_any_element()
}

// The body assembles a deeply nested GPUI element tree; its frame is dominated by the concrete
// `Div`/`Button` types it folds together rather than by self-reference, so splitting it further only
// moves the cost. This is a view builder, not a hot recursive path, and the app renders it on a
// dedicated 32 MB workbench thread, so the large frame is the intended steady state.
// `clippy::large_stack_frames` was renamed to `clippy::large_unopt_stack_frames`; both names are
// registered so neither toolchain reports it as an unknown lint.
fn render_capsule(
    props: ComposerProps<'_>,
    dock: ComposerDock,
    actions: ComposerActions,
    tokens: &ThemeTokens,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let menu_height = popover_height(props.viewport_height);
    let ComposerProps {
        locale,
        textarea,
        draft_text,
        busy,
        session_preview_pending,
        selections_locked,
        permission_selection_locked,
        model_selection_locked,
        execution_save_pending,
        focused,
        viewport_height,
        viewport_width,
        model_name,
        needs_model_setup,
        settings,
        agent_mode,
        permission_mode,
        thinking_level,
        mode_menu_open,
        permission_menu_open,
        model_menu_open,
        model_search_input,
        model_query,
        model_highlight,
        model_scroll,
        reasoning_focus,
        reasoning_slider,
        reasoning_preview,
        model_source,
        model_recents,
        model_save_pending,
        refreshing_models,
        model_picker_focus,
        mode_picker_focus,
        mode_row_focus,
        permission_picker_focus,
        permission_row_focus,
        attachments,
        image_count,
        image_bytes,
        image_preview_url,
        queued_prompts,
        pending_supplements,
        mention_query,
        mention_candidates,
        mention_selected,
        slash_selected,
        show_context_pill,
        context_ratio,
        context_compaction_policy,
        retrying,
        completion_dismissed,
        compact_toolbar,
        voice_enabled,
        voice_recording,
        voice_transcribing,
        send_epoch,
    } = props;

    let keyboard_controls = window.last_input_was_keyboard();
    let actions = Rc::new(actions);
    let content_width =
        crate::theme::conversation_content_width(tokens.column_width, tokens.reading_width);
    let toolbar_width = (content_width - 22.).max(0.);
    // Picker cards are anchored to the capsule; a wide application window with
    // a narrow split must not cause menus to expand outside that conversation.
    let viewport_width = viewport_width.min(content_width + 24.);
    let reduced_motion = cx.reduce_motion();
    let compact_surface = toolbar_width < 500. || viewport_height < 440.;
    // Keep the editor above its controls at every width. Extra type scale gets
    // more hit area without making a default one-line draft needlessly tall.
    let control_height = (32. * tokens.ui_font_scale).clamp(32., COMPOSER_TOOLBAR_HEIGHT);
    let split_toolbar = split_composer_toolbar(
        toolbar_width,
        control_height,
        voice_recording || voice_transcribing,
        busy,
        show_context_pill,
    );
    let action_height = control_height.min(SEND_BUTTON_SIZE);
    let row_height = control_height;
    // The native editor supplies its own text inset; avoid doubling the outer margin.
    let composer_inset = if compact_surface { 3. } else { 4. };
    let mist = tokens.is_mist();
    let ComposerDock {
        header: dock_header,
        joined,
        roomy,
        project,
    } = dock;
    // One line holds the editor and every control; anything longer opens the roomy form.
    let inline = mist
        && !roomy
        && content_width >= 520.
        && attachments.is_empty()
        && image_count == 0
        && !(voice_recording || voice_transcribing)
        && super::mist::fits_one_line(
            draft_text,
            content_width - if busy { 400. } else { 330. },
            tokens.ui_font_scale,
        );
    let show_action_label = !mist && (split_toolbar || toolbar_width >= 460.);
    let show_left_chevrons = if mist {
        false
    } else if split_toolbar {
        toolbar_width >= 390.
    } else {
        toolbar_width >= 730.
    };
    let show_model_badge = if mist {
        false
    } else if split_toolbar {
        toolbar_width >= 340.
    } else {
        toolbar_width >= 712.
    };
    let model_label_width = if split_toolbar {
        composer_model_label_max_width(content_width, compact_toolbar)
    } else if toolbar_width < 510. {
        72.
    } else {
        106.
    };
    let enter_to_send = settings.enter_to_send.unwrap_or(true);
    let has_payload = has_composer_payload(draft_text, attachments, image_count);
    let can_submit = has_payload
        && !execution_save_pending
        && submit_destination_ready(needs_model_setup, session_preview_pending);
    let configure_model = t(locale, TextKey::WelcomeConfigureModel);
    // Native display rows include soft wraps and composition; reading the
    // existing editor map does not re-shape text or move the IME caret.
    let hard_rows = draft_text.split('\n').take(9).count();
    let measured_rows = if draft_text.is_empty() {
        1
    } else {
        textarea.read(cx).display_map().wrap_row_count()
    };
    let textarea_h = if inline {
        field_height(1, tokens.ui_font_scale)
    } else {
        field_height(
            hard_rows.max(measured_rows).max(if roomy { 2 } else { 1 }),
            tokens.ui_font_scale,
        )
        .min((viewport_height * 0.36).clamp(64., 180.))
    };
    // Menus open above the capsule, whichever form it has.
    let menu_lift = if inline { 18. } else { textarea_h + 26. };
    let model_menu_open = model_menu_open && !needs_model_setup;
    let any_picker_open = model_menu_open || mode_menu_open || permission_menu_open;
    let slash_matches: Vec<SlashCommand> = if !busy && !any_picker_open && !completion_dismissed {
        matching_slash_commands_for_locale(locale, draft_text)
    } else {
        Vec::new()
    };
    let show_mention_popover = mention_query.is_some()
        && !completion_dismissed
        && !any_picker_open
        && slash_matches.is_empty();

    let effective_perm = if agent_mode == AgentMode::Goal {
        PermissionMode::Auto
    } else {
        permission_mode
    };

    // ── Queued / pending strip above popovers/capsule (Claude Code / Codex style) ──
    let total_pending = pending_supplements.len() + queued_prompts.len();
    let steering_in_queue = queued_prompts
        .iter()
        .filter(|p| {
            matches!(
                p.delivery,
                crate::state::QueuedDelivery::SupplementPending { .. }
            )
        })
        .count();
    let held_count = queued_prompts
        .iter()
        .filter(|p| p.delivery == crate::state::QueuedDelivery::Held)
        .count();
    let queued_only_count = queued_prompts
        .iter()
        .filter(|p| p.delivery == crate::state::QueuedDelivery::Queued)
        .count();
    let steering_total = pending_supplements.len() + steering_in_queue;
    let removable_count = queued_prompts.len().saturating_sub(steering_in_queue);
    let tray_hint = if busy && queued_only_count > 0 {
        Some(match locale {
            Locale::ZhCn => "完成后自动发送",
            Locale::ZhTw => "完成後自動傳送",
            _ => "Auto-sends when done",
        })
    } else if !busy && held_count > 0 {
        Some(match locale {
            Locale::ZhCn => "已暂停自动发送",
            Locale::ZhTw => "已暫停自動傳送",
            _ => "Paused — retry or edit",
        })
    } else if !busy && queued_only_count > 0 {
        Some(match locale {
            Locale::ZhCn => "待发送",
            Locale::ZhTw => "待傳送",
            _ => "Ready to send",
        })
    } else {
        None
    };
    let item_tooltip = |item: &QueuedPrompt| -> SharedString {
        let mut lines = Vec::new();
        let body = item.text.trim();
        if !body.is_empty() {
            let preview = if body.chars().count() > 360 {
                let head: String = body.chars().take(360).collect();
                format!("{head}…")
            } else {
                body.to_owned()
            };
            lines.push(preview);
        } else {
            lines.push(t(locale, TextKey::EmptyDraftAttachmentLabel).to_string());
        }
        if !item.attachments.is_empty() {
            let names: Vec<String> = item
                .attachments
                .iter()
                .take(4)
                .map(|p| {
                    std::path::Path::new(p.trim_end_matches(['/', '\\']))
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| p.clone())
                })
                .collect();
            let extra = item.attachments.len().saturating_sub(names.len());
            let mut label = names.join(", ");
            if extra > 0 {
                label.push_str(&format!(" +{extra}"));
            }
            lines.push(match locale {
                Locale::ZhCn => format!("附件: {label}"),
                Locale::ZhTw => format!("附件: {label}"),
                _ => format!("Files: {label}"),
            });
        }
        if !item.images.is_empty() {
            lines.push(match locale {
                Locale::ZhCn => format!("图片: {} 张", item.images.len()),
                Locale::ZhTw => format!("圖片: {} 張", item.images.len()),
                _ => format!("Images: {}", item.images.len()),
            });
        }
        SharedString::from(lines.join("\n"))
    };
    let att_tooltip = |item: &QueuedPrompt| -> SharedString {
        let mut parts = Vec::new();
        if !item.attachments.is_empty() {
            parts.push(match locale {
                Locale::ZhCn => format!("{} 个文件", item.attachments.len()),
                Locale::ZhTw => format!("{} 個檔案", item.attachments.len()),
                _ => format!("{} files", item.attachments.len()),
            });
        }
        if !item.images.is_empty() {
            parts.push(match locale {
                Locale::ZhCn => format!("{} 张图片", item.images.len()),
                Locale::ZhTw => format!("{} 張圖片", item.images.len()),
                _ => format!("{} images", item.images.len()),
            });
        }
        SharedString::from(parts.join(" · "))
    };
    let steering_dot = |prefix: &'static str, item_id: u64, color: Hsla, reduce: bool| {
        let dot = div().size(px(5.0)).rounded_full().bg(color);
        if reduce {
            dot.into_any_element()
        } else {
            dot.with_animation(
                crate::motion::scoped_id(prefix, item_id),
                crate::motion::pulse(),
                |el, p| el.opacity(p),
            )
            .into_any_element()
        }
    };
    let drag_grip = |color: Hsla| {
        let dot = || div().size(px(2.0)).rounded_full().bg(color);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pr(px(1.0))
            .child(div().flex().gap(px(2.0)).child(dot()).child(dot()))
            .child(div().flex().gap(px(2.0)).child(dot()).child(dot()))
            .child(div().flex().gap(px(2.0)).child(dot()).child(dot()))
    };
    let reduce_motion = cx.reduce_motion();
    let queued_strip = (total_pending > 0).then(|| {
        let clear_ref = actions.clone();
        let header_label = {
            let mut parts = Vec::new();
            match locale {
                Locale::ZhCn => {
                    if steering_total > 0 {
                        parts.push(format!("注入中 {steering_total}"));
                    }
                    if queued_only_count > 0 {
                        parts.push(format!("排队 {queued_only_count}"));
                    }
                    if held_count > 0 {
                        parts.push(format!("未发送 {held_count}"));
                    }
                }
                Locale::ZhTw => {
                    if steering_total > 0 {
                        parts.push(format!("注入中 {steering_total}"));
                    }
                    if queued_only_count > 0 {
                        parts.push(format!("排隊 {queued_only_count}"));
                    }
                    if held_count > 0 {
                        parts.push(format!("未傳送 {held_count}"));
                    }
                }
                _ => {
                    if steering_total > 0 {
                        parts.push(format!("Steering {steering_total}"));
                    }
                    if queued_only_count > 0 {
                        parts.push(format!("Queued {queued_only_count}"));
                    }
                    if held_count > 0 {
                        parts.push(format!("Not sent {held_count}"));
                    }
                }
            }
            if parts.is_empty() {
                format!(
                    "{} ({total_pending})",
                    t(locale, TextKey::QueuedPromptsLabel)
                )
            } else {
                parts.join(" · ")
            }
        };
        let strip = div()
            .id("composer-queued-strip")
            .flex()
            .flex_col()
            .gap(px(5.0))
            .w_full()
            .p(px(7.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(tokens.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(4.0))
                    .pb(px(5.0))
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(Icons::layers(12.0, tokens.accent))
                            .child(
                                Label::new(SharedString::from(header_label))
                                    .id("queued-header-label")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_secondary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .children(tray_hint.map(|hint| {
                                Label::new(hint)
                                    .id("queued-header-hint")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted)
                            }))
                            .children((removable_count >= 2).then(|| {
                                let clear_label = match locale {
                                    Locale::ZhCn => "清空队列",
                                    Locale::ZhTw => "清空佇列",
                                    _ => "Clear",
                                };
                                super::controls::action_button(
                                    keyboard_controls,
                                    "queued-clear-all",
                                )
                                .xsmall()
                                .ghost()
                                .h(px(18.0))
                                .px(px(6.0))
                                .tab_stop(true)
                                .accessibility_label(clear_label)
                                .on_click(move |_, window, cx| {
                                    call(&clear_ref.clear_queued, window, cx)
                                })
                                .child(
                                    Label::new(clear_label)
                                        .id("queued-clear-all-label")
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted),
                                )
                            })),
                    ),
            );

        let queue_scroll = window
            .use_keyed_state("composer-queued-scroll", cx, |_, _| {
                gpui_kit::ScrollHandle::new()
            })
            .read(cx)
            .clone();
        let mut rows = div()
            .id("composer-queued-rows")
            .track_scroll(&queue_scroll)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .max_h(px(queue_rows_max_height(viewport_height)))
            .overflow_y_scroll();

        // Direct in-flight `Ctrl+Enter` supplements appear first with full retract/edit/demote
        // controls (Claude Code / Codex Desktop parity) so users are never locked out while waiting.
        for item in pending_supplements {
            let item_id = item.id;
            let (steer_turn, steer_req) = match item.delivery {
                crate::state::QueuedDelivery::SupplementPending {
                    turn_id,
                    request_id,
                } => (turn_id, request_id),
                _ => continue,
            };
            let summary = if item.text.trim().is_empty() {
                t(locale, TextKey::EmptyDraftAttachmentLabel).to_string()
            } else {
                item.text.replace('\n', " ")
            };
            let att_count = item.attachments.len() + item.images.len();
            let badge_label = match locale {
                Locale::ZhCn => "注入中",
                Locale::ZhTw => "注入中",
                _ => "Steering",
            };
            let move_q_tip = match locale {
                Locale::ZhCn => "撤回并转为排队",
                Locale::ZhTw => "撤回並轉為排隊",
                _ => "Move back to queue",
            };
            let edit_tip = match locale {
                Locale::ZhCn => "撤回并编辑",
                Locale::ZhTw => "撤回並編輯",
                _ => "Withdraw & edit",
            };
            let cancel_tip = match locale {
                Locale::ZhCn => "撤回取消",
                Locale::ZhTw => "撤回取消",
                _ => "Cancel steer",
            };
            let demote_ref = actions.clone();
            let edit_ref = actions.clone();
            let cancel_ref = actions.clone();
            let row_tip = item_tooltip(item);
            let att_tip = att_tooltip(item);
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("pending-steer-{item_id}")))
                    .relative()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface)
                    .border_1()
                    .border_color(tokens.accent.opacity(0.32))
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(row_tip.clone()).build(w, cx)
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(2.5))
                            .h(px(16.0))
                            .rounded_full()
                            .bg(tokens.accent),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(5.0))
                            .py(px(1.5))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.accent.opacity(0.14))
                            .child(steering_dot(
                                "steer-dot-pulse",
                                item_id,
                                tokens.accent,
                                reduce_motion,
                            ))
                            .child(
                                Label::new(badge_label)
                                    .id(SharedString::from(format!("steer-badge-{item_id}")))
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.accent),
                            ),
                    )
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(summary))
                                .id(SharedString::from(format!("steer-text-{item_id}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                        ),
                    )
                    .children((att_count > 0).then(|| {
                        div()
                            .id(SharedString::from(format!("steer-att-pill-{item_id}")))
                            .flex_none()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(PILL_RADIUS))
                            .bg(tokens.surface_deep)
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(att_tip.clone())
                                    .build(w, cx)
                            })
                            .child(
                                Label::new(SharedString::from(format!("+{att_count}")))
                                    .id(SharedString::from(format!("steer-att-{item_id}")))
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_secondary),
                            )
                    }))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                super::controls::action_button(
                                    keyboard_controls,
                                    SharedString::from(format!("steer-to-queue-{item_id}")),
                                )
                                .icon(Icons::arrow_down(11.0, tokens.text_secondary))
                                .xsmall()
                                .ghost()
                                .tab_stop(true)
                                .accessibility_label(move_q_tip)
                                .tooltip(move_q_tip)
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &demote_ref.withdraw_steer {
                                        cb(
                                            steer_turn,
                                            steer_req,
                                            crate::state::WithdrawIntent::MoveToQueue,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            )
                            .child(
                                super::controls::action_button(
                                    keyboard_controls,
                                    SharedString::from(format!("steer-edit-{item_id}")),
                                )
                                .icon(Icons::pencil(11.0, tokens.text_secondary))
                                .xsmall()
                                .ghost()
                                .tab_stop(true)
                                .accessibility_label(edit_tip)
                                .tooltip(edit_tip)
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &edit_ref.withdraw_steer {
                                        cb(
                                            steer_turn,
                                            steer_req,
                                            crate::state::WithdrawIntent::Edit,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            )
                            .child(
                                super::controls::action_button(
                                    keyboard_controls,
                                    SharedString::from(format!("steer-cancel-{item_id}")),
                                )
                                .icon(Icons::close(11.0, tokens.text_muted))
                                .xsmall()
                                .ghost()
                                .tab_stop(true)
                                .accessibility_label(cancel_tip)
                                .tooltip(cancel_tip)
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &cancel_ref.withdraw_steer {
                                        cb(
                                            steer_turn,
                                            steer_req,
                                            crate::state::WithdrawIntent::Discard,
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            ),
                    )
                    .with_animation(
                        crate::motion::scoped_id("steer-row-in", item_id),
                        crate::motion::pop_in(),
                        |el, p| {
                            el.top(px(crate::motion::slide_up(p, 5.0)))
                                .opacity(crate::motion::settle_opacity(p))
                        },
                    ),
            );
        }

        // Group rows cleanly in priority order: Steering -> Queued (#1..#N) -> Not sent (Held).
        let mut ordered_indices: Vec<usize> = Vec::with_capacity(queued_prompts.len());
        for (i, item) in queued_prompts.iter().enumerate() {
            if matches!(
                item.delivery,
                crate::state::QueuedDelivery::SupplementPending { .. }
            ) {
                ordered_indices.push(i);
            }
        }
        for (i, item) in queued_prompts.iter().enumerate() {
            if item.delivery == crate::state::QueuedDelivery::Queued {
                ordered_indices.push(i);
            }
        }
        for (i, item) in queued_prompts.iter().enumerate() {
            if item.delivery == crate::state::QueuedDelivery::Held {
                ordered_indices.push(i);
            }
        }
        let mut fifo_rank = 0usize;
        for idx in ordered_indices {
            let item = &queued_prompts[idx];
            let item_id = item.id;
            let pending_pair = match item.delivery {
                crate::state::QueuedDelivery::SupplementPending {
                    turn_id,
                    request_id,
                } => Some((turn_id, request_id)),
                _ => None,
            };
            let pending = pending_pair.is_some();
            let held = item.delivery == crate::state::QueuedDelivery::Held;
            let is_queued = item.delivery == crate::state::QueuedDelivery::Queued;
            if is_queued {
                fifo_rank += 1;
            }
            let summary = if item.text.trim().is_empty() {
                t(locale, TextKey::EmptyDraftAttachmentLabel).to_string()
            } else {
                item.text.replace('\n', " ")
            };
            let att_count = item.attachments.len() + item.images.len();
            let (badge_text, badge_fg, badge_bg) = if pending {
                let label = match locale {
                    Locale::ZhCn => "注入中".to_owned(),
                    Locale::ZhTw => "注入中".to_owned(),
                    _ => "Steering".to_owned(),
                };
                (label, tokens.accent, tokens.accent.opacity(0.14))
            } else if held {
                (
                    t(locale, TextKey::SupplementHeld).to_owned(),
                    tokens.status_approval,
                    tokens.status_approval.opacity(0.16),
                )
            } else {
                (
                    format!("#{fifo_rank}"),
                    tokens.text_secondary,
                    tokens.surface_deep,
                )
            };
            let promote_ref = actions.clone();
            let demote_ref = actions.clone();
            let reorder_ref = actions.clone();
            let send_ref = actions.clone();
            let edit_ref = actions.clone();
            let remove_ref = actions.clone();
            let drag_preview_text = SharedString::from(summary.clone());
            let drag_fg = tokens.text_primary;
            let drag_bg = tokens.surface;
            let drag_border = tokens.accent.opacity(0.6);
            let drop_border = tokens.accent;
            let drop_bg = tokens.accent.opacity(0.06);
            let row_tip = item_tooltip(item);
            let att_tip = att_tooltip(item);
            let reorderable = is_queued && queued_only_count >= 2;
            let row = div()
                .id(SharedString::from(format!("queued-row-{item_id}")))
                .relative()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .h(px(30.0))
                .px(px(8.0))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(if pending {
                    tokens.accent.opacity(0.32)
                } else if held {
                    tokens.status_approval.opacity(0.36)
                } else {
                    tokens.border.opacity(0.55)
                })
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(row_tip.clone()).build(w, cx)
                })
                .when(reorderable, |el| {
                    el.cursor_grab()
                        .on_drag(DraggedQueuedPrompt { id: item_id }, move |_, _, _, cx| {
                            cx.new(|_| QueuedDragPreview {
                                label: drag_preview_text.clone(),
                                fg: drag_fg,
                                bg: drag_bg,
                                border: drag_border,
                            })
                        })
                        .drag_over::<DraggedQueuedPrompt>(move |style, _, _, _| {
                            style.border_t_2().border_color(drop_border).bg(drop_bg)
                        })
                        .on_drop(move |drag: &DraggedQueuedPrompt, window, cx| {
                            if drag.id != item_id
                                && let Some(cb) = &reorder_ref.reorder_queued
                            {
                                cb(drag.id, item_id, window, cx);
                            }
                        })
                });
            rows = rows.child(
                row.children(pending.then(|| {
                    div()
                        .flex_none()
                        .w(px(2.5))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(tokens.accent)
                }))
                .children(held.then(|| {
                    div()
                        .flex_none()
                        .w(px(2.5))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(tokens.status_approval)
                }))
                .children(reorderable.then(|| drag_grip(tokens.text_muted.opacity(0.65))))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(5.0))
                        .py(px(1.5))
                        .rounded(px(PILL_RADIUS))
                        .bg(badge_bg)
                        .children(pending.then(|| {
                            steering_dot(
                                "queued-steer-dot-pulse",
                                item_id,
                                tokens.accent,
                                reduce_motion,
                            )
                        }))
                        .child(
                            Label::new(SharedString::from(badge_text))
                                .id(SharedString::from(format!("queued-badge-{item_id}")))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(badge_fg),
                        ),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(SharedString::from(summary))
                            .id(SharedString::from(format!("queued-text-{item_id}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                    ),
                )
                .children((att_count > 0).then(|| {
                    div()
                        .id(SharedString::from(format!("queued-att-pill-{item_id}")))
                        .flex_none()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(PILL_RADIUS))
                        .bg(tokens.surface_deep)
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(att_tip.clone()).build(w, cx)
                        })
                        .child(
                            Label::new(SharedString::from(format!("+{att_count}")))
                                .id(SharedString::from(format!("queued-att-{item_id}")))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_secondary),
                        )
                }))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .children((is_queued && fifo_rank > 1).then(|| {
                            super::controls::action_button(
                                keyboard_controls,
                                SharedString::from(format!("queued-up-{item_id}")),
                            )
                            .icon(Icons::arrow_up(11.0, tokens.text_secondary))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(t(locale, TextKey::MoveQueuedUpTip))
                            .tooltip(t(locale, TextKey::MoveQueuedUpTip))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &promote_ref.promote_queued {
                                    cb(item_id, window, cx);
                                }
                            })
                        }))
                        .children((is_queued && fifo_rank < queued_only_count).then(|| {
                            super::controls::action_button(
                                keyboard_controls,
                                SharedString::from(format!("queued-down-{item_id}")),
                            )
                            .icon(Icons::arrow_down(11.0, tokens.text_secondary))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(t(locale, TextKey::MoveQueuedDownTip))
                            .tooltip(t(locale, TextKey::MoveQueuedDownTip))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &demote_ref.demote_queued {
                                    cb(item_id, window, cx);
                                }
                            })
                        }))
                        .children(
                            pending_pair
                                .into_iter()
                                .flat_map(|(steer_turn, steer_req)| {
                                    let demote_q = actions.clone();
                                    let edit_q = actions.clone();
                                    let cancel_q = actions.clone();
                                    let move_q_tip = match locale {
                                        Locale::ZhCn => "撤回并转为排队",
                                        Locale::ZhTw => "撤回並轉為排隊",
                                        _ => "Move back to queue",
                                    };
                                    let edit_tip = match locale {
                                        Locale::ZhCn => "撤回并编辑",
                                        Locale::ZhTw => "撤回並編輯",
                                        _ => "Withdraw & edit",
                                    };
                                    let cancel_tip = match locale {
                                        Locale::ZhCn => "撤回取消",
                                        Locale::ZhTw => "撤回取消",
                                        _ => "Cancel steer",
                                    };
                                    [
                                        super::controls::action_button(
                                            keyboard_controls,
                                            SharedString::from(format!(
                                                "queued-to-queue-{item_id}"
                                            )),
                                        )
                                        .icon(Icons::arrow_down(11.0, tokens.text_secondary))
                                        .xsmall()
                                        .ghost()
                                        .tab_stop(true)
                                        .accessibility_label(move_q_tip)
                                        .tooltip(move_q_tip)
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(cb) = &demote_q.withdraw_steer {
                                                    cb(
                                                        steer_turn,
                                                        steer_req,
                                                        crate::state::WithdrawIntent::MoveToQueue,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                        super::controls::action_button(
                                            keyboard_controls,
                                            SharedString::from(format!(
                                                "queued-withdraw-edit-{item_id}"
                                            )),
                                        )
                                        .icon(Icons::pencil(11.0, tokens.text_secondary))
                                        .xsmall()
                                        .ghost()
                                        .tab_stop(true)
                                        .accessibility_label(edit_tip)
                                        .tooltip(edit_tip)
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(cb) = &edit_q.withdraw_steer {
                                                    cb(
                                                        steer_turn,
                                                        steer_req,
                                                        crate::state::WithdrawIntent::Edit,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                        super::controls::action_button(
                                            keyboard_controls,
                                            SharedString::from(format!(
                                                "queued-withdraw-cancel-{item_id}"
                                            )),
                                        )
                                        .icon(Icons::close(11.0, tokens.text_muted))
                                        .xsmall()
                                        .ghost()
                                        .tab_stop(true)
                                        .accessibility_label(cancel_tip)
                                        .tooltip(cancel_tip)
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(cb) = &cancel_q.withdraw_steer {
                                                    cb(
                                                        steer_turn,
                                                        steer_req,
                                                        crate::state::WithdrawIntent::Discard,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ),
                                    ]
                                }),
                        )
                        .children((!pending).then(|| {
                            let send_tip: SharedString = if busy {
                                t(locale, TextKey::SendSupplementTip).into()
                            } else if held {
                                match locale {
                                    Locale::ZhCn => "重新发送".into(),
                                    Locale::ZhTw => "重新傳送".into(),
                                    _ => "Retry sending".into(),
                                }
                            } else {
                                t(locale, TextKey::SendQueuedNowTip).into()
                            };
                            super::controls::action_button(
                                keyboard_controls,
                                SharedString::from(format!("queued-send-{item_id}")),
                            )
                            .debug_selector(move || format!("queued-send-{item_id}"))
                            .icon(Icons::send(11.0, tokens.accent))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(send_tip.clone())
                            .tooltip(send_tip)
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &send_ref.send_queued_now {
                                    cb(item_id, window, cx);
                                }
                            })
                        }))
                        .children((!pending).then(|| {
                            let swap_tip = match locale {
                                Locale::ZhCn => "与当前草稿交换并编辑",
                                Locale::ZhTw => "與目前草稿交換並編輯",
                                _ => "Swap with draft & edit",
                            };
                            let edit_tip = if has_payload {
                                swap_tip
                            } else {
                                t(locale, TextKey::EditQueuedTip)
                            };
                            super::controls::action_button(
                                keyboard_controls,
                                SharedString::from(format!("queued-edit-{item_id}")),
                            )
                            .icon(Icons::pencil(11.0, tokens.text_secondary))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(edit_tip)
                            .tooltip(edit_tip)
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &edit_ref.edit_queued {
                                    cb(item_id, window, cx);
                                }
                            })
                        }))
                        .children((!pending).then(|| {
                            super::controls::action_button(
                                keyboard_controls,
                                SharedString::from(format!("queued-del-{item_id}")),
                            )
                            .icon(Icons::close(11.0, tokens.text_muted))
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .accessibility_label(t(locale, TextKey::RemoveQueuedTip))
                            .tooltip(t(locale, TextKey::RemoveQueuedTip))
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &remove_ref.remove_queued {
                                    cb(item_id, window, cx);
                                }
                            })
                        })),
                )
                .with_animation(
                    crate::motion::scoped_id("queued-row-in", item_id),
                    crate::motion::pop_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 5.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                ),
            );
        }

        let rows_with_wheel =
            div()
                .relative()
                .w_full()
                .child(rows)
                .child(crate::motion::smooth_wheel_overlay(
                    "composer-queued-wheel",
                    &queue_scroll,
                    None,
                    window,
                    cx,
                ));
        if cx.reduce_motion() {
            strip.child(rows_with_wheel).into_any_element()
        } else {
            strip
                .child(rows_with_wheel)
                .relative()
                .with_animation(
                    "composer-queued-strip-in",
                    crate::motion::pop_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 8.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                )
                .into_any_element()
        }
    });

    // Anchored popovers above shell ────────────────────────────────────
    let slash_viewport = window
        .use_keyed_state("composer-slash-viewport-state", cx, |_, _| {
            Rc::new(CompletionListViewport::default())
        })
        .read(cx)
        .clone();
    let mention_viewport = window
        .use_keyed_state("composer-mention-viewport-state", cx, |_, _| {
            Rc::new(CompletionListViewport::default())
        })
        .read(cx)
        .clone();
    slash_viewport.sync((!slash_matches.is_empty()).then(|| {
        (
            draft_text,
            slash_matches
                .iter()
                .map(|cmd| cmd.name.to_owned())
                .collect(),
            slash_selected,
        )
    }));
    mention_viewport.sync(show_mention_popover.then(|| {
        (
            mention_query.unwrap_or_default(),
            mention_candidates
                .iter()
                .take(12)
                .map(|row| row.path_token())
                .collect(),
            mention_selected,
        )
    }));
    let slash_popover = (!slash_matches.is_empty()).then(|| {
        let rows = slash_matches.len();
        let highlighted = slash_selected.min(rows - 1);
        let mut menu = div()
            .id("composer-slash-popover")
            .debug_selector(|| "composer-slash-scroll-viewport".into())
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .track_scroll(&slash_viewport.scroll)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w_full()
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(completion_heading(
                "slash-heading",
                "/",
                t(locale, TextKey::CommandsSection),
                rows,
                tokens,
            ));

        for (idx, cmd) in slash_matches.into_iter().enumerate() {
            let actions_ref = actions.clone();
            let hover_bg = tokens.hover;
            let active_bg = tokens.active;
            let row_bg = (idx == highlighted).then_some(active_bg);
            let cmd_name = cmd.name;
            let mut row = div()
                .id(SharedString::from(format!("slash-{cmd_name}")))
                .debug_selector(move || format!("slash-row-{idx}"))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .h(px(control_height))
                .px(px(10.0))
                .rounded(px(ITEM_RADIUS))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &actions_ref.run_slash_command {
                        cb(cmd_name, window, cx);
                    }
                });
            row = match row_bg {
                Some(bg) => row.bg(bg),
                None => row.hover(move |s| s.bg(hover_bg)),
            };
            menu = menu.child(
                row.child(
                    Label::new(cmd.name)
                        .id(SharedString::from(format!("slash-name-{cmd_name}")))
                        .text_size(tokens.ui_text(TEXT_MONO_PX))
                        .text_color(tokens.accent),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(cmd.description)
                            .id(SharedString::from(format!("slash-desc-{cmd_name}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    ),
                ),
            );
        }

        menu = menu.child(completion_hint(locale, tokens));
        completion_surface(
            "composer-slash-popup-surface",
            "composer-slash-popover-in",
            menu,
            reduced_motion,
        )
    });

    let mention_popover = show_mention_popover.then(|| {
        let mut menu = div()
            .id("composer-mention-popover")
            .debug_selector(|| "composer-mention-scroll-viewport".into())
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w_full()
            .max_h(px(menu_height.min(286.0)))
            .overflow_y_scroll()
            .track_scroll(&mention_viewport.scroll)
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(completion_heading(
                "mention-header-label",
                "@",
                t(locale, TextKey::MentionFilesHeader),
                mention_candidates.len().min(12),
                tokens,
            ));

        if mention_candidates.is_empty() {
            menu = menu.child(
                div().px(px(8.0)).py(px(6.0)).child(
                    Label::new(t(locale, TextKey::MentionNoMatches))
                        .id("mention-empty-label")
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        } else {
            let rows = mention_candidates.len().min(12);
            let highlighted = mention_selected.min(rows - 1);
            for (idx, rel_path) in mention_candidates.iter().take(12).enumerate() {
                let actions_ref = actions.clone();
                let picked = rel_path.clone();
                let (display, badge, tooltip) = match rel_path {
                    crate::state::MentionCandidate::File(s) => (s.clone(), None, s.clone()),
                    crate::state::MentionCandidate::Conversation { title, id } => {
                        let kind = match locale {
                            Locale::ZhCn => "会话",
                            Locale::ZhTw => "對話",
                            Locale::Ja => "会話",
                            Locale::Ko => "대화",
                            Locale::De => "Gespräch",
                            Locale::Es => "Conversación",
                            Locale::Fr => "Conversation",
                            Locale::PtBr => "Conversa",
                            Locale::En => "Chat",
                        };
                        (
                            title.clone(),
                            Some(kind.to_string()),
                            format!("{kind}: {title}  ·  {}", id.as_str()),
                        )
                    }
                };
                let is_conversation = matches!(
                    rel_path,
                    crate::state::MentionCandidate::Conversation { .. }
                );
                let selected = idx == highlighted;
                let row = super::controls::action_button(keyboard_controls, ("mention-row", idx))
                    .debug_selector(move || format!("mention-row-{idx}"))
                    .ghost()
                    .small()
                    .tab_stop(false) // Arrow/Enter navigation remains in the composer.
                    .toggled(selected)
                    .accessibility_label(SharedString::from(format!(
                        "{}: {tooltip}",
                        t(locale, TextKey::MentionFilesHeader)
                    )))
                    .tooltip(SharedString::from(tooltip))
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .gap(px(8.))
                    .h(px(control_height + 2.))
                    .px(px(10.))
                    .rounded(px(ITEM_RADIUS))
                    .when(selected, |row| row.bg(tokens.active))
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.pick_mention {
                            cb(picked.clone(), window, cx);
                        }
                    });
                menu = menu.child(
                    row.child(if is_conversation {
                        Icons::layers(12.0, tokens.accent)
                    } else {
                        Icons::file(12.0, tokens.text_secondary)
                    })
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(display))
                                .id(SharedString::from(format!("mention-path-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(if is_conversation {
                                    TEXT_SMALL_PX
                                } else {
                                    TEXT_MONO_PX
                                }))
                                .text_color(tokens.text_primary),
                        ),
                    )
                    .when_some(badge, |el, text| {
                        el.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(PILL_RADIUS))
                                .bg(tokens.surface_deep)
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted)
                                .child(SharedString::from(text)),
                        )
                    }),
                );
            }
        }

        menu = menu.child(completion_hint(locale, tokens));
        completion_surface(
            "composer-mention-popup-surface",
            "composer-mention-popover-in",
            menu,
            reduced_motion,
        )
    });

    let permission_locked = permission_selection_locked || agent_mode == AgentMode::Goal;
    let picker_width = (viewport_width - 24.).clamp(180., 324.);
    let picker_surface = tokens.surface;
    let chip_align_end = toolbar_width < picker_width + 140.;
    let mode_popover = (mode_menu_open && !selections_locked).then(|| {
        let mut menu = div()
            .id("composer-mode-popover")
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui_kit::MouseButton::Right, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_mouse_down(gpui_kit::MouseButton::Middle, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(picker_width))
            .max_h(px(menu_height))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(6.))
            .rounded(px(CARD_RADIUS))
            .bg(picker_surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            });
        menu = menu.child(picker_title(
            "mode-picker-title",
            t(locale, TextKey::ModeLabel),
            tokens,
        ));
        for (idx, (mode, desc)) in [
            (AgentMode::Agent, TextKey::ModeAgentDesc),
            (AgentMode::Plan, TextKey::ModePlanDesc),
            (AgentMode::Goal, TextKey::ModeGoalDesc),
        ]
        .into_iter()
        .enumerate()
        {
            let selected = mode == agent_mode;
            let label = agent_mode_label(locale, mode);
            let actions_ref = actions.clone();
            menu = menu.child(
                super::controls::action_button(keyboard_controls, ("mode-opt", idx))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .track_focus(&mode_row_focus[idx])
                    .debug_selector(|| format!("composer-choose-mode-{idx}"))
                    .w_full()
                    .h_auto()
                    .min_h(px(52.))
                    .py(px(8.))
                    .px(px(9.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(if selected {
                        if tokens.is_steel() {
                            tokens.hover
                        } else {
                            tokens.accent.opacity(0.13)
                        }
                    } else {
                        picker_surface
                    })
                    .selected(selected)
                    .toggled(selected)
                    .tooltip(t(locale, desc))
                    .accessibility_label(label)
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &actions_ref.select_agent_mode {
                            callback(mode, window, cx);
                        }
                    })
                    .child(picker_option(
                        ("mode-name", idx),
                        ("mode-description", idx),
                        label,
                        t(locale, desc),
                        mode_icon(
                            mode,
                            if selected {
                                tokens.accent
                            } else {
                                tokens.text_secondary
                            },
                        ),
                        selected,
                        tokens,
                    )),
            );
        }
        crate::motion::enter_in_place(menu, "composer-mode-popover-in", reduced_motion)
    });
    let permission_popover = (permission_menu_open && !permission_locked).then(|| {
        let options = [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
        ];
        let mut menu = div()
            .id("composer-permission-popover")
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui_kit::MouseButton::Right, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_mouse_down(gpui_kit::MouseButton::Middle, |_, _, cx| {
                cx.stop_propagation()
            })
            .w(px(picker_width))
            .max_h(px(menu_height))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(6.))
            .rounded(px(CARD_RADIUS))
            .bg(picker_surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_click(|_, _, cx| cx.stop_propagation());
        menu = menu.child(picker_title(
            "permission-picker-title",
            t(locale, TextKey::PermissionLabel),
            tokens,
        ));
        for (idx, policy) in options.into_iter().enumerate() {
            let selected = effective_perm == policy;
            let actions_ref = actions.clone();
            let label = permission_mode_label(locale, policy);
            menu = menu.child(
                super::controls::action_button(
                    keyboard_controls,
                    SharedString::from(format!("permission-row-{idx}")),
                )
                .small()
                .ghost()
                .tab_stop(true)
                .track_focus(&permission_row_focus[idx])
                .debug_selector(|| format!("composer-choose-permission-{idx}"))
                .w_full()
                .h_auto()
                .min_h(px(52.))
                .py(px(8.))
                .px(px(9.))
                .rounded(px(ITEM_RADIUS))
                .selected(selected)
                .toggled(selected)
                .accessibility_label(label)
                .on_click(move |_, window, cx| {
                    if let Some(callback) = &actions_ref.select_permission_mode {
                        callback(policy, window, cx);
                    }
                })
                .child(picker_option(
                    ("permission-row-label", idx),
                    ("permission-row-description", idx),
                    label,
                    t(locale, permission_description(policy)),
                    permission_icon(
                        policy,
                        if policy == PermissionMode::Auto {
                            tokens.status_approval
                        } else if selected {
                            tokens.accent
                        } else {
                            tokens.text_secondary
                        },
                    ),
                    selected,
                    tokens,
                )),
            );
        }
        crate::motion::enter_in_place(menu, "composer-permission-popover-in", reduced_motion)
    });

    let display_model_name = settings
        .active_profile()
        .filter(|profile| profile.model == model_name)
        .and_then(|profile| settings.provider_model_override(&profile.id, &profile.model))
        .and_then(|config| config.alias.as_deref())
        .unwrap_or(model_name);
    let levels = composer_thinking_levels(settings);
    let model_popover = (model_menu_open && !model_selection_locked).then(|| {
        let choices = scoped_model_choices(settings, model_query, model_source, model_recents);
        let multiple_profiles = settings.profiles.len() > 1;
        let (show_rail, popup_width) =
            composer_model_picker_layout(viewport_width, !settings.profiles.is_empty());
        let group_headings = multiple_profiles && !model_query.trim().is_empty();
        let empty = choices.is_empty();
        let settings_actions = actions.clone();
        let mut menu = div()
            .id("composer-model-popover")
            .debug_selector(|| "composer-model-sheet".into())
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui_kit::MouseButton::Right, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_mouse_down(gpui_kit::MouseButton::Middle, |_, _, cx| {
                cx.stop_propagation()
            })
            .on_click(|_, _, cx| cx.stop_propagation())
            .max_h(px(menu_height.max(126.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.))
            .w(px(popup_width))
            .p(px(9.))
            .rounded(px(18.))
            .bg(picker_surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .when(!tokens.is_steel(), |menu| {
                menu.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .px(px(4.))
                        .py(px(5.))
                        .child(
                            div()
                                .size(px(30.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(10.))
                                .bg(tokens.accent_tint)
                                .child(Icons::bot(17., tokens.accent)),
                        )
                        .child(
                            Label::new(t(
                                locale,
                                if busy {
                                    TextKey::NextMessageModel
                                } else {
                                    TextKey::SettingsModels
                                },
                            ))
                            .flex_1()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_size(tokens.ui_text(crate::theme::TEXT_BODY_PX))
                            .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .rounded(px(PILL_RADIUS))
                                .px(px(8.))
                                .py(px(2.))
                                .bg(tokens.tile)
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary)
                                .child(choices.len().to_string()),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(Input::new(&model_search_input).small().w_full()),
                    )
                    .child(
                        super::controls::action_button(keyboard_controls, "quick-open-settings")
                            .small()
                            .ghost()
                            .w(px(28.))
                            .h(px(28.))
                            .tab_stop(true)
                            .icon(Icons::settings(14., tokens.text_secondary))
                            .accessibility_label(t(locale, TextKey::ManageModelsInSettings))
                            .tooltip(t(locale, TextKey::ManageModelsInSettings))
                            .on_click(move |_, window, cx| {
                                call(&settings_actions.open_settings, window, cx)
                            }),
                    ),
            );
        let mut list = div()
            .id("quick-models-scroll")
            .track_scroll(&model_scroll)
            .flex()
            .flex_col()
            .gap(px(2.))
            .max_h(px((menu_height - 94.).clamp(40., 260.)))
            .overflow_y_scroll();
        let mut current_group = None::<String>;
        for (idx, choice) in choices.into_iter().enumerate() {
            if group_headings && current_group.as_ref() != Some(&choice.profile_id) {
                list = list.child(
                    div().px(px(8.)).py(px(2.)).child(
                        Label::new(SharedString::from(choice.profile_name.clone()))
                            .id(SharedString::from(format!("quick-model-group-{idx}")))
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                );
                current_group = Some(choice.profile_id.clone());
            }
            let selected = choice.selected;
            let model_label =
                SharedString::from(choice.alias.clone().unwrap_or_else(|| choice.model.clone()));
            let profile_label = SharedString::from(choice.profile_name.clone());
            let aria = SharedString::from(if let Some(alias) = &choice.alias {
                format!("{alias} · {} · {}", choice.model, choice.profile_name)
            } else {
                format!("{} · {}", choice.model, choice.profile_name)
            });
            let actions_ref = actions.clone();
            let emphasized = selected || model_highlight == Some(idx);
            let tone = gpui_kit::base::motion::transition(
                SharedString::from(format!(
                    "composer-model-highlight-{}:{}",
                    choice.profile_id, choice.model
                )),
                if emphasized { 1.0_f32 } else { 0.0 },
                crate::motion::control_feedback(),
                window,
                cx,
            );
            list = list.child(
                super::controls::action_button(
                    keyboard_controls,
                    SharedString::from(format!("quick-model-choice-{idx}")),
                )
                .debug_selector(|| format!("composer-choose-model-{idx}"))
                .small()
                .ghost()
                .tab_stop(true)
                .w_full()
                .h(px(control_height + 3.))
                .px(px(9.))
                .bg(gpui_kit::base::animation::Lerp::lerp(
                    &tokens.surface,
                    &tokens.active,
                    tone,
                ))
                .rounded(px(ITEM_RADIUS))
                .disabled(model_save_pending)
                .selected(selected || model_highlight == Some(idx))
                .toggled(selected)
                .accessibility_label(aria)
                .on_click(move |_, window, cx| {
                    if let Some(callback) = &actions_ref.select_model {
                        callback(choice.clone(), window, cx);
                    }
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div().flex_1().min_w(px(0.)).overflow_hidden().child(
                                Label::new(model_label)
                                    .id(SharedString::from(format!("quick-model-label-{idx}")))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        )
                        .children(show_rail.then(|| {
                            div().max_w(px(104.)).min_w(px(0.)).overflow_hidden().child(
                                Label::new(profile_label)
                                    .id(SharedString::from(format!("quick-model-profile-{idx}")))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_secondary),
                            )
                        }))
                        .children(selected.then(|| Icons::check(13., tokens.accent))),
                ),
            );
        }
        if empty {
            list = list.child(
                div().px(px(8.)).py(px(4.)).child(
                    Label::new(t(
                        locale,
                        if settings.profiles.is_empty() {
                            TextKey::NoSavedProfilesYet
                        } else {
                            TextKey::ComposerNoModels
                        },
                    ))
                    .id("quick-profile-empty")
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
                ),
            );
        }
        if show_rail {
            let hits = composer_model_choices(settings, model_query);
            let mut sources = Vec::new();
            if !model_recents.is_empty() {
                let count = scoped_model_choices(
                    settings,
                    "",
                    Some(&ComposerModelSource::Recent),
                    model_recents,
                )
                .len();
                sources.push((
                    ComposerModelSource::Recent,
                    t(locale, TextKey::ComposerRecentModels).to_owned(),
                    count,
                ));
            }
            for p in &settings.profiles {
                let count = hits
                    .iter()
                    .filter(|choice| choice.profile_id == p.id)
                    .count();
                sources.push((
                    ComposerModelSource::Profile(p.id.clone()),
                    p.name.clone(),
                    count,
                ));
            }
            let mut rail = div()
                .id("quick-model-source-rail")
                .flex_none()
                .flex()
                .flex_col()
                .w(px(114.))
                .pr(px(4.))
                .gap(px(2.))
                .border_r_1()
                .border_color(tokens.border_subtle)
                .max_h(px((menu_height - 94.).clamp(40., 260.)))
                .overflow_y_scroll();
            for (idx, (source, name, count)) in sources.into_iter().enumerate() {
                let selected = model_source == Some(&source);
                let actions_ref = actions.clone();
                let aria = SharedString::from(format!("{name} ({count})"));
                rail = rail.child(
                    super::controls::action_button(
                        keyboard_controls,
                        SharedString::from(format!("quick-model-source-{idx}")),
                    )
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .w_full()
                    .h(px(26.))
                    .px(px(4.))
                    .selected(selected)
                    .toggled(selected)
                    .disabled(!model_query.trim().is_empty())
                    .accessibility_label(aria)
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &actions_ref.select_model_source {
                            callback(source.clone(), window, cx);
                        }
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .child(
                                Label::new(SharedString::from(name))
                                    .id(SharedString::from(format!("quick-source-label-{idx}")))
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_secondary),
                            )
                            .child(
                                Label::new(SharedString::from(count.to_string()))
                                    .id(SharedString::from(format!("quick-source-count-{idx}")))
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    ),
                );
            }
            menu = menu.child(
                div()
                    .flex()
                    .w_full()
                    .gap(px(4.))
                    .child(rail)
                    .child(list.flex_1().min_w(px(0.))),
            );
        } else {
            menu = menu.child(list);
        }
        let clear_legacy = levels == [ThinkingLevel::Off] && thinking_level != ThinkingLevel::Off;
        if levels.len() > 1 || clear_legacy {
            let segments = if clear_legacy {
                let actions_ref = actions.clone();
                div()
                    .flex_1()
                    .child(
                        super::controls::action_button(keyboard_controls, "model-reasoning-clear")
                            .small()
                            .ghost()
                            .w_full()
                            .h(px(crate::theme::CONTROL_COMPACT_PX))
                            .tab_stop(true)
                            .disabled(model_save_pending)
                            .label(thinking_level_label(locale, ThinkingLevel::Off))
                            .accessibility_label(thinking_level_accessibility(
                                locale,
                                ThinkingLevel::Off,
                            ))
                            .on_click(move |_, window, cx| {
                                if let Some(callback) = &actions_ref.select_thinking_level {
                                    callback(ThinkingLevel::Off, window, cx);
                                }
                            }),
                    )
                    .into_any_element()
            } else if levels != LEGACY_THINKING_LEVELS {
                let mut row = div().flex().flex_wrap().gap(px(4.)).flex_1().min_w(px(0.));
                for (index, level) in levels.iter().copied().enumerate() {
                    let actions_ref = actions.clone();
                    row = row.child(
                        super::controls::action_button(
                            keyboard_controls,
                            ("model-reasoning-supported", index),
                        )
                        .debug_selector(|| format!("composer-choose-effort-{index}"))
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .selected(level == thinking_level)
                        .toggled(level == thinking_level)
                        .disabled(model_save_pending)
                        .tooltip(level.as_str())
                        .label(thinking_level_label(locale, level))
                        .accessibility_label(thinking_level_accessibility(locale, level))
                        .on_click(move |_, window, cx| {
                            if let Some(callback) = &actions_ref.select_thinking_level {
                                callback(level, window, cx);
                            }
                        }),
                    );
                }
                row.into_any_element()
            } else {
                let width = 1. / levels.len() as f32;
                let active = reasoning_preview.min(levels.len() - 1);
                let label = thinking_level_label(locale, levels[active]);
                let mut labels = div().absolute().inset_0().flex().items_center();
                for (index, level) in levels.iter().copied().enumerate() {
                    labels = labels.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Label::new(thinking_level_label(locale, level))
                                    .id(SharedString::from(format!(
                                        "model-reasoning-label-{index}"
                                    )))
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .whitespace_nowrap()
                                    .text_color(if index == active {
                                        tokens.text_primary
                                    } else {
                                        tokens.text_muted
                                    }),
                            ),
                    );
                }
                let track = SliderTrack::new(&reasoning_slider)
                    .axis(gpui_kit::Axis::Horizontal)
                    .disabled(model_save_pending)
                    .relative()
                    .w_full()
                    .h(px(crate::theme::CONTROL_COMPACT_PX))
                    .rounded(px(6.))
                    .bg(tokens.hover)
                    .child(
                        SliderIndicator::new(&reasoning_slider)
                            .absolute()
                            .left(gpui_kit::relative(width * 0.5))
                            .right(gpui_kit::relative(width * 0.5))
                            .top_0()
                            .bottom_0(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(gpui_kit::relative(active as f32 * width))
                            .w(gpui_kit::relative(width))
                            .top(px(2.))
                            .bottom(px(2.))
                            .px(px(2.))
                            .child(
                                div()
                                    .relative()
                                    .size_full()
                                    .rounded(px(4.))
                                    .overflow_hidden()
                                    .bg(if tokens.is_steel() {
                                        tokens.active
                                    } else {
                                        tokens.surface
                                    })
                                    .border_1()
                                    .border_color(tokens.border_subtle)
                                    .when(tokens.is_steel(), |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .bottom_0()
                                                .h(px(2.))
                                                .bg(tokens.accent),
                                        )
                                    }),
                            ),
                    )
                    .child(labels);
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        Slider::new(&reasoning_slider)
                            .horizontal()
                            .disabled(model_save_pending)
                            .track_focus(&reasoning_focus)
                            .accessibility_label(SharedString::from(format!(
                                "{}: {label}",
                                t(locale, TextKey::CapabilityReasoning)
                            )))
                            .w_full()
                            .child(track),
                    )
                    .into_any_element()
            };
            if clear_legacy {
                menu = menu.child(
                    div().px(px(5.)).py(px(3.)).child(
                        Label::new(t(locale, TextKey::ComposerReasoningUnavailable))
                            .id("model-reasoning-unavailable-warning")
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                );
            }
            menu = menu.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(4.))
                    .pt(px(8.))
                    .pb(px(2.))
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .children((viewport_width > 480.).then(|| {
                        Label::new(t(locale, TextKey::CapabilityReasoning))
                            .id("model-reasoning-caption")
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted)
                    }))
                    .child(segments),
            );
        }
        {
            let refresh_actions = actions.clone();
            let manage_actions = actions.clone();
            let refresh_label = match (locale, refreshing_models) {
                (Locale::ZhCn, true) => "正在刷新…",
                (Locale::ZhCn, false) => "刷新模型目录",
                (Locale::ZhTw, true) => "正在重新整理…",
                (Locale::ZhTw, false) => "重新整理模型目錄",
                (_, true) => "Refreshing…",
                (_, false) => "Refresh directory",
            };
            let manage_label = match locale {
                Locale::ZhCn => "管理模型",
                Locale::ZhTw => "管理模型",
                _ => "Manage models",
            };
            menu = menu.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .px(px(4.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        super::controls::action_button(keyboard_controls, "composer-model-refresh")
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .disabled(refreshing_models)
                            .icon(Icons::refresh(11., tokens.text_muted))
                            .label(refresh_label)
                            .accessibility_label(refresh_label)
                            .on_click(move |_, window, cx| {
                                call(&refresh_actions.refresh_models, window, cx);
                            }),
                    )
                    .child(
                        super::controls::action_button(keyboard_controls, "composer-model-manage")
                            .xsmall()
                            .ghost()
                            .tab_stop(true)
                            .icon(Icons::settings(11., tokens.text_muted))
                            .label(manage_label)
                            .accessibility_label(manage_label)
                            .on_click(move |_, window, cx| {
                                call(&manage_actions.open_settings, window, cx);
                            }),
                    ),
            );
        }
        crate::motion::enter_in_place(menu, "composer-model-popover-in", reduced_motion)
    });

    let submit = {
        let actions_ref = actions.clone();
        let accessible = composer_submit_hint(locale, busy, enter_to_send);
        let tip = if session_preview_pending {
            SharedString::from(t(locale, TextKey::LoadingConversation))
        } else if needs_model_setup {
            SharedString::from(configure_model)
        } else {
            accessible.clone()
        };
        // With nothing typed yet, the Mist button stays inked and brings the caret back.
        let resting = mist
            && !can_submit
            && !busy
            && !has_payload
            && !needs_model_setup
            && !session_preview_pending;
        let tint = if can_submit || resting {
            tokens.accent_fg
        } else {
            tokens.text_muted
        };
        // Animate only the ink. The control's hit rectangle and tab target stay still.
        let feedback = window.use_keyed_state("submit-pointer-feedback", cx, |_, _| (false, false));
        let (over, pressed) = *feedback.read(cx);
        let tween = |id: &'static str, target: bool, w: &mut Window, cx: &mut App| {
            if cx.reduce_motion() {
                return 0.0;
            }
            gpui_kit::base::motion::transition(
                id,
                if target && can_submit { 1.0_f32 } else { 0.0 },
                crate::motion::control_feedback(),
                w,
                cx,
            )
        };
        let over_t = tween("composer-send-hover", over, window, cx);
        let press_t = tween("composer-send-press", pressed, window, cx);
        let hovered = feedback.clone();
        let down = feedback.clone();
        let up = feedback.clone();
        let button = super::controls::action_button(
            keyboard_controls,
            if busy { "queue-prompt" } else { "send" },
        )
        .debug_selector(|| "composer-submit-trigger".into())
        .small()
        .primary()
        .disabled(!can_submit && !resting)
        .when(
            (tokens.is_steel() || mist) && !can_submit && !resting,
            |b| b.opacity(0.45),
        )
        .rounded(px(crate::theme::PILL_RADIUS))
        .h(px(if tokens.is_steel() {
            36.0_f32.max(action_height)
        } else {
            action_height
        }))
        .min_w(px(if tokens.is_steel() {
            36.0_f32.max(action_height)
        } else {
            action_height
        }))
        .px(px(if show_action_label && !(tokens.is_steel() && !busy) {
            13.
        } else {
            7.
        }))
        .tooltip(tip.clone())
        .tab_stop(can_submit)
        .accessibility_label(tip)
        .on_click(move |_, window, cx| {
            if resting {
                call(&actions_ref.focus_editor, window, cx);
            } else {
                call(&actions_ref.primary, window, cx);
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                // A queue uses its own glyph, so a follow-up is not mistaken for an interrupt.
                .child(
                    div()
                        .size(px(19.))
                        .relative()
                        .flex_none()
                        .overflow_hidden()
                        .child({
                            let base_top = 2. - 2. * over_t + 2.6 * press_t;
                            let icon_ink = div()
                                .absolute()
                                .debug_selector(|| "composer-submit-ink".into())
                                .left(px(1. + 1.8 * over_t))
                                .top(px(base_top))
                                .child(if busy {
                                    Icons::layers(16. - 1.5 * press_t, tint)
                                } else {
                                    Icons::send(16. - 1.5 * press_t, tint)
                                });
                            if send_epoch > 0 && !cx.reduce_motion() {
                                icon_ink
                                    .with_animation(
                                        crate::motion::scoped_id(
                                            "composer-send-launch",
                                            send_epoch,
                                        ),
                                        gpui_kit::Animation::new(std::time::Duration::from_millis(
                                            crate::motion::SEND_BUTTON_PULSE_MS,
                                        )),
                                        move |el, p| {
                                            el.top(px(base_top
                                                + crate::motion::send_icon_launch_offset(p)))
                                                .opacity(crate::motion::send_icon_launch_opacity(p))
                                        },
                                    )
                                    .into_any_element()
                            } else {
                                icon_ink.into_any_element()
                            }
                        }),
                )
                .children(
                    (show_action_label && !(tokens.is_steel() && !busy)).then(|| {
                        Label::new(composer_submit_label(locale, busy))
                            .id("composer-submit-label")
                            .whitespace_nowrap()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tint)
                    }),
                ),
        );
        div()
            .id("composer-submit-feedback")
            .debug_selector(|| "composer-submit-hit".into())
            .on_hover(move |value, _, cx| {
                hovered.update(cx, |s, cx| {
                    let next = (*value, *value && s.1);
                    if *s != next {
                        *s = next;
                        cx.notify();
                    }
                })
            })
            .flex_none()
            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                down.update(cx, |s, cx| {
                    if !s.1 {
                        s.1 = true;
                        cx.notify()
                    }
                })
            })
            .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, cx| {
                up.update(cx, |s, cx| {
                    if s.1 {
                        s.1 = false;
                        cx.notify()
                    }
                })
            })
            .on_mouse_up_out(gpui_kit::MouseButton::Left, move |_, _, cx| {
                feedback.update(cx, |s, cx| {
                    if s.1 {
                        s.1 = false;
                        cx.notify()
                    }
                })
            })
            .child(button)
    };
    let stop = busy
        .then(|| {
            let stop_actions = actions.clone();
            super::controls::action_button(keyboard_controls, "stop")
                .when(!mist, |b| b.secondary().outline())
                .when(mist, |b| b.primary())
                .when(!mist, |b| b.icon(Icons::stop(11.0, tokens.stop_fg)))
                .when(mist, |b| {
                    b.p(px(0.))
                        .child(div().size(px(9.)).rounded(px(2.)).bg(tokens.stop_fg))
                })
                .when(tokens.is_steel(), |b| b.bg(tokens.stop_bg))
                .rounded(px(if tokens.is_steel() || mist {
                    999.
                } else {
                    ITEM_RADIUS
                }))
                .w(px(action_height))
                .h(px(action_height))
                .tooltip(t(locale, TextKey::StopTip))
                .tab_stop(true)
                .accessibility_label(t(locale, TextKey::StopTip))
                .on_click(move |_, window, cx| call(&stop_actions.stop, window, cx))
                .into_any_element()
        })
        .map(|btn| {
            if cx.reduce_motion() {
                btn
            } else {
                div()
                    .relative()
                    .flex_none()
                    .child(btn)
                    .with_animation("composer-stop-in", crate::motion::pop_in(), |el, p| {
                        el.top(px(crate::motion::slide_up(p, 4.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    })
                    .into_any_element()
            }
        });
    let steer = (busy && can_submit).then(|| {
        let steer_actions = actions.clone();
        let steer_fb = window.use_keyed_state("composer-steer-feedback", cx, |_, _| (false, false));
        let (s_over, s_press) = *steer_fb.read(cx);
        let s_tween = |id: &'static str, target: bool, w: &mut Window, cx: &mut App| {
            if cx.reduce_motion() {
                return 0.0;
            }
            gpui_kit::base::motion::transition(
                id,
                if target { 1.0_f32 } else { 0.0 },
                crate::motion::control_feedback(),
                w,
                cx,
            )
        };
        let s_over_t = s_tween("composer-steer-hover", s_over, window, cx);
        let s_press_t = s_tween("composer-steer-press", s_press, window, cx);
        let s_hovered = steer_fb.clone();
        let s_down = steer_fb.clone();
        let s_up = steer_fb.clone();
        let chord = if cfg!(target_os = "macos") {
            "⌘+Enter"
        } else {
            "Ctrl+Enter"
        };
        let steer_label = match locale {
            Locale::ZhCn => "注入本轮",
            Locale::ZhTw => "注入本輪",
            _ => "Steer",
        };
        let steer_tip = format!("{} ({chord})", t(locale, TextKey::SendSupplementTip));
        let btn = super::controls::action_button(keyboard_controls, "steer-draft")
            .debug_selector(|| "composer-steer-trigger".into())
            .small()
            .ghost()
            .outline()
            .rounded(px(PILL_RADIUS))
            .h(px(action_height))
            .min_w(px(action_height))
            .px(px(if show_action_label { 10. } else { 7. }))
            .tooltip(steer_tip.clone())
            .tab_stop(true)
            .accessibility_label(steer_tip)
            .on_click(move |_, window, cx| call(&steer_actions.steer_draft, window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .left(px(1.4 * s_over_t))
                            .top(px(-1.2 * s_over_t + 1.8 * s_press_t))
                            .child(Icons::send(12.0 - 0.8 * s_press_t, tokens.accent)),
                    )
                    .children(show_action_label.then(|| {
                        Label::new(steer_label)
                            .id("composer-steer-label")
                            .whitespace_nowrap()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.accent)
                    })),
            );
        let hit = div()
            .id("composer-steer-feedback")
            .relative()
            .flex_none()
            .on_hover(move |value, _, cx| {
                s_hovered.update(cx, |s, cx| {
                    let next = (*value, *value && s.1);
                    if *s != next {
                        *s = next;
                        cx.notify();
                    }
                })
            })
            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, cx| {
                s_down.update(cx, |s, cx| {
                    if !s.1 {
                        s.1 = true;
                        cx.notify();
                    }
                })
            })
            .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, cx| {
                s_up.update(cx, |s, cx| {
                    if s.1 {
                        s.1 = false;
                        cx.notify();
                    }
                })
            })
            .on_mouse_up_out(gpui_kit::MouseButton::Left, move |_, _, cx| {
                steer_fb.update(cx, |s, cx| {
                    if s.1 {
                        s.1 = false;
                        cx.notify();
                    }
                })
            })
            .child(btn);
        if cx.reduce_motion() {
            hit.into_any_element()
        } else {
            hit.with_animation("composer-steer-in", crate::motion::pop_in(), |el, p| {
                el.top(px(crate::motion::slide_up(p, 4.0)))
                    .opacity(crate::motion::settle_opacity(p))
            })
            .into_any_element()
        }
    });
    let right_actions = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .children(steer)
        // With nothing typed, the only useful action during a turn is stopping it.
        .children((!(mist && busy && !has_payload)).then_some(submit))
        .children(stop);

    // ── Attachment pills inside shell ────────────────────────────────────
    let attachment_strip = (!attachments.is_empty()).then(|| {
        let mut strip = div()
            .id("composer-attachment-strip")
            .px(px(12.))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .w_full();

        for (idx, path) in attachments.iter().enumerate() {
            let actions_ref = actions.clone();
            let path_owned = path.clone();
            let path_tip = SharedString::from(path.clone());
            let is_dir = path.ends_with('/') || path.ends_with('\\');
            let trimmed = path.trim_end_matches(['/', '\\']);
            let parsed = std::path::Path::new(trimmed);
            let short = if parsed.is_absolute() {
                let name = parsed
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());
                let parent = parsed
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());
                match (parent, name) {
                    (Some(p), Some(n)) => format!("{p}{}{n}", std::path::MAIN_SEPARATOR),
                    (_, Some(n)) => n,
                    _ => path.clone(),
                }
            } else {
                parsed
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| path.clone())
            };
            let path_hash = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                path.hash(&mut h);
                h.finish()
            };
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("att-pill-{idx}")))
                    .relative()
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(path_tip.clone()).build(w, cx)
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .h(px(24.0))
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .rounded(px(PILL_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border)
                    .child(if is_dir {
                        Icons::folder(11.0, tokens.accent)
                    } else {
                        Icons::file(11.0, tokens.text_secondary)
                    })
                    .child(
                        Label::new(SharedString::from(short))
                            .id(SharedString::from(format!("att-name-{idx}")))
                            .max_w(px(220.0))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        super::controls::action_button(
                            keyboard_controls,
                            SharedString::from(format!("att-remove-{idx}")),
                        )
                        .icon(Icons::close(10.0, tokens.text_muted))
                        .xsmall()
                        .ghost()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &actions_ref.remove_attachment {
                                cb(path_owned.clone(), window, cx);
                            }
                        }),
                    )
                    .with_animation(
                        crate::motion::scoped_id("att-pill-in", path_hash),
                        crate::motion::pop_in(),
                        |el, p| {
                            el.top(px(crate::motion::slide_up(p, 4.0)))
                                .opacity(crate::motion::settle_opacity(p))
                        },
                    ),
            );
        }

        strip
    });

    // ── Image attachment chip ────────────────────────────────────────────
    // Each attachment has its own preview and remove action. Never remove sibling images.
    let image_chip = (image_count > 0).then(|| {
        let mut strip = div()
            .id("composer-image-chip-row")
            .px(px(12.))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.));
        let thumb = image_preview_url.and_then(crate::views::gpui_image_from_data_url);
        for index in 0..image_count {
            let preview = actions.preview_image.clone();
            let remove = actions.remove_image.clone();
            let preview_icon = if index == 0 {
                thumb.clone().map(|img| {
                    gpui_kit::img(img)
                        .size(px(16.))
                        .rounded(px(3.))
                        .into_any_element()
                })
            } else {
                None
            }
            .unwrap_or_else(|| Icons::paperclip(12., tokens.accent).into_any_element());
            strip = strip.child(
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(1.))
                    .child(
                        super::controls::action_button(
                            keyboard_controls,
                            ("composer-preview-image", index),
                        )
                        .small()
                        .ghost()
                        .h(px(26.))
                        .px(px(5.))
                        .rounded(px(PILL_RADIUS))
                        .tooltip(SharedString::from(format!(
                            "{} {}/{} · {}",
                            t(locale, TextKey::ImagePreviewTitle),
                            index + 1,
                            image_count,
                            crate::attachments::image_size_label(image_bytes)
                        )))
                        .on_click(move |_, w, cx| {
                            if let Some(f) = &preview {
                                f(index, w, cx);
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .child(preview_icon)
                                .child(
                                    Label::new((index + 1).to_string())
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.accent),
                                ),
                        ),
                    )
                    .child(
                        super::controls::action_button(
                            keyboard_controls,
                            ("composer-remove-image", index),
                        )
                        .icon(Icons::close(11., tokens.text_muted))
                        .xsmall()
                        .ghost()
                        .tooltip(t(locale, TextKey::Delete))
                        .on_click(move |_, w, cx| {
                            if let Some(f) = &remove {
                                f(index, w, cx);
                            }
                        }),
                    )
                    .with_animation(
                        crate::motion::scoped_id("img-chip-in", index as u64),
                        crate::motion::pop_in(),
                        |el, p| {
                            el.top(px(crate::motion::slide_up(p, 4.0)))
                                .opacity(crate::motion::settle_opacity(p))
                        },
                    ),
            );
        }
        strip
    });

    // The one-line capsule only mentions context once it starts to matter.
    let context_chip =
        (show_context_pill && (!(inline || roomy) || context_ratio >= 0.5)).then(|| {
            context_inspector_trigger(
                locale,
                context_ratio,
                settings.context_usage_remaining.unwrap_or(false),
                compact_toolbar,
                context_compaction_policy,
                actions.toggle_context_inspector.clone(),
                tokens,
            )
            .keyboard_focus_ring()
        });

    // ── Main composer capsule ────────────────────────────────────────────
    let mode_color = if agent_mode == AgentMode::Agent {
        tokens.text_secondary
    } else {
        tokens.accent
    };

    let focus_t = gpui_kit::base::motion::transition(
        ("composer-capsule", "focus"),
        if focused { 1.0_f32 } else { 0.0_f32 },
        crate::motion::focus_transition(),
        window,
        cx,
    );
    let mode_chevron_t = gpui_kit::base::motion::transition(
        ("composer-mode-chevron", "open"),
        if mode_menu_open { 1.0_f32 } else { 0.0_f32 },
        crate::motion::focus_transition(),
        window,
        cx,
    );
    let perm_chevron_t = gpui_kit::base::motion::transition(
        ("composer-perm-chevron", "open"),
        if permission_menu_open {
            1.0_f32
        } else {
            0.0_f32
        },
        crate::motion::focus_transition(),
        window,
        cx,
    );
    let model_chevron_t = gpui_kit::base::motion::transition(
        ("composer-model-chevron", "open"),
        if model_menu_open { 1.0_f32 } else { 0.0_f32 },
        crate::motion::focus_transition(),
        window,
        cx,
    );

    let capsule_border = gpui_kit::base::animation::Lerp::lerp(
        &tokens.border,
        &tokens.border_focus,
        if mist { 0.18 } else { 0.58 } * focus_t,
    );

    let dropped = actions.drop_paths.clone();
    let tint = tokens.accent;
    let paste_cb = actions.paste_clipboard.clone();
    // The default mode only shows its picker on hover in the one-line form.
    let mode_on_hover = mist && agent_mode == AgentMode::Agent && !mode_menu_open;
    let mut attach_chip = Some({
        let actions_ref = actions.clone();
        super::controls::action_button(keyboard_controls, "composer-attach-files")
            .debug_selector(|| "composer-attach-trigger".into())
            .tab_stop(true)
            .small()
            .ghost()
            .w(px(control_height))
            .h(px(control_height))
            .rounded(px(if tokens.is_steel() { 9. } else { ITEM_RADIUS }))
            .when(tokens.is_steel(), |b| {
                b.bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border)
            })
            .icon(Icons::paperclip(14.0, tokens.text_secondary))
            .accessibility_label(t(locale, TextKey::AttachFilesTip))
            .tooltip(t(locale, TextKey::AttachFilesTip))
            .on_click(move |_, window, cx| call(&actions_ref.attach_files, window, cx))
    });
    let mut mode_chip = Some(
        div()
            .flex_none()
            .when(mode_on_hover, |chip| {
                chip.opacity(0.)
                    .group_hover("mist-composer", |chip| chip.opacity(1.))
            })
            .child({
                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                let show_chip_text = if mist {
                    // The default mode needs no caption; a special one does.
                    roomy || agent_mode != AgentMode::Agent
                } else {
                    split_toolbar || toolbar_width >= 500.
                };
                let show_chip_chevron = show_left_chevrons;
                let actions_ref = actions.clone();
                div()
                    .relative()
                    .flex_none()
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        super::controls::action_button(keyboard_controls, "composer-mode-picker")
                            .tab_stop(true)
                            .track_focus(&mode_picker_focus)
                            .debug_selector(|| "composer-mode-trigger".into())
                            .accessibility_label(SharedString::from(format!(
                                "{}: {}",
                                t(locale, TextKey::ModeLabel),
                                agent_mode_label(locale, agent_mode)
                            )))
                            .selected(mode_menu_open)
                            .disabled(selections_locked)
                            .bg(if mode_menu_open {
                                tokens.active
                            } else if tokens.is_steel() {
                                tokens.surface_deep
                            } else {
                                tokens.surface.opacity(0.)
                            })
                            .when(tokens.is_steel(), |b| {
                                b.border_1().border_color(tokens.border)
                            })
                            .small()
                            .ghost()
                            .h(px(control_height))
                            .px(px(pill_px))
                            .rounded(px(if tokens.is_steel() { 9. } else { ITEM_RADIUS }))
                            .tooltip(SharedString::from(format!(
                                "{}: {}",
                                t(locale, TextKey::ModeLabel),
                                agent_mode_label(locale, agent_mode)
                            )))
                            .on_click(move |_, window, cx| {
                                call(&actions_ref.toggle_mode_menu, window, cx)
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(mode_icon(agent_mode, mode_color))
                                    .children(show_chip_text.then(|| {
                                        Label::new(agent_mode_label(locale, agent_mode))
                                            .id("composer-mode-chip-label")
                                            .whitespace_nowrap()
                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                            .text_color(tokens.text_secondary)
                                    }))
                                    .children(show_chip_chevron.then(|| {
                                        Icons::chevron_down(11.0, tokens.text_muted).rotate(
                                            gpui_kit::radians(
                                                std::f32::consts::PI * mode_chevron_t,
                                            ),
                                        )
                                    })),
                            ),
                    )
                    .children(
                        mode_popover.map(|menu| popup_anchor(menu, chip_align_end, menu_lift)),
                    )
            }),
    );
    let capsule =
        div()
            .id("composer-drop-zone")
            .group("mist-composer").debug_selector(||"chat-composer-capsule".into())
            .key_context("QuenchComposer")
            .drag_over::<gpui_kit::ExternalPaths>(move |s, _, _, _| {
                s.border_color(tint).bg(tint.opacity(0.12))
            })
            .on_drop(move |paths: &gpui_kit::ExternalPaths, _, cx| {
                if let Some(cb) = &dropped {
                    cb(paths.paths().to_vec(), cx);
                    cx.stop_propagation();
                }
            })
            .flex()
            .flex_col()
            .gap(px(if mist { 0. } else { 2. }))
            .w_full()
            .pt(px(if mist { 0. } else { 10. }))
            .rounded(px(if tokens.is_steel() {
                16.0
            } else if inline && dock_header.is_none() && !joined {
                27.
            } else if mist {
                crate::theme::MIST_COMPOSER_RADIUS
            } else {
                crate::theme::COMPOSER_RADIUS
            }))
            .when(joined, |el| el.rounded_t(px(0.)).border_t_0())
            .bg(if mist { tokens.canvas } else { tokens.surface })
            .when(tokens.is_steel(), |el| el.border(px(1.5)))
            .when(!tokens.is_steel() && !joined, |el| el.border_1())
            .when(joined, |el| el.border_l_1().border_r_1().border_b_1())
            .border_color(if tokens.is_steel() && focused {
                tokens.border_focus
            } else {
                capsule_border
            })
            .when(!mist, |el| el.shadow(tokens.shadow_composer_focus(focus_t)))
            .children(dock_header)
            .when(mist && (!attachments.is_empty() || image_count > 0), |el| {
                el.child(div().h(px(10.)))
            })
            .children(attachment_strip)
            .children(image_chip)
            .child(div().debug_selector(|| "composer-command-dock".into())
                .w_full().flex()
                .when(!inline, |dock| dock.flex_col().gap(px(4.)))
                .when(mist && !inline, |dock| dock.pt(px(8.)).pb(px(4.)))
                .when(inline, |dock| dock.items_center().h(px(52.)).pl(px(5.)))
            .child(
                div().debug_selector(||"composer-text-field".into()).min_w(px(0.))
                    .when(!inline, |field| field.w_full())
                    .when(inline, |field| field.flex_1())
                    .px(px(if mist && !inline { 10. } else { composer_inset }))
                    .on_mouse_down(gpui_kit::MouseButton::Left, {
                        let actions = actions.clone();
                        move |_, window, cx| call(&actions.focus_editor, window, cx)
                    })
                    .child(
                    Textarea::new(&textarea)
                        .text_size(tokens.ui_text(crate::theme::TEXT_BODY_PX))
                        .h(px(textarea_h))
                        .appearance(false)
                        .bordered(false)
                        .when_some(paste_cb, |ta, cb| {
                            ta.on_paste(move |item, window, cx| cb(item, window, cx))
                        }),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .debug_selector(|| "composer-command-toolbar".into())
                    .when(!inline, |bar| bar.w_full())
                    .when(inline, |bar| bar.flex_none())
                    .px(px(9.)).py(px(4.))
                    .when(split_toolbar, |bar| bar.flex_col())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .min_w(px(0.0))
                            .h(px(row_height))
                            .when(split_toolbar, |bar| bar.w_full())
                            .when(!split_toolbar && !inline, |bar| bar.flex_1())
                            .children(if inline { mode_chip.take() } else { None })
                            .children(project)
                            .children(if mist && !inline { None } else { attach_chip.take() })
                            .when(voice_enabled || voice_recording || voice_transcribing, |bar| {
                                bar.child({
                                    let actions_ref = actions.clone();
                                    let mut mic_btn = super::controls::action_button(keyboard_controls, "composer-voice-mic")
                                        .debug_selector(||"composer-mic-trigger".into())
                                        .tab_stop(true)
                                        .small()
                                        .ghost()
                                        .w(px(control_height))
                                        .h(px(control_height))
                                        .rounded(px(ITEM_RADIUS))
                                        .tooltip(t(
                                            locale,
                                            if voice_recording {
                                                TextKey::VoiceRecordStopTip
                                            } else {
                                                TextKey::VoiceRecordStartTip
                                            },
                                        ))
                                        .accessibility_label(t(
                                            locale,
                                            if voice_recording {
                                                TextKey::VoiceRecordStopTip
                                            } else {
                                                TextKey::VoiceRecordStartTip
                                            },
                                        ))
                                        .on_click(move |_, window, cx| {
                                            call(&actions_ref.toggle_voice, window, cx)
                                        });
                                    if voice_transcribing {
                                        mic_btn=mic_btn.disabled(true).icon(Icons::mic(13.0,tokens.text_secondary)).tooltip(if locale==Locale::ZhCn {"正在转录…"}else{"Transcribing…"});
                                    } else if voice_recording {
                                        mic_btn = mic_btn
                                            .icon(Icons::mic_off(13.0, tokens.status_error))
                                            .bg(tokens.status_error.opacity(0.16))
                                            .border_1()
                                            .border_color(tokens.status_error.opacity(0.55));
                                    } else {
                                        mic_btn =
                                            mic_btn.icon(Icons::mic(13.0, if voice_enabled {tokens.text_secondary}else{tokens.text_muted}));
                                    }
                                    if voice_recording {
                                        div()
                                            .flex_none()
                                            .child(mic_btn)
                                            .with_animation(
                                                "composer-mic-pulse",
                                                crate::motion::pulse(),
                                                |el, p| el.opacity(p),
                                            )
                                            .into_any_element()
                                    } else {
                                        div().flex_none().child(mic_btn).into_any_element()
                                    }
                                })
                                .when(voice_recording || voice_transcribing, |bar| {
                                    let a=actions.clone();
                                    bar.child(super::controls::action_button(keyboard_controls,"composer-voice-cancel")
                                      .small().ghost().tab_stop(true).w(px(control_height)).h(px(control_height))
                                      .icon(Icons::close(13.,tokens.text_muted))
                                      .tooltip(if locale==Locale::ZhCn {"取消语音输入"}else{"Cancel voice input"})
                                      .accessibility_label(if locale==Locale::ZhCn {"取消语音输入"}else{"Cancel voice input"})
                                      .on_click(move|_,w,cx|call(&a.cancel_voice,w,cx)))
                                })
                            })
                            .children(if mist { None } else { mode_chip.take() })
                            .child({
                                let actions_ref = actions.clone();
                                let (label, tooltip) = permission_chip_copy(locale, agent_mode, permission_mode);
                                div().relative().flex_none()
                                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .child(super::controls::action_button(keyboard_controls, "composer-permission-picker")
                                        .tab_stop(true).track_focus(&permission_picker_focus).debug_selector(||"composer-permission-trigger".into())
                                        .accessibility_label(SharedString::from(format!("{}: {label}", t(locale, TextKey::PermissionLabel))))
                                        .small().ghost().h(px(control_height)).px(px(if compact_toolbar { 5. } else { 7. }))
                                        .rounded(px(if tokens.is_steel() { 9. } else { ITEM_RADIUS })).disabled(permission_locked)
                                        .selected(permission_menu_open)
                                        .bg(if permission_menu_open {
                                            tokens.active
                                        } else if tokens.is_steel() {
                                            tokens.surface_deep
                                        } else {
                                            tokens.surface.opacity(0.)
                                        })
                                        .when(tokens.is_steel(), |b| b.border_1().border_color(tokens.border))
                                        .tooltip(tooltip)
                                        .on_click(move |_, window, cx| call(&actions_ref.toggle_permission_menu, window, cx))
                                        .child(div().flex().items_center().gap(px(if compact_toolbar { 4. } else { 6. }))
                                            .children((!mist).then(|| permission_icon(effective_perm, tokens.text_secondary)))
                                            .children((content_width >= 272.).then(|| {
                                                Label::new(label).id("composer-perm-chip-label").max_w(px(76.))
                                                    .whitespace_nowrap().overflow_hidden().text_ellipsis().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary)
                                            }))
                                            .children((!permission_locked && show_left_chevrons).then(|| {
                                                Icons::chevron_down(10., tokens.text_muted)
                                                    .rotate(gpui_kit::radians(std::f32::consts::PI * perm_chevron_t))
                                            }))),
                                    )
                                    .children(permission_popover.map(|menu| popup_anchor(menu, chip_align_end, menu_lift)))
                            })
                            .children(mode_chip.take())
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .h(px(row_height))
                            .when(split_toolbar, |bar| bar.w_full())
                            .children(attach_chip.take())
                            .children(context_chip)
                            .child({
                                let actions_ref = actions.clone();
                                let label = thinking_level_label(locale, thinking_level);
                                let tip = if needs_model_setup {
                                    SharedString::from(configure_model)
                                } else {
                                    SharedString::from(format!("{model_name} · {}: {label}", t(locale, TextKey::CapabilityReasoning)))
                                };
                                div().relative().min_w(px(0.))
                                    // Keep the model label a chip, not a full-width faux text field.
                                    .when(split_toolbar, |el| el.flex_1().flex().flex_col().items_start())
                                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .child(super::controls::action_button(keyboard_controls, "composer-model-picker")
                                        .tab_stop(true).track_focus(&model_picker_focus).debug_selector(||"composer-model-trigger".into())
                                        .small().ghost().h(px(control_height)).px(px(if compact_toolbar { 4. } else { 8. }))
                                        .rounded(px(ITEM_RADIUS)).disabled(model_selection_locked && (!needs_model_setup || busy)).selected(model_menu_open)
                                        .bg(if model_menu_open {
                                            tokens.active
                                        } else if tokens.is_steel() {
                                            tokens.surface_deep
                                        } else if mist {
                                            tokens.canvas
                                        } else {
                                            tokens.surface
                                        })
                                        .when(!mist || needs_model_setup, |b| b.border_1())
                                        .border_color(if needs_model_setup {
                                            tokens.accent.opacity(0.32)
                                        } else if tokens.is_steel() {
                                            tokens.border
                                        } else {
                                            tokens.border_subtle
                                        })
                                        .when(split_toolbar, |el| el.max_w_full())
                                        .accessibility_label(tip.clone()).tooltip(tip)
                                        .on_click(move |_, window, cx| {
                                            let action = if needs_model_setup { &actions_ref.open_settings } else { &actions_ref.toggle_model_menu };
                                            call(action, window, cx);
                                        })
                                        .child(div().flex().items_center().gap(px(5.))
                                            .children((needs_model_setup || !mist).then(|| if needs_model_setup { Icons::plus(13., tokens.accent) } else { Icons::bot(14., tokens.text_secondary) }))
                                            .child(div().max_w(px(model_label_width)).overflow_hidden()
                                                .child(Label::new(SharedString::from(if needs_model_setup { configure_model } else if compact_toolbar && display_model_name == model_name { compact_model_name(model_name) } else { display_model_name }))
                                                    .id("composer-model-label").whitespace_nowrap().text_ellipsis()
                                                    .text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(if needs_model_setup { tokens.accent } else if mist { tokens.text_secondary } else { tokens.text_primary })))
                                            .children((!needs_model_setup && show_model_badge && levels.contains(&thinking_level) && thinking_level != ThinkingLevel::Off).then(|| {
                                                if tokens.is_steel() {
                                                    div().flex_none().child(
                                                        Label::new(SharedString::from(format!("· {label}")))
                                                            .id("composer-model-reasoning-badge")
                                                            .max_w(px(52.))
                                                            .whitespace_nowrap()
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                                            .text_color(tokens.text_muted),
                                                    )
                                                } else {
                                                    div().flex_none().px(px(5.)).py(px(2.)).rounded(px(4.))
                                                        .bg(tokens.accent.opacity(0.12))
                                                        .child(Label::new(label).id("composer-model-reasoning-badge").max_w(px(40.))
                                                            .whitespace_nowrap().overflow_hidden().text_ellipsis().text_size(tokens.ui_text(TEXT_MICRO_PX)).text_color(tokens.accent))
                                                }
                                            }))
                                            .children((!needs_model_setup && !mist).then(|| {
                                                Icons::chevron_down(12., tokens.text_muted)
                                                    .rotate(gpui_kit::radians(std::f32::consts::PI * model_chevron_t))
                                            }))),
                                    )
                                    .children(model_popover.map(|menu| popup_anchor(menu, true, menu_lift)))
                            })
                            .child(
                                div()
                                    .id("send-interaction")
                                    .flex_none()
                                    .active(|s| s.opacity(0.75))
                                    .child(right_actions),
                            ),
                    ),
            ));

    let floating_popover = slash_popover.or(mention_popover);
    let footer_height = composer_footer_height(f32::from(tokens.ui_text(TEXT_MICRO_PX)));

    super::composer_lane(tokens)
        .relative()
        .flex_none()
        .pt(px(if joined { 0. } else { 6. }))
        .pb(px(if roomy {
            2.
        } else {
            footer_height + if mist { 4. } else { 2. }
        }))
        .child(
            super::composer_column(tokens)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .children(retrying.map(|notice| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(12.0))
                                .py(px(4.0))
                                .rounded(px(PILL_RADIUS))
                                .bg(tokens.surface)
                                .border_1()
                                .border_color(tokens.status_approval.opacity(0.5))
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .child(Icons::refresh(12.0, tokens.status_approval))
                                        .with_animation(
                                            "composer-retrying-pulse",
                                            crate::motion::pulse(),
                                            |el, p| el.opacity(p),
                                        ),
                                )
                                .child(
                                    Label::new(SharedString::from(notice))
                                        .id("composer-retrying-label")
                                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                        .text_color(tokens.text_secondary),
                                )
                                .with_animation(
                                    "composer-retrying-in",
                                    crate::motion::pop_in(),
                                    |el, p| {
                                        el.top(px(crate::motion::slide_up(p, 4.0)))
                                            .opacity(crate::motion::settle_opacity(p))
                                    },
                                ),
                        )
                }))
                .children(queued_strip)
                .children(floating_popover.map(|menu| {
                    div().relative().w_full().h(px(0.0)).child(
                        gpui_kit::deferred(
                            div()
                                .absolute()
                                .bottom(px(8.0))
                                .left_0()
                                .right_0()
                                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .child(menu),
                        )
                        .with_priority(2),
                    )
                }))
                .child(capsule),
        )
}

fn popover_height(height: f32) -> f32 {
    (height - 230.).clamp(88., 420.)
}

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "composer_session_tests.rs"]
mod session_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_off_is_distinct_from_the_window_close_accessibility_label() {
        assert_eq!(
            thinking_level_accessibility(Locale::ZhCn, ThinkingLevel::Off).as_str(),
            "深度推理: 关闭"
        );
        assert_eq!(
            thinking_level_accessibility(Locale::ZhCn, ThinkingLevel::Max).as_str(),
            "深度推理: 最高"
        );
    }

    #[test]
    fn model_choices_search_group_and_preserve_distinct_provider_ids() {
        let settings: AppSettings = serde_json::from_value(serde_json::json!({
            "active_profile_id": "local",
            "profiles": [
                {"id":"local","name":"Lab local","model":"private-custom","api_base":"http://localhost/v1","api_key":"","available_models":["private-custom","o4-mini"]},
                {"id":"other","name":"Lab other","model":"private-custom","api_base":"http://localhost/v1","api_key":""}
            ]
        })).unwrap();
        assert_eq!(composer_model_choices(&settings, "").len(), 3);
        let found = composer_model_choices(&settings, "OTHER private");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].profile_id, "other");
        assert!(!found[0].selected);
        assert!(composer_model_choices(&settings, "no match").is_empty());
    }

    #[test]
    fn configured_model_source_keeps_a_rail_at_normal_and_compact_sizes() {
        for viewport in [800., 1160.] {
            assert_eq!(
                super::composer_model_picker_layout(viewport, true),
                (true, 464.)
            );
        }
        assert_eq!(
            super::composer_model_picker_layout(800., false),
            (false, 340.)
        );
        assert_eq!(
            super::composer_model_picker_layout(360., true),
            (true, 336.)
        );
        assert_eq!(
            super::composer_model_picker_layout(340., true),
            (false, 316.)
        );
    }

    #[test]
    fn reasoning_menu_ignores_removed_service_capability_flags() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "active_profile_id": "p",
            "profiles": [{"id":"p","name":"Fixture","model":"gpt-4o","api_base":"http://localhost/v1","api_key":"","supports_reasoning":true}]
        })).unwrap();
        assert_eq!(composer_thinking_levels(&settings), &[ThinkingLevel::Off]);
        settings.profiles[0].model = "o4-mini".into();
        assert_eq!(
            composer_thinking_levels(&settings),
            &super::LEGACY_THINKING_LEVELS
        );
        // A private alias with a familiar prefix is not that model.
        settings.profiles[0].model = "gpt-4o-unlisted-local-alias".into();
        assert_eq!(
            composer_thinking_levels(&settings),
            &super::LEGACY_THINKING_LEVELS
        );
        assert_eq!(settings.thinking_level, ThinkingLevel::Off);
        settings.profiles.clear();
        assert!(composer_thinking_levels(&settings).is_empty());
    }

    #[test]
    fn advertised_tiers_override_catalog_and_do_not_leak_between_models() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "active_profile_id": "p",
            "profiles": [{"id":"p","name":"Fixture","model":"gpt-4o","api_base":"http://localhost/v1","api_key":""}],
            "provider_model_metadata": {"p": {
                "gpt-4o": {"supports_reasoning":true,"reasoning_levels":["high","low"]},
                "another": {"supports_reasoning":false}
            }}
        })).unwrap();
        assert_eq!(
            composer_thinking_levels(&settings),
            [ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High]
        );
        settings.profiles[0].model = "another".into();
        assert_eq!(composer_thinking_levels(&settings), [ThinkingLevel::Off]);
        settings.profiles[0].model = "unknown-custom".into();
        assert_eq!(
            composer_thinking_levels(&settings),
            super::LEGACY_THINKING_LEVELS
        );
    }

    #[test]
    fn extended_choices_follow_the_exact_model() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "active_profile_id": "p",
            "profiles": [{"id":"p","name":"Fixture","model":"deepseek-flash","api_base":"http://localhost/v1","api_key":""}],
            "provider_model_metadata": {"p": {
                "deepseek-flash": {"supports_reasoning":true,"reasoning_levels":["minimal","xhigh","max"]},
                "deepseek-flash-alias": {"supports_reasoning":true}
            }}
        })).unwrap();
        assert_eq!(
            composer_thinking_levels(&settings),
            [
                ThinkingLevel::Off,
                ThinkingLevel::Minimal,
                ThinkingLevel::XHigh,
                ThinkingLevel::Max,
            ]
        );
        settings.profiles[0].model = "deepseek-flash-alias".into();
        assert_eq!(
            composer_thinking_levels(&settings),
            super::LEGACY_THINKING_LEVELS
        );
    }

    #[test]
    fn menus_fit_a_short_window() {
        assert_eq!(popover_height(440.), 210.);
        assert_eq!(popover_height(560.), 330.);
        assert_eq!(popover_height(900.), 420.);
    }

    #[test]
    fn payload_gate_covers_whitespace_files_and_images() {
        assert!(!has_composer_payload("  \n", &[], 0));
        assert!(has_composer_payload("text", &[], 0));
        assert!(has_composer_payload("", &["notes.md".into()], 0));
        assert!(has_composer_payload("", &[], 1));
    }

    #[test]
    fn send_requires_both_a_model_and_a_ready_session() {
        assert!(submit_destination_ready(false, false));
        assert!(!submit_destination_ready(true, false));
        assert!(!submit_destination_ready(false, true));
        assert!(!submit_destination_ready(true, true));
    }

    #[test]
    fn fixed_footer_gutter_scales_for_large_type() {
        assert_eq!(composer_footer_height(10.), COMPOSER_BOTTOM_MARGIN);
        assert!(composer_footer_height(17.) >= 23.);
    }

    #[test]
    fn queue_keeps_transcript_space_on_small_and_large_windows() {
        assert_eq!(queue_rows_max_height(220.0), 64.0);
        assert_eq!(queue_rows_max_height(400.0), 88.0);
        assert_eq!(queue_rows_max_height(1080.0), 152.0);
    }

    #[test]
    fn plain_enter_sends_trimmed_text() {
        assert_eq!(
            enter_intent("  hello world \n", false, false),
            ComposerIntent::Send("hello world".to_string())
        );
    }

    #[test]
    fn disabled_enter_to_send_preserves_newline_and_accepts_platform_submit_chord() {
        assert!(!enter_sends(false, false, false));
        assert!(enter_sends(false, true, false));
        assert!(!enter_sends(false, true, true));
        assert!(enter_sends(true, false, false));
        assert!(!enter_sends(true, true, false));
    }

    #[test]
    fn shift_enter_keeps_the_newline() {
        assert_eq!(enter_intent("hello", true, false), ComposerIntent::None);
    }

    #[test]
    fn blank_input_is_not_sent() {
        assert_eq!(enter_intent("   \n\t ", false, false), ComposerIntent::None);
        assert_eq!(enter_intent("", false, false), ComposerIntent::None);
    }

    #[test]
    fn ime_composition_blocks_enter_send() {
        assert_eq!(enter_intent("ni hao", false, true), ComposerIntent::None);
        assert_eq!(enter_intent("你好", false, true), ComposerIntent::None);
        assert_eq!(
            enter_intent("你好", false, false),
            ComposerIntent::Send("你好".to_string())
        );
    }

    #[test]
    fn primary_button_switches_to_stop_while_busy() {
        assert_eq!(primary_label(true), "Stop");
        assert_eq!(primary_label(false), "Send");
    }

    #[test]
    fn one_line_editor_is_42px_and_grows_within_180px() {
        assert_eq!(dynamic_textarea_height(""), 42.0);
        assert_eq!(dynamic_textarea_height("one line"), 42.0);
        assert!(dynamic_textarea_height("a\nb\nc\nd\ne") > 44.0);
        assert_eq!(dynamic_textarea_height(&"line\n".repeat(20)), 180.0);
    }

    #[test]
    fn retry_bar_is_only_rendered_while_a_retry_is_pending() {
        let active: Option<String> = Some("retry 2/4 in 1500ms — rate limited".to_string());
        assert!(
            active
                .as_deref()
                .is_some_and(|text| text.contains("retry 2/4"))
        );
        let cleared: Option<String> = None;
        assert!(cleared.is_none());
    }

    #[test]
    fn mode_and_permission_labels_localize_across_languages() {
        assert_eq!(agent_mode_label(Locale::En, AgentMode::Plan), "Plan");
        assert_eq!(agent_mode_label(Locale::ZhCn, AgentMode::Plan), "规划");
        assert_eq!(agent_mode_label(Locale::ZhCn, AgentMode::Agent), "智能体");
        assert_eq!(
            permission_mode_label(Locale::ZhCn, PermissionMode::Ask),
            "每次询问"
        );
        assert_eq!(
            permission_mode_label(Locale::ZhCn, PermissionMode::AcceptEdits),
            "允许编辑"
        );
    }

    #[test]
    fn permission_chip_respects_saved_web_policy_and_mode_limits() {
        for locale in crate::i18n::ALL_LOCALES {
            for policy in [
                PermissionMode::Ask,
                PermissionMode::AcceptEdits,
                PermissionMode::Auto,
            ] {
                let saved_label = permission_mode_label(locale, policy);
                let (label, help) = permission_chip_copy(locale, AgentMode::Agent, policy);
                assert_eq!(label, saved_label);
                assert_eq!(help.as_str(), t(locale, permission_description(policy)));
                let (goal, help) = permission_chip_copy(locale, AgentMode::Goal, policy);
                assert_ne!(goal, permission_mode_label(locale, PermissionMode::Auto));
                assert_eq!(help.as_str(), t(locale, TextKey::PermLockedInGoal));
                let (plan, help) = permission_chip_copy(locale, AgentMode::Plan, policy);
                assert_eq!(plan, saved_label);
                assert_eq!(help.as_str(), t(locale, TextKey::PermPlanReadOnly));
            }
        }
    }

    #[test]
    fn compact_toolbar_keeps_a_recognizable_model_name() {
        assert_eq!(
            compact_model_name("group/fast-deepseek-flash"),
            "fast-deepseek-flash"
        );
        // No provider prefix: the id is already the shortest useful form.
        assert_eq!(compact_model_name("gpt-4o"), "gpt-4o");
        // Degenerate inputs must not panic or yield an empty label.
        assert_eq!(compact_model_name("group/"), "group/");
        assert_eq!(compact_model_name(""), "");
    }

    #[test]
    fn narrow_composer_keeps_model_labels_legible_after_removing_workspace_picker() {
        assert_eq!(composer_model_label_max_width(820.0, false), 210.0);
        assert_eq!(composer_model_label_max_width(520.0, true), 128.0);
        assert_eq!(composer_model_label_max_width(400.0, true), 72.0);
    }

    #[test]
    fn submit_hint_matches_preference_and_action() {
        assert_eq!(
            &*composer_submit_hint(Locale::En, false, true),
            "Send message (Enter)"
        );
        let hint = composer_submit_hint(Locale::ZhCn, true, false);
        assert!(hint.contains(if cfg!(target_os = "macos") {
            "⌘+Enter"
        } else {
            "Ctrl+Enter"
        }));
        assert!(hint.contains(if cfg!(target_os = "macos") {
            "⌘+Shift+Enter"
        } else {
            "Ctrl+Shift+Enter"
        }));
        assert_eq!(composer_submit_label(Locale::ZhCn, true), "排队");
        assert_eq!(composer_submit_label(Locale::En, false), "Send");
    }

    #[test]
    fn queue_and_supplement_chords_are_disjoint() {
        let mk = |ctrl: bool, shift: bool| gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control: ctrl,
                shift,
                ..Default::default()
            },
            key: "enter".into(),
            key_char: None,
        };
        assert!(is_supplement_chord(&mk(true, false)));
        assert!(!is_queue_chord(&mk(true, false)));
        assert!(is_queue_chord(&mk(true, true)));
        assert!(!is_supplement_chord(&mk(true, true)));
    }
}
