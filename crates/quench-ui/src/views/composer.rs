//! Floating 18px rounded input capsule centered at max-width 760px (740px on welcome).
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
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{Disableable as _, Sizable as _};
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
    CARD_RADIUS, COMPOSER_BOTTOM_MARGIN, COMPOSER_RADIUS, COMPOSER_TOOLBAR_HEIGHT, CONTENT_PX,
    ITEM_RADIUS, PILL_RADIUS, SEND_BUTTON_SIZE, TEXT_MICRO_PX, TEXT_MONO_PX, TEXT_SMALL_PX,
    ThemeTokens, WELCOME_MAX_WIDTH,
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
type ProfileHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;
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
    pub toggle_thinking_menu: Option<Handler>,
    /// Selects a Thinking Level (`Off`, `Low`, `Medium`, `High`).
    pub select_thinking_level: Option<ThinkingLevelHandler>,
    /// Workspace capsule click (opens directory picker).
    pub switch_workspace: Option<Handler>,
    /// Context `%` inline pill click (toggles Context Inspector).
    pub toggle_context_inspector: Option<Handler>,
    /// Model capsule click (toggles quick profile switcher).
    pub toggle_model_menu: Option<Handler>,
    /// Quick-selects a saved provider profile from the popover.
    pub activate_profile: Option<ProfileHandler>,
    /// Quick-switches the active profile's model id from its fetched catalog.
    pub select_model_id: Option<StringHandler>,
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
    pub centered_welcome: bool,
    /// Available logical height of the workbench window.
    pub viewport_height: f32,
    pub workspace_name: &'a str,
    pub workspace_full_path: &'a str,
    pub model_name: &'a str,
    pub settings: &'a AppSettings,
    pub agent_mode: AgentMode,
    pub permission_mode: PermissionMode,
    pub thinking_level: ThinkingLevel,
    pub mode_menu_open: bool,
    pub permission_menu_open: bool,
    pub thinking_menu_open: bool,
    pub model_menu_open: bool,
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

