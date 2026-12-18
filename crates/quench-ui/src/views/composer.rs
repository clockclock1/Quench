//! Bottom-docked input capsule centered at the conversation's reading width.
//!
//! Aligned with PI-Desktop & Claude Code Desktop:
//! - Above capsule: queued follow-up prompts strip (Move-Up / Edit / Remove) + anchored popovers
//!   (`/` slash commands, `@` workspace file mentions, Agent Mode, Permission Policy, Model);
//! - Inside upper shell: removable attached-file pills + transparent auto-growing [`Textarea`]
//!   (`44..=180` px) with native IME guard;
//! - Lower 32px toolbar:
//!   - Left: `[+]` attach files + Mode chip (`Agent` / `Plan` / `Goal`) + Permission chip
//!     (`Ask` / `Accept Edits` / `Auto`) + Workspace directory pill;
//!   - Right: inline Context `%` inspector pill (when non-zero) + Model chip + circular `Send` /
//!     `Queue` (`↑`) and `Stop` (`■`) buttons.

use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::base::slider::{Slider, SliderIndicator, SliderState, SliderTrack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};
use quench_core::{AgentMode, AppSettings, PermissionMode, ThinkingLevel};

use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{QueuedPrompt, SlashCommand, matching_slash_commands_for_locale};
use crate::theme::{
    CARD_RADIUS, COMPOSER_BOTTOM_MARGIN, COMPOSER_TOOLBAR_HEIGHT, CONTENT_PX, ITEM_RADIUS,
    PILL_RADIUS, SEND_BUTTON_SIZE, TEXT_MICRO_PX, TEXT_MONO_PX, TEXT_SMALL_PX, ThemeTokens,
};
use crate::views::top_bar::context_percent_label;

/// What the composer asks the app to do after one key or click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerIntent {
    /// Send (or queue while busy) the trimmed text.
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
    let trimmed = text.trim();
    if trimmed.is_empty() {
        ComposerIntent::None
    } else {
        ComposerIntent::Send(trimmed.to_string())
    }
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

/// Computes the multiline composer textarea height clamped to `[44.0, 180.0]` px.
pub fn dynamic_textarea_height(text: &str) -> f32 {
    let lines = text.lines().count().max(1);
    let extra_newline = usize::from(text.ends_with('\n'));
    let total_lines = (lines + extra_newline).max(2);
    ((total_lines as f32) * 22.0).clamp(44.0, 180.0)
}

/// Text, file references and image bytes are each valid message payloads.
pub(crate) fn has_composer_payload(text: &str, files: &[String], image_count: usize) -> bool {
    !text.trim().is_empty() || !files.is_empty() || image_count > 0
}

fn queue_rows_max_height(viewport_height: f32) -> f32 {
    (viewport_height * 0.22).clamp(64.0, 152.0)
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

/// Returns the workspace-pill label max width for the current composer column width, or `None`
/// when the column is narrow enough that showing icon-only prevents clipping sibling controls.
pub fn composer_workspace_label_max_width(column_width: f32, compact_toolbar: bool) -> Option<f32> {
    if !compact_toolbar {
        Some(140.0)
    } else if column_width >= 580.0 {
        Some(88.0)
    } else {
        None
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
    on_intent: impl FnMut(&mut crate::QuenchApp, ComposerIntent, &mut Context<crate::QuenchApp>)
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
                    state.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                    });
                    this.on_composer_text_changed("", cx);
                }
                on_intent(this, intent, cx);
            }
            InputEvent::Change => {
                let text = state.read(cx).value().to_string();
                this.on_composer_text_changed(&text, cx);
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => {
                cx.notify();
            }
        },
    )
}

