//! Centered `Ctrl+K` Search & Command Palette modal.
//!
//! Filters persisted sessions by title/workspace and surfaces quick workbench actions
//! (`New chat`, `New isolated Worktree session`, `Toggle left sidebar`, `Toggle Worktree & Files
//! drawer`, `Compact conversation context`, `Switch theme`, `Open Settings`).

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{SessionId, SessionMeta};

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{CommandAction, CommandItem, WorkbenchState};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

type VoidHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type SessionHandler = Rc<dyn Fn(SessionId, &mut Window, &mut App)>;
type CommandHandler = Rc<dyn Fn(CommandAction, &mut Window, &mut App)>;
type PathHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Actions emitted by the `Ctrl+K` Search & Command Palette modal.
#[derive(Clone, Default)]
pub struct SearchModalActions {
    pub close: Option<VoidHandler>,
    pub select_session: Option<SessionHandler>,
    pub run_command: Option<CommandHandler>,
    /// Opens the read-only drawer preview for a workspace-relative path.
    pub preview_file: Option<PathHandler>,
}

/// Renders the centered 560px Search & Command Palette modal over a dark scrim.
pub fn render(
    workbench: &WorkbenchState,
    search_input: Entity<InputState>,
    actions: SearchModalActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let actions = Rc::new(actions);
    let locale = workbench.locale;
    let query = &workbench.search_query;
    let sessions: Vec<SessionMeta> = workbench
        .filter_sessions(query)
        .into_iter()
        .take(6)
        .cloned()
        .collect();
    let commands: Vec<CommandItem> =
        WorkbenchState::filter_commands_for_locale(locale, query, workbench.worktree_available);

    let mut body = div()
        .id("search-modal-list")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .max_h(px(360.0))
        .overflow_y_scroll();

    if !commands.is_empty() {
        body = body.child(section_label(
            "commands",
            t(locale, TextKey::CommandsSection),
            tokens,
        ));
        for cmd in commands {
            let actions_ref = actions.clone();
            let action = cmd.action;
            let hover_bg = tokens.hover;
            body = body.child(
                div()
                    .id(SharedString::from(format!("palette-cmd-{:?}", cmd.action)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .cursor_pointer()
                    .when_enabled(cmd.enabled, hover_bg)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(Icons::command(
                                13.0,
                                if cmd.enabled {
                                    tokens.text_secondary
                                } else {
                                    tokens.text_muted
                                },
                            ))
                            .child(
                                Label::new(cmd.label)
                                    .id(SharedString::from(format!(
                                        "palette-cmd-label-{:?}",
                                        cmd.action
                                    )))
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(if cmd.enabled {
                                        tokens.text_primary
                                    } else {
                                        tokens.text_muted
                                    }),
                            ),
                    )
                    .children((!cmd.shortcut.is_empty()).then(|| {
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(tokens.surface_deep)
                            .border_1()
                            .border_color(tokens.border)
                            .child(
                                Label::new(cmd.shortcut)
                                    .id(SharedString::from(format!(
                                        "palette-cmd-key-{:?}",
                                        cmd.action
                                    )))
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            )
                    }))
                    .on_click(move |_, window, cx| {
                        if cmd.enabled
                            && let Some(cb) = &actions_ref.run_command
                        {
                            cb(action, window, cx);
                        }
                    }),
            );
        }
    }

    if !workbench.file_hits.is_empty() {
        body = body.child(section_label(
            "files",
            t(locale, TextKey::FilesSection),
            tokens,
        ));
        for (idx, hit) in workbench.file_hits.iter().enumerate() {
            let actions_ref = actions.clone();
            let open_path = hit.clone();
            let hover_bg = tokens.hover;
            // Split the row so the basename stays readable and the directory fades behind it.
            let (dir, name) = match hit.rfind('/') {
                Some(at) => (&hit[..at], &hit[at + 1..]),
                None => ("", hit.as_str()),
            };
            body = body.child(
                div()
                    .id(SharedString::from(format!("palette-file-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .child(Icons::file(13.0, tokens.text_secondary))
                    .child(
                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                            Label::new(SharedString::from(name.to_string()))
                                .id(SharedString::from(format!("palette-file-name-{idx}")))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        ),
                    )
                    .children((!dir.is_empty()).then(|| {
                        Label::new(SharedString::from(dir.to_string()))
                            .id(SharedString::from(format!("palette-file-dir-{idx}")))
                            .whitespace_nowrap()
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted)
                    }))
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.preview_file {
                            cb(open_path.clone(), window, cx);
                        }
                    }),
            );
        }
    }

    if !sessions.is_empty() {
        body = body.child(section_label(
            "conversations",
            t(locale, TextKey::ConversationsSection),
            tokens,
        ));
        for meta in sessions {
            let actions_ref = actions.clone();
            let session_id = meta.id.clone();
            let is_active = workbench.active_session_id.as_ref() == Some(&meta.id);
            let hover_bg = tokens.hover;
            let row_bg = if is_active {
                tokens.active
            } else {
                tokens.surface
            };
            body = body.child(
                div()
                    .id(SharedString::from(format!(
                        "palette-session-{}",
                        meta.id.as_str()
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(34.0))
                    .px(px(10.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(row_bg)
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(if meta.worktree_branch.is_some() {
                                Icons::branch(13.0, tokens.text_secondary)
                            } else {
                                Icons::file(13.0, tokens.text_muted)
                            })
                            .child(
                                div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                    Label::new(SharedString::from(
                                        i18n::session_title(locale, &meta.title).to_string(),
                                    ))
                                    .id(SharedString::from(format!(
                                        "palette-session-title-{}",
                                        meta.id.as_str()
                                    )))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                                ),
                            ),
                    )
                    .children(meta.worktree_branch.as_deref().map(|branch| {
                        Label::new(SharedString::from(branch.to_string()))
                            .id(SharedString::from(format!(
                                "palette-session-branch-{}",
                                meta.id.as_str()
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.text_muted)
                    }))
                    .children(meta.parent_session_id.is_some().then(|| {
                        Label::new(t(locale, TextKey::WorkerBadge))
                            .id(SharedString::from(format!(
                                "palette-session-worker-{}",
                                meta.id.as_str()
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.accent)
                    }))
                    .children(meta.archived.then(|| {
                        Label::new(t(locale, TextKey::ArchivedBadge))
                            .id(SharedString::from(format!(
                                "palette-session-archived-{}",
                                meta.id.as_str()
                            )))
                            .text_size(px(TEXT_MICRO_PX))
                            .text_color(tokens.status_idle)
                    }))
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &actions_ref.select_session {
                            cb(session_id.clone(), window, cx);
                        }
                    }),
            );
        }
    }

    if body_is_empty(locale, workbench, query) {
        body = body.child(
            div().px(px(10.0)).py(px(18.0)).child(
                Label::new(t(locale, TextKey::NoMatchingResults))
                    .id("search-empty-label")
                    .text_size(px(TEXT_SMALL_PX))
                    .text_color(tokens.text_muted),
            ),
        );
    }

    let close_scrim = actions.close.clone();
    let close_btn = actions.close.clone();

    div()
        .id("search-modal-overlay")
        .absolute()
        .inset_0()
        .flex()
        .items_start()
        .justify_center()
        .pt(px(96.0))
        .bg(tokens.scrim)
        .on_click(move |_, window, cx| {
            if let Some(cb) = &close_scrim {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("search-modal")
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w(px(560.0))
                .p(px(14.0))
                .rounded(px(MODAL_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .pb(px(8.0))
                        .border_b_1()
                        .border_color(tokens.border)
                        .child(Icons::search(14.0, tokens.text_secondary))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&search_input)),
                        )
                        .child(
                            Button::new("search-close")
                                .icon(Icons::close(13.0, tokens.text_secondary))
                                .small()
                                .ghost()
                                .rounded(px(CARD_RADIUS))
                                .tooltip("Close (Esc)")
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_btn {
                                        cb(window, cx);
                                    }
                                }),
                        ),
                )
                .child(body),
        )
}

fn body_is_empty(locale: Locale, workbench: &WorkbenchState, query: &str) -> bool {
    workbench.file_hits.is_empty()
        && workbench.filter_sessions(query).is_empty()
        && WorkbenchState::filter_commands_for_locale(locale, query, workbench.worktree_available)
            .is_empty()
}

fn section_label(key: &'static str, title: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div().px(px(10.0)).pt(px(6.0)).pb(px(2.0)).child(
        Label::new(title)
            .id(SharedString::from(format!("search-sec-{key}")))
            .text_size(px(TEXT_MICRO_PX))
            .text_color(tokens.text_muted),
    )
}

trait EnabledHoverExt: Sized {
    fn when_enabled(self, enabled: bool, hover_bg: gpui_kit::Hsla) -> Self;
}

impl EnabledHoverExt for gpui_kit::Stateful<gpui_kit::Div> {
    fn when_enabled(self, enabled: bool, hover_bg: gpui_kit::Hsla) -> Self {
        if enabled {
            self.hover(move |style| style.bg(hover_bg))
        } else {
            self.opacity(0.45)
        }
    }
}