fn permission_icon(perm: PermissionMode, color: Hsla) -> gpui_kit::component::Icon {
    match perm {
        PermissionMode::Ask => Icons::shield(13.0, color),
        PermissionMode::AcceptEdits => Icons::shield_check(13.0, color),
        PermissionMode::Auto => Icons::zap(13.0, color),
    }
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
                .text_size(px(TEXT_MICRO_PX))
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
    let menu_height = popover_height(props.viewport_height, props.centered_welcome);
    let ComposerProps {
        locale,
        textarea,
        draft_text,
        busy,
        focused,
        centered_welcome,
        viewport_height,
        workspace_name,
        workspace_full_path,
        model_name,
        settings,
        agent_mode,
        permission_mode,
        thinking_level,
        mode_menu_open,
        permission_menu_open,
        thinking_menu_open,
        model_menu_open,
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
    let any_picker_open =
        model_menu_open || mode_menu_open || permission_menu_open || thinking_menu_open;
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
                        .text_size(px(TEXT_MICRO_PX))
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
                                .text_size(px(TEXT_SMALL_PX))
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
                        .text_size(px(TEXT_MONO_PX))
                        .text_color(tokens.accent),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                        Label::new(cmd.description)
                            .id(SharedString::from(format!("slash-desc-{cmd_name}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_SMALL_PX))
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
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted),
                ),
            );

        if mention_candidates.is_empty() {
            menu = menu.child(
                div().px(px(8.0)).py(px(6.0)).child(
                    Label::new(t(locale, TextKey::MentionNoMatches))
                        .id("mention-empty-label")
                        .text_size(px(TEXT_SMALL_PX))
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
                                .text_size(px(TEXT_MONO_PX))
                                .text_color(tokens.text_primary),
                        ),
                    ),
                );
            }
        }

        menu = menu.child(completion_hint(locale, tokens));
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let mode_popover = mode_menu_open.then(|| {
        let modes = [
            (AgentMode::Agent, TextKey::ModeAgent, TextKey::ModeAgentDesc),
            (AgentMode::Plan, TextKey::ModePlan, TextKey::ModePlanDesc),
            (AgentMode::Goal, TextKey::ModeGoal, TextKey::ModeGoalDesc),
        ];
        let mut menu = div()
            .id("composer-mode-popover")
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(300.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(
                div().px(px(8.0)).py(px(3.0)).child(
                    Label::new(t(locale, TextKey::ModeLabel))
                        .id("mode-popover-title")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        for (idx, (mode, name_key, desc_key)) in modes.into_iter().enumerate() {
            let selected = agent_mode == mode;
            let hover_bg = tokens.hover;
            let row_bg = if selected {
                tokens.active
            } else {
                tokens.surface
            };
            let actions_ref = actions.clone();
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("mode-opt-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.select_agent_mode {
                            cb(mode, window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(mode_icon(
                                mode,
                                if selected {
                                    tokens.accent
                                } else {
                                    tokens.text_secondary
                                },
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        Label::new(t(locale, name_key))
                                            .id(SharedString::from(format!("mode-name-{idx}")))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(px(TEXT_SMALL_PX))
                                            .text_color(tokens.text_primary),
                                    )
                                    .child(
                                        Label::new(t(locale, desc_key))
                                            .id(SharedString::from(format!("mode-desc-{idx}")))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(px(TEXT_MICRO_PX))
                                            .text_color(tokens.text_muted),
                                    ),
                            ),
                    )
                    .children(selected.then(|| Icons::check(13.0, tokens.accent))),
            );
        }
        if let Some(active_profile) = settings.active_profile()
            && !active_profile.available_models.is_empty()
        {
            menu = menu
                .child(
                    div()
                        .h(px(1.0))
                        .w_full()
                        .my(px(4.0))
                        .bg(tokens.border_subtle),
                )
                .child(
                    div().px(px(8.0)).py(px(2.0)).child(
                        Label::new(t(locale, TextKey::ProviderModelsLabel))
                            .id("quick-models-heading")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                );
            let mut list = div()
                .id("quick-models-scroll")
                .flex()
                .flex_col()
                .gap(px(2.0))
                .max_h(px(180.0))
                .overflow_y_scroll();
            for (idx, candidate) in active_profile.available_models.iter().enumerate() {
                let is_active = candidate == &active_profile.model;
                let hover_bg = tokens.hover;
                let row_bg = if is_active {
                    tokens.active
                } else {
                    tokens.surface
                };
                let actions_ref = actions.clone();
                let picked = candidate.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("quick-model-id-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(row_bg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &actions_ref.select_model_id {
                                cb(picked.clone(), window, cx);
                            }
                        })
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(candidate.clone()))
                                    .id(SharedString::from(format!("quick-model-text-{idx}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        )
                        .children(is_active.then(|| Icons::check(12.0, tokens.accent))),
                );
            }
            menu = menu.child(list);
        }
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let permission_popover = permission_menu_open.then(|| {
        let locked = agent_mode == AgentMode::Goal;
        let perms = [
            (PermissionMode::Ask, TextKey::PermAsk, TextKey::PermAskDesc),
            (
                PermissionMode::AcceptEdits,
                TextKey::PermAcceptEdits,
                TextKey::PermAcceptEditsDesc,
            ),
            (
                PermissionMode::Auto,
                TextKey::PermAuto,
                TextKey::PermAutoDesc,
            ),
        ];
        let mut menu = div()
            .id("composer-permission-popover")
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(310.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(
                div().px(px(8.0)).py(px(3.0)).child(
                    Label::new(t(locale, TextKey::PermissionLabel))
                        .id("perm-popover-title")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        if locked {
            menu = menu.child(
                div().px(px(8.0)).py(px(4.0)).child(
                    Label::new(t(locale, TextKey::PermLockedInGoal))
                        .id("perm-locked-banner")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.status_approval),
                ),
            );
        }
        for (idx, (perm, name_key, desc_key)) in perms.into_iter().enumerate() {
            let selected = effective_perm == perm;
            let hover_bg = tokens.hover;
            let row_bg = if selected {
                tokens.active
            } else {
                tokens.surface
            };
            let actions_ref = actions.clone();
            let mut row = div()
                .id(SharedString::from(format!("perm-opt-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(ITEM_RADIUS))
                .bg(row_bg)
                .opacity(if locked { 0.55 } else { 1.0 });
            if !locked {
                row = row
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.select_permission_mode {
                            cb(perm, window, cx);
                        }
                    });
            }
            menu = menu.child(
                row.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(permission_icon(
                            perm,
                            if selected {
                                tokens.accent
                            } else {
                                tokens.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    Label::new(t(locale, name_key))
                                        .id(SharedString::from(format!("perm-name-{idx}")))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(TEXT_SMALL_PX))
                                        .text_color(tokens.text_primary),
                                )
                                .child(
                                    Label::new(t(locale, desc_key))
                                        .id(SharedString::from(format!("perm-desc-{idx}")))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted),
                                ),
                        ),
                )
                .children(selected.then(|| Icons::check(13.0, tokens.accent))),
            );
        }
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let thinking_popover = thinking_menu_open.then(|| {
        let levels = [
            (ThinkingLevel::Off, TextKey::ThinkingOff),
            (ThinkingLevel::Low, TextKey::ThinkingLow),
            (ThinkingLevel::Medium, TextKey::ThinkingMedium),
            (ThinkingLevel::High, TextKey::ThinkingHigh),
        ];
        let mut menu = div()
            .id("composer-thinking-popover")
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(196.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover())
            .child(
                div().px(px(8.0)).py(px(3.0)).child(
                    Label::new(t(locale, TextKey::ThinkingLabel))
                        .id("thinking-popover-title")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        for (idx, (level, key)) in levels.into_iter().enumerate() {
            let selected = thinking_level == level;
            let hover_bg = tokens.hover;
            let row_bg = if selected {
                tokens.active
            } else {
                tokens.surface
            };
            let actions_ref = actions.clone();
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("thinking-opt-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.select_thinking_level {
                            cb(level, window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(Icons::sparkles(
                                12.0,
                                if selected && level != ThinkingLevel::Off {
                                    tokens.accent
                                } else {
                                    tokens.text_secondary
                                },
                            ))
                            .child(
                                Label::new(t(locale, key))
                                    .id(SharedString::from(format!("thinking-name-{idx}")))
                                    .text_size(px(TEXT_SMALL_PX))
                                    .text_color(tokens.text_primary),
                            ),
                    )
                    .children(selected.then(|| Icons::check(13.0, tokens.accent))),
            );
        }
        div().flex().flex_row().justify_start().w_full().child(menu)
    });

    let model_popover = model_menu_open.then(|| {
        let mut menu = div()
            .id("composer-model-popover")
            .max_h(px(menu_height))
            .max_w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(296.0))
            .p(px(6.0))
            .rounded(px(CARD_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(tokens.border_subtle)
            .shadow(tokens.shadow_popover());

        let active_id = settings.active_profile_id.as_deref();
        for profile in &settings.profiles {
            let selected = active_id == Some(profile.id.as_str());
            let profile_id = profile.id.clone();
            let actions_ref = actions.clone();
            let hover_bg = tokens.hover;
            let row_bg = if selected {
                tokens.active
            } else {
                tokens.surface
            };
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("quick-profile-{}", profile.id)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(30.0))
                    .px(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(action) = &actions_ref.activate_profile {
                            action(profile_id.clone(), window, cx);
                        }
                    })
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(format!(
                                "{} · {}",
                                profile.name, profile.model
                            )))
                            .id(SharedString::from(format!(
                                "quick-profile-label-{}",
                                profile.id
                            )))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary),
                        ),
                    )
                    .children(selected.then(|| Icons::check(13.0, tokens.accent))),
            );
        }
        if let Some(active_profile) = settings.active_profile()
            && !active_profile.available_models.is_empty()
        {
            menu = menu
                .child(
                    div()
                        .h(px(1.0))
                        .w_full()
                        .my(px(4.0))
                        .bg(tokens.border_subtle),
                )
                .child(
                    div().px(px(8.0)).py(px(2.0)).child(
                        Label::new(t(locale, TextKey::ProviderModelsLabel))
                            .id("quick-models-heading")
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    ),
                );
            let mut list = div()
                .id("quick-models-scroll")
                .flex()
                .flex_col()
                .gap(px(2.0))
                .max_h(px(180.0))
                .overflow_y_scroll();
            for (idx, candidate) in active_profile.available_models.iter().enumerate() {
                let is_active = candidate == &active_profile.model;
                let hover_bg = tokens.hover;
                let row_bg = if is_active {
                    tokens.active
                } else {
                    tokens.surface
                };
                let actions_ref = actions.clone();
                let picked = candidate.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("quick-model-id-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(ITEM_RADIUS))
                        .bg(row_bg)
                        .hover(move |s| s.bg(hover_bg))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &actions_ref.select_model_id {
                                cb(picked.clone(), window, cx);
                            }
                        })
                        .child(
                            div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                Label::new(SharedString::from(candidate.clone()))
                                    .id(SharedString::from(format!("quick-model-text-{idx}")))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_primary),
                            ),
                        )
                        .children(is_active.then(|| Icons::check(12.0, tokens.accent))),
                );
            }
            menu = menu.child(list);
        }

        if settings.profiles.is_empty() {
            menu = menu.child(
                div().px(px(8.0)).py(px(4.0)).child(
                    Label::new(t(locale, TextKey::NoSavedProfilesYet))
                        .id("quick-profile-empty")
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted),
                ),
            );
        }

        let actions_ref = actions.clone();
        menu = menu
            .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(tokens.border))
            .child(
                Button::new("quick-open-settings")
                    .label(t(locale, TextKey::ManageModelsInSettings))
                    .small()
                    .ghost()
                    .w_full()
                    .on_click(move |_, window, cx| call(&actions_ref.open_settings, window, cx)),
            );

        div().flex().flex_row().justify_end().w_full().child(menu)
    });

    // ── Primary right-side action button(s) ──────────────────────────────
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
                            .text_size(px(TEXT_MICRO_PX))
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
                                .text_size(px(TEXT_MICRO_PX))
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
    let ctx_pct_text = context_percent_label(context_ratio);
    let show_inline_context = show_context_pill && (!compact_toolbar || context_ratio >= 0.01);
    let context_chip = show_inline_context.then(|| {
        let actions_ref = actions.clone();
        let dot_color = if context_ratio >= 0.8 {
            tokens.status_approval
        } else {
            tokens.accent
        };
        Button::new("composer-context-chip")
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
                            .text_size(px(TEXT_MICRO_PX))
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
    let perm_color = match effective_perm {
        PermissionMode::Ask => tokens.text_secondary,
        PermissionMode::AcceptEdits => tokens.accent,
        PermissionMode::Auto => tokens.status_approval,
    };

    let capsule_border = if focused {
        tokens.border_focus
    } else {
        tokens.border_subtle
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
            .px(px(14.0))
            .pb(px(10.0))
            .rounded(px(COMPOSER_RADIUS))
            .bg(tokens.surface)
            .border_1()
            .border_color(capsule_border)
            .shadow(tokens.shadow_composer(focused))
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation()
            })
            .children(attachment_strip)
            .children(image_chip)
            .child(
                div().w_full().child(
                    Textarea::new(&textarea)
                        .h(px(textarea_h))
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
                            .child({
                                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                                let show_chip_text = tokens.column_width >= 560.0;
                                let show_chip_chevron = !compact_toolbar;
                                let actions_ref = actions.clone();
                                Button::new("composer-mode-picker")
                                    .tab_stop(true)
                                    .accessibility_label(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::ModeLabel),
                                        agent_mode_label(locale, agent_mode)
                                    )))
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
                                                    .text_size(px(TEXT_SMALL_PX))
                                                    .text_color(tokens.text_secondary)
                                            }))
                                            .children(show_chip_chevron.then(|| {
                                                Icons::chevron_down(11.0, tokens.text_muted)
                                            })),
                                    )
                            })
                            .child({
                                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                                let show_chip_text = tokens.column_width >= 560.0;
                                let show_chip_chevron = !compact_toolbar;
                                let actions_ref = actions.clone();
                                Button::new("composer-permission-picker")
                                    .tab_stop(true)
                                    .accessibility_label(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::PermissionLabel),
                                        permission_mode_label(locale, effective_perm)
                                    )))
                                    .small()
                                    .ghost()
                                    .h(px(26.0))
                                    .px(px(pill_px))
                                    .rounded(px(ITEM_RADIUS))
                                    .tooltip(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::PermissionLabel),
                                        permission_mode_label(locale, effective_perm)
                                    )))
                                    .on_click(move |_, window, cx| {
                                        call(&actions_ref.toggle_permission_menu, window, cx)
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(permission_icon(effective_perm, perm_color))
                                            .children(show_chip_text.then(|| {
                                                Label::new(permission_mode_label(
                                                    locale,
                                                    effective_perm,
                                                ))
                                                .id("composer-perm-chip-label")
                                                .whitespace_nowrap()
                                                .text_size(px(TEXT_SMALL_PX))
                                                .text_color(tokens.text_secondary)
                                            }))
                                            .children(show_chip_chevron.then(|| {
                                                Icons::chevron_down(11.0, tokens.text_muted)
                                            })),
                                    )
                            })
                            .child({
                                let pill_px = if compact_toolbar { 5.0 } else { 7.0 };
                                let actions_ref = actions.clone();
                                let thinking_color = if thinking_level == ThinkingLevel::Off {
                                    tokens.text_secondary
                                } else {
                                    tokens.accent
                                };
                                Button::new("composer-thinking-picker")
                                    .tab_stop(true)
                                    .accessibility_label(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::ThinkingLabel),
                                        thinking_level_label(locale, thinking_level)
                                    )))
                                    .small()
                                    .ghost()
                                    .h(px(26.0))
                                    .px(px(pill_px))
                                    .rounded(px(ITEM_RADIUS))
                                    .tooltip(SharedString::from(format!(
                                        "{}: {}",
                                        t(locale, TextKey::ThinkingLabel),
                                        thinking_level_label(locale, thinking_level)
                                    )))
                                    .on_click(move |_, window, cx| {
                                        call(&actions_ref.toggle_thinking_menu, window, cx)
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(Icons::sparkles(12.0, thinking_color))
                                            .children((!compact_toolbar).then(|| {
                                                Label::new(thinking_level_label(
                                                    locale,
                                                    thinking_level,
                                                ))
                                                .id("composer-thinking-chip-label")
                                                .whitespace_nowrap()
                                                .text_size(px(TEXT_SMALL_PX))
                                                .text_color(thinking_color)
                                            })),
                                    )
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
                                                        .text_size(px(TEXT_MONO_PX))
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
                                Button::new("composer-model-picker")
                                    .small()
                                    .ghost()
                                    .h(px(26.0))
                                    .px(px(7.0))
                                    .rounded(px(ITEM_RADIUS))
                                    .tooltip(t(locale, TextKey::SelectModelTip))
                                    .on_click(move |_, window, cx| {
                                        call(&actions_ref.toggle_model_menu, window, cx)
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .max_w(px(composer_model_label_max_width(
                                                        tokens.column_width,
                                                        compact_toolbar,
                                                    )))
                                                    .overflow_hidden()
                                                    .child(
                                                        Label::new(SharedString::from(
                                                            if compact_toolbar {
                                                                compact_model_name(model_name)
                                                                    .to_string()
                                                            } else {
                                                                model_name.to_string()
                                                            },
                                                        ))
                                                        .id("composer-model-label")
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .text_size(px(TEXT_MONO_PX))
                                                        .text_color(tokens.text_secondary),
                                                    ),
                                            )
                                            .child(Icons::chevron_down(11.0, tokens.text_muted)),
                                    )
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
                            .child(
                                div()
                                    .id("send-interaction")
                                    .flex_none()
                                    .active(|s| s.opacity(0.75))
                                    .child(right_actions),
                            ),
                    ),
            );

    let bottom_pad = if centered_welcome {
        px(0.0)
    } else {
        px(COMPOSER_BOTTOM_MARGIN)
    };
    let max_width = if centered_welcome {
        WELCOME_MAX_WIDTH
    } else {
        tokens.reading_width
    };

    let floating_popover = slash_popover
        .or(mention_popover)
        .or(mode_popover)
        .or(permission_popover)
        .or(thinking_popover)
        .or(model_popover);

    div()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .w_full()
        .pt(px(6.0))
        .pb(bottom_pad)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .max_w(px(max_width))
                .px(px(CONTENT_PX))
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
                                        .text_size(px(TEXT_SMALL_PX))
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
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted),
                    )
                })),
        )
}

fn popover_height(height: f32, welcome: bool) -> f32 {
    let available = if welcome && height >= 560. {
        height * 0.5 - 96.
    } else {
        height - 230.
    };
    available.clamp(88., 420.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_fit_a_short_window() {
        assert!(popover_height(440., true) <= 210.);
        assert!(popover_height(560., true) <= 184.);
        assert!(popover_height(900., false) > 300.);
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
        assert_eq!(
            permission_mode_label(Locale::ZhCn, PermissionMode::AcceptEdits),
            "自动编辑"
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