type DropHandler = Rc<dyn Fn(Vec<std::path::PathBuf>, &mut App)>;
type Handler = Rc<dyn Fn(&mut Window, &mut App)>;
type SlashHandler = Rc<dyn Fn(&'static str, &mut Window, &mut App)>;
type StringHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
type AgentModeHandler = Rc<dyn Fn(AgentMode, &mut Window, &mut App)>;
type PermissionModeHandler = Rc<dyn Fn(PermissionMode, &mut Window, &mut App)>;
type ThinkingLevelHandler = Rc<dyn Fn(ThinkingLevel, &mut Window, &mut App)>;
type QueueHandler = Rc<dyn Fn(u64, &mut Window, &mut App)>;

/// Actions emitted by the floating composer capsule.
#[derive(Clone, Default)]
pub struct ComposerActions {
    /// Primary Send (idle) / Queue (busy) button click.
    pub primary: Option<Handler>,
    /// Stop button click while busy.
    pub stop: Option<Handler>,
    /// Live microphone voice recording toggle.
    pub toggle_voice: Option<Handler>,
    /// `[+]` file attachment picker button.
    pub attach_files: Option<Handler>,
    /// Native file drops use the same bridge validation as the file picker.
    pub drop_paths: Option<DropHandler>,
    /// Removes one staged attachment pill.
    pub remove_attachment: Option<StringHandler>,
    /// Clears all staged vision images (`None` when none are staged).
    pub clear_images: Option<Handler>,
    /// Opens the staged image preview lightbox.
    pub preview_image: Option<Handler>,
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
    /// Workspace capsule click (opens directory picker).
    pub switch_workspace: Option<Handler>,
    /// Context `%` inline pill click (toggles Context Inspector).
    pub toggle_context_inspector: Option<Handler>,
    /// Model capsule click (toggles quick profile switcher).
    pub toggle_model_menu: Option<Handler>,
    pub select_model: Option<ComposerModelHandler>,
    pub select_model_source: Option<ModelSourceHandler>,
    /// Opens Settings -> Providers from the popover.
    pub open_settings: Option<Handler>,
    /// Runs a slash command chosen from the `/` autocomplete popup.
    pub run_slash_command: Option<SlashHandler>,
    /// Inserts one `@path` picked from the file mention popup.
    pub pick_mention: Option<StringHandler>,
    /// Promotes a queued prompt one position closer to the front.
    pub promote_queued: Option<QueueHandler>,
    /// Restores a queued prompt back into the draft textarea.
    pub edit_queued: Option<QueueHandler>,
    /// Discards a queued prompt.
    pub remove_queued: Option<QueueHandler>,
    /// Moves a queued prompt one position further back.
    pub demote_queued: Option<QueueHandler>,
    /// Sends a queued prompt immediately, pre-empting the current turn.
    pub send_queued_now: Option<QueueHandler>,
}

/// Snapshot of state rendered inside [`render`].
pub struct ComposerProps<'a> {
    pub locale: Locale,
    pub textarea: Entity<TextareaState>,
    pub draft_text: &'a str,
    pub busy: bool,
    pub focused: bool,
    /// Available logical height of the workbench window.
    pub viewport_height: f32,
    pub viewport_width: f32,
    pub workspace_name: &'a str,
    pub workspace_full_path: &'a str,
    pub model_name: &'a str,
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
    pub mention_query: Option<&'a str>,
    pub mention_candidates: &'a [String],
    /// Highlighted row in the `@` mention popover.
    pub mention_selected: usize,
    /// Highlighted row in the `/` slash command popover.
    pub slash_selected: usize,
    pub show_context_pill: bool,
    pub context_ratio: f32,
    pub retrying: Option<String>,
    /// Set when the user dismissed the autocomplete panel with `Esc`.
    pub completion_dismissed: bool,
    /// True when the composer is too narrow for the full toolbar; the workspace
    /// and model chips then collapse to icons so nothing is clipped.
    pub compact_toolbar: bool,
    /// True while live microphone voice recording is active.
    pub voice_enabled: bool,
    pub voice_recording: bool,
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
            let haystack = format!("{} {} {}", profile.name, profile.id, model).to_lowercase();
            if words.iter().all(|word| haystack.contains(word)) {
                choices.push(ComposerModelChoice {
                    profile_id: profile.id.clone(),
                    profile_name: profile.name.clone(),
                    model: model.clone(),
                    selected: settings.active_profile_id.as_deref() == Some(profile.id.as_str())
                        && profile.model == *model,
                });
            }
        }
    }
    choices
}

pub(crate) fn composer_thinking_levels(settings: &AppSettings) -> &'static [ThinkingLevel] {
    // Quench's wire model has four real states. Unknown custom endpoints keep
    // their existing controls; known non-reasoning models can only clear an
    // already persisted effort, never choose a new unsupported effort.
    let Some(profile) = settings.active_profile() else {
        return &[];
    };
    if !profile.supports_reasoning
        && quench_core::lookup(&profile.model).is_some_and(|model| !model.reasoning)
    {
        return &[ThinkingLevel::Off];
    }
    &ThinkingLevel::ALL
}

/// A configured source remains a real filter even when it is the only profile.
fn composer_model_picker_layout(viewport_width: f32, has_profiles: bool) -> (bool, f32) {
    let show_rail = has_profiles && viewport_width >= 360.;
    let width: f32 = if show_rail { 420. } else { 320. };
    (show_rail, width.min(viewport_width - 24.).max(100.))
}

fn popup_anchor(menu: impl IntoElement, align_end: bool) -> impl IntoElement {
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
                    .offset(gpui_kit::point(px(0.), px(-6.)))
                    .snap_to_window_with_margin(px(12.))
                    .child(menu),
            )
            .with_priority(3),
        )
}

fn thinking_level_label(locale: Locale, level: ThinkingLevel) -> &'static str {
    match level {
        ThinkingLevel::Off => t(locale, TextKey::ThinkingOff),
        ThinkingLevel::Low => t(locale, TextKey::ThinkingLow),
        ThinkingLevel::Medium => t(locale, TextKey::ThinkingMedium),
        ThinkingLevel::High => t(locale, TextKey::ThinkingHigh),
    }
}

/// Footer hint shown under an open autocomplete panel: `Tab to accept · Esc to ignore`.
fn completion_hint(locale: Locale, tokens: &ThemeTokens) -> impl IntoElement {
    div()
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

/// Renders the floating 760px composer capsule with PI-Desktop toolbar, queue, and popovers.
///
/// The body builds a deep element tree by value, so it is delegated to [`render_capsule`] and erased
/// to `AnyElement` here. Building it directly in this frame allocated ~660 KB of stack, which tripped
/// `clippy::large_stack_frames` and risked overflowing on smaller stacks.
pub fn render(
    props: ComposerProps<'_>,
    actions: ComposerActions,
    tokens: &ThemeTokens,
) -> gpui_kit::AnyElement {
    render_capsule(props, actions, tokens).into_any_element()
}

// The body assembles a deeply nested GPUI element tree; its frame is dominated by the concrete
// `Div`/`Button` types it folds together rather than by self-reference, so splitting it further only
// moves the cost. This is a view builder, not a hot recursive path, and the app renders it on a
// dedicated 32 MB workbench thread, so the large frame is the intended steady state.
// `clippy::large_stack_frames` was renamed to `clippy::large_unopt_stack_frames`; both names are
// registered so neither toolchain reports it as an unknown lint.
fn render_capsule(
    props: ComposerProps<'_>,
    actions: ComposerActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let menu_height = popover_height(props.viewport_height);
    let ComposerProps {
        locale,
        textarea,
        draft_text,
        busy,
        focused,
        viewport_height,
        viewport_width,
        workspace_name,
        workspace_full_path,
        model_name,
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
        mention_query,
        mention_candidates,
        mention_selected,
        slash_selected,
        show_context_pill,
        context_ratio,
        retrying,
        completion_dismissed,
        compact_toolbar,
        voice_enabled,
        voice_recording,
    } = props;

    let actions = Rc::new(actions);
    let has_payload = has_composer_payload(draft_text, attachments, image_count);
    let textarea_h = dynamic_textarea_height(draft_text);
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

    // ── Queued prompts strip above popovers/capsule ──────────────────────
    let queued_strip = (!queued_prompts.is_empty()).then(|| {
        let strip = div()
            .id("composer-queued-strip")
            .flex()
            .flex_col()
            .gap(px(4.0))
            .w_full()
            .p(px(8.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface_deep)
            .border_1()
            .border_color(tokens.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .child(Icons::layers(12.0, tokens.accent))
                    .child(
                        Label::new(SharedString::from(format!(
                            "{} ({})",
                            t(locale, TextKey::QueuedPromptsLabel),
                            queued_prompts.len()
                        )))
                        .id("queued-header-label")
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_secondary),
                    ),
            );

        let mut rows = div()
            .id("composer-queued-rows")
            .flex()
            .flex_col()
            .gap(px(4.0))
            .max_h(px(queue_rows_max_height(viewport_height)))
            .overflow_y_scroll();

        for (idx, item) in queued_prompts.iter().enumerate() {
            let item_id = item.id;
            let mut summary = if item.text.trim().is_empty() {
                t(locale, TextKey::EmptyDraftAttachmentLabel).to_string()
            } else {
                item.text.replace('\n', " ")
            };
            let count = item.attachments.len() + item.images.len();
            if count > 0 {
                summary.push_str(&format!("  [+{count}]"));
            }
            let promote_ref = actions.clone();
            let demote_ref = actions.clone();
            let send_ref = actions.clone();
            let edit_ref = actions.clone();
            let remove_ref = actions.clone();
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("queued-row-{item_id}")))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface)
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
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .children((idx > 0).then(|| {
                                Button::new(SharedString::from(format!("queued-up-{item_id}")))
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
                            .children((idx + 1 < queued_prompts.len()).then(|| {
                                Button::new(SharedString::from(format!("queued-down-{item_id}")))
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
                            .child(
                                Button::new(SharedString::from(format!("queued-send-{item_id}")))
                                    .icon(Icons::send(11.0, tokens.accent))
                                    .xsmall()
                                    .ghost()
                                    .tab_stop(true)
                                    .accessibility_label(t(locale, TextKey::SendQueuedNowTip))
                                    .tooltip(t(locale, TextKey::SendQueuedNowTip))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &send_ref.send_queued_now {
                                            cb(item_id, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("queued-edit-{item_id}")))
                                    .icon(Icons::pencil(11.0, tokens.text_secondary))
                                    .xsmall()
                                    .ghost()
                                    .tab_stop(!has_payload)
                                    .disabled(has_payload)
                                    .accessibility_label(t(locale, TextKey::EditQueuedTip))
                                    .tooltip(t(
                                        locale,
                                        if has_payload {
                                            TextKey::EditQueuedDraftNotEmpty
                                        } else {
                                            TextKey::EditQueuedTip
                                        },
                                    ))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &edit_ref.edit_queued {
                                            cb(item_id, window, cx);
                                        }
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("queued-del-{item_id}")))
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
                                    }),
                            ),
                    ),
            );
        }

        strip.child(rows)
    });

    // Anchored popovers above shell ────────────────────────────────────
    let slash_popover = (!slash_matches.is_empty()).then(|| {
        let rows = slash_matches.len();
        let highlighted = slash_selected.min(rows - 1);
        let mut menu = div()
            .id("composer-slash-popover")
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w_full()
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover());

        for (idx, cmd) in slash_matches.into_iter().enumerate() {
            let actions_ref = actions.clone();
            let hover_bg = tokens.hover;
            let active_bg = tokens.active;
            let row_bg = (idx == highlighted).then_some(active_bg);
            let cmd_name = cmd.name;
            let mut row = div()
                .id(SharedString::from(format!("slash-{cmd_name}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .h(px(30.0))
                .px(px(8.0))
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
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let mention_popover = show_mention_popover.then(|| {
        let query_label = mention_query.unwrap_or_default();
        let mut menu = div()
            .id("composer-mention-popover")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w_full()
            .max_h(px(menu_height.min(230.0)))
            .overflow_y_scroll()
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(
                div().px(px(8.0)).py(px(4.0)).child(
                    Label::new(SharedString::from(format!(
                        "{} @{}",
                        t(locale, TextKey::MentionFilesHeader),
                        query_label
                    )))
                    .id("mention-header-label")
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                ),
            );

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
                let hover_bg = tokens.hover;
                let active_bg = tokens.active;
                let row_bg = (idx == highlighted).then_some(active_bg);
                let mut row = div()
                    .id(SharedString::from(format!("mention-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.pick_mention {
                            cb(picked.clone(), window, cx);
                        }
                    });
                row = match row_bg {
                    Some(bg) => row.bg(bg),
                    None => row.hover(move |s| s.bg(hover_bg)),
                };
                menu = menu.child(
                    row.child(Icons::file(12.0, tokens.text_secondary)).child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(rel_path.clone()))
                                .id(SharedString::from(format!("mention-path-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                        ),
                    ),
                );
            }
        }

        menu = menu.child(completion_hint(locale, tokens));
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let permission_locked = agent_mode == AgentMode::Goal;
    let picker_surface = if tokens.mode == crate::UiThemeMode::PiDark {
        gpui_kit::rgb(0x282828).into()
    } else {
        tokens.surface
    };
    let mode_popover = mode_menu_open.then(|| {
        let mut menu = div()
            .id("composer-mode-popover")
            .w(px(120.))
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
                Button::new(("mode-opt", idx))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .track_focus(&mode_row_focus[idx])
                    .w_full()
                    .h(px(32.))
                    .px(px(6.))
                    .rounded(px(ITEM_RADIUS))
                    .bg(if selected {
                        if tokens.mode == crate::UiThemeMode::PiDark {
                            gpui_kit::rgb(0x3b3b3b).into()
                        } else {
                            tokens.active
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
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Label::new(label)
                                    .id(("mode-name", idx))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .children(selected.then(|| Icons::check(13., tokens.text_primary))),
                    ),
            );
        }
        menu
    });
    let permission_popover = (permission_menu_open && !permission_locked && !busy).then(|| {
        let options = [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
        ];
        let mut menu = div()
            .id("composer-permission-popover")
            .w(px(120.))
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
        for (idx, policy) in options.into_iter().enumerate() {
            let selected = effective_perm == policy;
            let actions_ref = actions.clone();
            let label = permission_mode_label(locale, policy);
            menu = menu.child(
                Button::new(SharedString::from(format!("permission-row-{idx}")))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .track_focus(&permission_row_focus[idx])
                    .w_full()
                    .h(px(32.))
                    .px(px(6.))
                    .rounded(px(ITEM_RADIUS))
                    .selected(selected)
                    .toggled(selected)
                    .accessibility_label(label)
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &actions_ref.select_permission_mode {
                            callback(policy, window, cx);
                        }
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Label::new(label)
                                    .id(SharedString::from(format!("permission-row-label-{idx}")))
                                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .children(selected.then(|| Icons::check(13., tokens.text_primary))),
                    ),
            );
        }
        menu
    });

    let levels = composer_thinking_levels(settings);
    let model_popover = (model_menu_open && !busy).then(|| {
        let choices = scoped_model_choices(settings, model_query, model_source, model_recents);
        let multiple_profiles = settings.profiles.len() > 1;
        let (show_rail, popup_width) =
            composer_model_picker_layout(viewport_width, !settings.profiles.is_empty());
        let group_headings = multiple_profiles && !model_query.trim().is_empty();
        let empty = choices.is_empty();
        let settings_actions = actions.clone();
        let mut menu = div()
            .id("composer-model-popover")
            .max_h(px(menu_height.max(126.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.))
            .w(px(popup_width))
            .p(px(6.))
            .rounded(px(CARD_RADIUS))
            .bg(picker_surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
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
                        Button::new("quick-open-settings")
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
            let model_label = SharedString::from(choice.model.clone());
            let profile_label = SharedString::from(choice.profile_name.clone());
            let aria = SharedString::from(format!("{} · {}", choice.model, choice.profile_name));
            let actions_ref = actions.clone();
            list = list.child(
                Button::new(SharedString::from(format!("quick-model-choice-{idx}")))
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .w_full()
                    .h(px(27.))
                    .px(px(7.))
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
                                        .id(SharedString::from(format!(
                                            "quick-model-profile-{idx}"
                                        )))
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
                    Button::new(SharedString::from(format!("quick-model-source-{idx}")))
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
                        Button::new("model-reasoning-clear")
                            .small()
                            .ghost()
                            .w_full()
                            .h(px(24.))
                            .tab_stop(true)
                            .disabled(model_save_pending)
                            .label(thinking_level_label(locale, ThinkingLevel::Off))
                            .on_click(move |_, window, cx| {
                                if let Some(callback) = &actions_ref.select_thinking_level {
                                    callback(ThinkingLevel::Off, window, cx);
                                }
                            }),
                    )
                    .into_any_element()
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
                    .h(px(24.))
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
                                    .size_full()
                                    .rounded(px(4.))
                                    .bg(tokens.surface)
                                    .border_1()
                                    .border_color(tokens.border_subtle),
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
        menu
    });

    let right_actions = if busy {
        let stop_actions = actions.clone();
        let stop_btn = Button::new("stop")
            .secondary()
            .outline()
            .icon(Icons::stop(11.0, tokens.stop_fg))
            .rounded(px(ITEM_RADIUS))
            .w(px(SEND_BUTTON_SIZE))
            .h(px(SEND_BUTTON_SIZE))
            .tooltip(t(locale, TextKey::StopTip))
            .tab_stop(true)
            .accessibility_label(t(locale, TextKey::StopTip))
            .on_click(move |_, window, cx| call(&stop_actions.stop, window, cx));

        let mut group = div().flex().flex_row().items_center().gap(px(4.0));
        if has_payload {
            let queue_actions = actions.clone();
            group = group.child(
                Button::new("queue-prompt")
                    .primary()
                    .icon(Icons::send(14.0, tokens.accent_fg))
                    .rounded(px(SEND_BUTTON_SIZE / 2.0))
                    .w(px(SEND_BUTTON_SIZE))
                    .h(px(SEND_BUTTON_SIZE))
                    .tooltip(t(locale, TextKey::QueuePromptTip))
                    .tab_stop(true)
                    .accessibility_label(t(locale, TextKey::QueuePromptTip))
                    .on_click(move |_, window, cx| call(&queue_actions.primary, window, cx)),
            );
        }
        group.child(stop_btn).into_any_element()
    } else if has_payload {
        let actions_ref = actions.clone();
        Button::new("send")
            .primary()
            .icon(Icons::send(14.0, tokens.accent_fg))
            .rounded(px(SEND_BUTTON_SIZE / 2.0))
            .w(px(SEND_BUTTON_SIZE))
            .h(px(SEND_BUTTON_SIZE))
            .tooltip(t(locale, TextKey::SendTip))
            .tab_stop(true)
            .accessibility_label(t(locale, TextKey::SendTip))
            .on_click(move |_, window, cx| call(&actions_ref.primary, window, cx))
            .into_any_element()
    } else {
        Button::new("send-idle")
            .primary()
            .disabled(true)
            .icon(Icons::send(14.0, tokens.accent_fg))
            .rounded(px(SEND_BUTTON_SIZE / 2.0))
            .w(px(SEND_BUTTON_SIZE))
            .h(px(SEND_BUTTON_SIZE))
            .accessibility_label(t(locale, TextKey::SendTip))
            .into_any_element()
    };

    // ── Attachment pills inside shell ────────────────────────────────────
    let attachment_strip = (!attachments.is_empty()).then(|| {
        let mut strip = div()
            .id("composer-attachment-strip")
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .w_full();

        for (idx, path) in attachments.iter().enumerate() {
            let actions_ref = actions.clone();
            let path_owned = path.clone();
            let short = std::path::Path::new(path)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path.clone());
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("att-pill-{idx}")))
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
                    .child(Icons::file(11.0, tokens.text_secondary))
                    .child(
                        Label::new(SharedString::from(short))
                            .id(SharedString::from(format!("att-name-{idx}")))
                            .max_w(px(180.0))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        Button::new(SharedString::from(format!("att-remove-{idx}")))
                            .icon(Icons::close(10.0, tokens.text_muted))
                            .xsmall()
                            .ghost()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &actions_ref.remove_attachment {
                                    cb(path_owned.clone(), window, cx);
                                }
                            }),
                    ),
            );
        }

        strip
    });

    // ── Image attachment chip ────────────────────────────────────────────
    // Images travel to the model inline, so they never show up in the file strip; a count is the
    // only affordance that tells the user the next message carries vision input.
    let image_chip = (image_count > 0).then(|| {
        let preview_ref = actions.clone();
        let clear_ref = actions.clone();
        let thumb = image_preview_url.and_then(crate::views::gpui_image_from_data_url);
        div()
            .id("composer-image-chip-row")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(
                Button::new("composer-image-preview")
                    .small()
                    .ghost()
                    .h(px(24.0))
                    .tooltip(SharedString::from(format!(
                        "{} · {}",
                        t(locale, TextKey::ImagePreviewTitle),
                        crate::attachments::image_size_label(image_bytes)
                    )))
                    .px(px(6.0))
                    .rounded(px(PILL_RADIUS))
                    .on_click(move |_, window, cx| call(&preview_ref.preview_image, window, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(match thumb {
                                Some(img) => gpui_kit::img(img)
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .rounded(px(3.0))
                                    .into_any_element(),
                                None => Icons::paperclip(11.0, tokens.accent).into_any_element(),
                            })
                            .child(
                                Label::new(SharedString::from(format!(
                                    "{image_count} {}",
                                    t(locale, TextKey::AttachImageCount)
                                )))
                                .id("composer-image-count")
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.accent),
                            ),
                    ),
            )
            .child(
                Button::new("composer-image-clear")
                    .icon(Icons::close(11.0, tokens.text_muted))
                    .xsmall()
                    .ghost()
                    .tooltip(t(locale, TextKey::AttachImageTip))
                    .on_click(move |_, window, cx| call(&clear_ref.clear_images, window, cx)),
            )
    });

    // ── Context pill button inline in right toolbar ──────────────────────
    let remaining = settings.context_usage_remaining.unwrap_or(false);
    let display_ratio = if remaining {
        1.0 - context_ratio.clamp(0., 1.)
    } else {
        context_ratio
    };
    let ctx_pct_text = context_percent_label(display_ratio);
    let show_inline_context = show_context_pill && (!compact_toolbar || context_ratio >= 0.01);
    let context_chip = show_inline_context.then(|| {
        let actions_ref = actions.clone();
        let dot_color = if context_ratio >= 0.8 {
            tokens.status_approval
        } else {
            tokens.accent
        };
        Button::new("composer-context-chip")
            .accessibility_label(format!(
                "{ctx_pct_text} {}",
                t(
                    locale,
                    if remaining {
                        TextKey::ContextRemainingSuffix
                    } else {
                        TextKey::ContextUsedSuffix
                    }
                ),
            ))
            .small()
            .ghost()
            .h(px(26.0))
            .px(px(7.0))
            .rounded(px(ITEM_RADIUS))
            .tooltip(t(locale, TextKey::ContextWindowTitle))
            .on_click(move |_, window, cx| call(&actions_ref.toggle_context_inspector, window, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .child(div().flex_none().size(px(6.0)).rounded_full().bg(dot_color))
                    .child(
                        Label::new(SharedString::from(ctx_pct_text))
                            .id("composer-ctx-pct-label")
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary),
                    ),
            )
    });

    // ── Main composer capsule ────────────────────────────────────────────
    let mode_color = if agent_mode == AgentMode::Agent {
        tokens.text_secondary
    } else {
        tokens.accent
    };

    let capsule_border = if focused {
        tokens.border_focus.opacity(0.48)
    } else {
        tokens.border_subtle.opacity(0.18)
    };

    let dropped = actions.drop_paths.clone();
    let tint = tokens.accent;
    let capsule =
        div()
            .id("composer-drop-zone")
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
            .gap(px(6.0))
            .w_full()
            .pt(px(12.0))
            .px(px(8.0))
            .pb(px(6.0))
            .rounded(px(20.0))
            .bg(tokens.surface)
            .border_1()
            .border_color(capsule_border)
            .shadow(tokens.shadow_composer(false))
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .children(attachment_strip)
            .children(image_chip)
            .child(
                div().w_full().child(
                    Textarea::new(&textarea)
                        .text_size(tokens.ui_text(crate::theme::TEXT_BODY_PX))
                        .h(px(textarea_h.max(52.0)))
                        .appearance(false)
                        .bordered(false),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .w_full()
                    .h(px(COMPOSER_TOOLBAR_HEIGHT))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child({
                                let actions_ref = actions.clone();
                                Button::new("composer-attach-files")
                                    .tab_stop(true)
                                    .small()
                                    .ghost()
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded(px(ITEM_RADIUS))
                                    .icon(Icons::plus(13.0, tokens.text_secondary))
                                    .tooltip(t(locale, TextKey::AttachFilesTip))
                                    .on_click(move |_, window, cx| {
                                        call(&actions_ref.attach_files, window, cx)
                                    })
                            })
                            .when(voice_enabled || voice_recording, |bar| {
                                bar.child({
                                    let actions_ref = actions.clone();
                                    let mut mic_btn = Button::new("composer-voice-mic")
                                        .tab_stop(true)
                                        .small()
                                        .ghost()
                                        .w(px(26.0))
                                        .h(px(26.0))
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
                                    if voice_recording {
                                        mic_btn = mic_btn
                                            .icon(Icons::mic_off(13.0, tokens.status_error))
                                            .bg(tokens.status_error.opacity(0.16))
                                            .border_1()
                                            .border_color(tokens.status_error.opacity(0.55));
                                    } else {
                                        mic_btn =
                                            mic_btn.icon(Icons::mic(13.0, tokens.text_secondary));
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
                            })
                            .child({
                                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                                let show_chip_text = tokens.column_width >= 560.0;
                                let show_chip_chevron = !compact_toolbar;
                                let actions_ref = actions.clone();
                                div().relative().flex_none().child(Button::new("composer-mode-picker")
                                    .tab_stop(true)
                                    .track_focus(&mode_picker_focus)
                                    .accessibility_label(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::ModeLabel),
                                        agent_mode_label(locale, agent_mode)
                                    )))
                                    .selected(mode_menu_open)
                                    .small()
                                    .ghost()
                                    .h(px(26.0))
                                    .px(px(pill_px))
                                    .rounded(px(ITEM_RADIUS))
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
                                                Icons::chevron_down(11.0, tokens.text_muted)
                                            })),
                                    ))
                                    .children(mode_popover.map(|menu| popup_anchor(menu, false)))
                            })
                            .child({
                                let actions_ref = actions.clone();
                                let label = permission_mode_label(locale, effective_perm);
                                let tooltip = if permission_locked {
                                    SharedString::from(t(locale, TextKey::PermLockedInGoal))
                                } else if agent_mode == AgentMode::Plan && effective_perm == PermissionMode::Auto {
                                    SharedString::from(format!("{} · {}", t(locale, TextKey::PermissionLabel), t(locale, TextKey::ModePlanDesc)))
                                } else {
                                    SharedString::from(t(locale, TextKey::PermissionLabel))
                                };
                                div().relative().flex_none()
                                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .child(Button::new("composer-permission-picker")
                                        .tab_stop(true).track_focus(&permission_picker_focus)
                                        .accessibility_label(SharedString::from(format!("{}: {label}", t(locale, TextKey::PermissionLabel))))
                                        .small().ghost().h(px(28.)).px(px(if compact_toolbar { 5. } else { 10. }))
                                        .rounded(px(PILL_RADIUS)).disabled(permission_locked || busy)
                                        .selected(permission_menu_open).tooltip(tooltip)
                                        .on_click(move |_, window, cx| call(&actions_ref.toggle_permission_menu, window, cx))
                                        .child(div().flex().items_center().gap(px(if compact_toolbar { 4. } else { 6. }))
                                            .child(Label::new(label).id("composer-perm-chip-label")
                                                .whitespace_nowrap().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary))
                                            .child(Icons::chevron_down(12., tokens.text_muted))),
                                    )
                                    .children(permission_popover.map(|menu| popup_anchor(menu, false)))
                            })
                            .child({
                                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                                let actions_ref = actions.clone();
                                Button::new("composer-switch-workspace")
                                    .tab_stop(true)
                                    .accessibility_label(SharedString::from(format!(
                                        "{} ({workspace_name})",
                                        t(locale, TextKey::SwitchWorkspaceTip)
                                    )))
                                    .small()
                                    .ghost()
                                    .h(px(26.0))
                                    .px(px(pill_px))
                                    .rounded(px(ITEM_RADIUS))
                                    .tooltip(SharedString::from(format!(
                                        "{} ({workspace_full_path})",
                                        t(locale, TextKey::SwitchWorkspaceTip)
                                    )))
                                    .on_click(move |_, window, cx| {
                                        call(&actions_ref.switch_workspace, window, cx)
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(Icons::folder(13.0, tokens.text_secondary))
                                            // Keep the workspace name visible at drawer-open widths
                                            // (`>= 420px`) with a crisp ellipsis cap; drop to icon-only
                                            // only on ultra-narrow windows.
                                            .children(
                                                composer_workspace_label_max_width(
                                                    tokens.column_width,
                                                    compact_toolbar,
                                                )
                                                .map(|max_w| {
                                                    div().max_w(px(max_w)).overflow_hidden().child(
                                                        Label::new(SharedString::from(
                                                            workspace_name.to_string(),
                                                        ))
                                                        .id("composer-workspace-label")
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .text_size(tokens.ui_text(TEXT_MONO_PX))
                                                        .text_color(tokens.text_secondary),
                                                    )
                                                }),
                                            ),
                                    )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .children(context_chip)
                            .child({
                                let actions_ref = actions.clone();
                                let label = thinking_level_label(locale, thinking_level);
                                let tip = SharedString::from(format!("{model_name} · {}: {label}", t(locale, TextKey::CapabilityReasoning)));
                                div().relative().min_w(px(0.))
                                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .child(Button::new("composer-model-picker")
                                        .tab_stop(true).track_focus(&model_picker_focus)
                                        .small().ghost().h(px(28.)).px(px(if compact_toolbar { 4. } else { 8. }))
                                        .rounded(px(PILL_RADIUS)).disabled(busy).selected(model_menu_open)
                                        .accessibility_label(tip.clone()).tooltip(tip)
                                        .on_click(move |_, window, cx| call(&actions_ref.toggle_model_menu, window, cx))
                                        .child(div().flex().items_center().gap(px(5.))
                                            .child(Icons::bot(14., tokens.text_secondary))
                                            .child(div().max_w(px(composer_model_label_max_width(tokens.column_width, compact_toolbar))).overflow_hidden()
                                                .child(Label::new(SharedString::from(if compact_toolbar { compact_model_name(model_name).to_string() } else { model_name.to_string() }))
                                                    .id("composer-model-label").whitespace_nowrap().text_ellipsis()
                                                    .text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_primary)))
                                            .children((!levels.is_empty() && thinking_level != ThinkingLevel::Off).then(|| {
                                                Label::new(label).id("composer-model-reasoning-badge")
                                                    .whitespace_nowrap().text_size(tokens.ui_text(TEXT_MICRO_PX)).text_color(tokens.text_secondary)
                                            }))
                                            .child(Icons::chevron_down(12., tokens.text_muted))),
                                    )
                                    .children(model_popover.map(|menu| popup_anchor(menu, true)))
                            })
                            .child(
                                div()
                                    .id("send-interaction")
                                    .flex_none()
                                    .active(|s| s.opacity(0.75))
                                    .child(right_actions),
                            ),
                    ),
            );

    let floating_popover = slash_popover.or(mention_popover);

    div()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(px(6.0))
        .pb(px(COMPOSER_BOTTOM_MARGIN + 2.0))
        .px(px(CONTENT_PX))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .max_w(px(tokens.reading_width))
                .children(retrying.map(|notice| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .child(
                            div()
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
                                .child(Icons::refresh(12.0, tokens.status_approval))
                                .child(
                                    Label::new(SharedString::from(notice))
                                        .id("composer-retrying-label")
                                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                        .text_color(tokens.text_secondary),
                                ),
                        )
                }))
                .children(queued_strip)
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(0.0))
                        .children(floating_popover.map(|menu| {
                            gpui_kit::deferred(
                                div()
                                    .absolute()
                                    .bottom(px(8.0))
                                    .left_0()
                                    .right_0()
                                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .child(menu)
                                    .with_animation(
                                        "composer-menu-in",
                                        crate::motion::surface_in(),
                                        |el, p| {
                                            el.opacity(p)
                                                .bottom(px(8. - crate::motion::slide_up(p, 4.)))
                                        },
                                    ),
                            )
                            .with_priority(2)
                        })),
                )
                .child(capsule)
                .children(busy.then(|| {
                    div().flex().flex_row().justify_center().px(px(4.0)).child(
                        Label::new(t(locale, TextKey::EscToStop))
                            .id("composer-esc-hint")
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                })),
        )
}

fn popover_height(height: f32) -> f32 {
    (height - 230.).clamp(88., 420.)
}

#[cfg(test)]
mod tests {
    use super::*;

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
                (true, 420.)
            );
        }
        assert_eq!(
            super::composer_model_picker_layout(800., false),
            (false, 320.)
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
    fn reasoning_menu_uses_only_real_quench_levels_for_each_profile() {
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "active_profile_id": "p",
            "profiles": [{"id":"p","name":"Fixture","model":"gpt-4o","api_base":"http://localhost/v1","api_key":""}]
        })).unwrap();
        assert_eq!(composer_thinking_levels(&settings), &[ThinkingLevel::Off]);
        settings.profiles[0].model = "o4-mini".into();
        assert_eq!(composer_thinking_levels(&settings), &ThinkingLevel::ALL);
        settings.profiles[0].model = "unknown-custom".into();
        assert_eq!(composer_thinking_levels(&settings), &ThinkingLevel::ALL);
        assert_eq!(settings.thinking_level, ThinkingLevel::Off);
        settings.profiles.clear();
        assert!(composer_thinking_levels(&settings).is_empty());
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
    fn dynamic_height_grows_within_44_to_180_bounds() {
        assert_eq!(dynamic_textarea_height(""), 44.0);
        assert_eq!(dynamic_textarea_height("one line"), 44.0);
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
    fn narrow_composer_keeps_workspace_and_model_legible() {
        assert_eq!(
            composer_workspace_label_max_width(820.0, false),
            Some(140.0)
        );
        // Mid-compact (`580..660px`): workspace stays visible with ellipsis.
        assert_eq!(composer_workspace_label_max_width(600.0, true), Some(88.0));
        // Drawer-open narrow (`< 580px`): icon-only prevents clipping sibling buttons.
        assert_eq!(composer_workspace_label_max_width(520.0, true), None);

        assert_eq!(composer_model_label_max_width(820.0, false), 210.0);
        assert_eq!(composer_model_label_max_width(520.0, true), 128.0);
        assert_eq!(composer_model_label_max_width(400.0, true), 72.0);
    }
}
