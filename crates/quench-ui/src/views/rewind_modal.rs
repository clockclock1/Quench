//! Centered Rewind & Edit confirmation modal for in-place conversation & file rollback.
//!
//! Unlike forking a new branch session, confirming here rewinds the active session's
//! persisted transcript and live LLM context back to right before the selected user turn,
//! optionally rolls back recorded workspace file mutations from that turn onward, and
//! optionally restores the original prompt into the composer for editing and resending.

use crate::views::controls::FocusVisibleButton as _;
use std::rc::Rc;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};

use crate::i18n::Locale;
use crate::icons::Icons;
use crate::state::{PendingRewind, RewindFileAction, RewindFilePreview};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};

type VoidHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type ConfirmHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Callbacks emitted by the Rewind & Edit confirmation modal.
#[derive(Clone, Default)]
pub struct RewindModalActions {
    /// Dismisses the modal without modifying history or files.
    pub close: Option<VoidHandler>,
    /// Toggles whether recorded workspace file mutations are rolled back.
    pub toggle_files: Option<VoidHandler>,
    /// Confirms the rewind; boolean is `restore_draft` (`true` = edit & resend, `false` = rewind history only).
    pub confirm: Option<ConfirmHandler>,
}

fn copy(locale: Locale, en: &'static str, zh: &'static str, tw: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

fn turns_summary(locale: Locale, turns_removed: usize, regenerate: bool) -> String {
    if regenerate {
        return match locale {
            Locale::ZhCn => {
                if turns_removed <= 1 {
                    "将撤回当前会话中的本轮回复并重新生成（不会新建会话）。".to_string()
                } else {
                    format!(
                        "将撤回当前会话中此轮及之后的 {turns_removed} 轮对话历史与模型上下文，并从此处重新生成（不会新建会话）。"
                    )
                }
            }
            Locale::ZhTw => {
                if turns_removed <= 1 {
                    "將撤回目前會話中的本輪回覆並重新產生（不會新建會話）。".to_string()
                } else {
                    format!(
                        "將撤回目前會話中此輪及之後的 {turns_removed} 輪對話歷史與模型上下文，並從此處重新產生（不會新建會話）。"
                    )
                }
            }
            _ => {
                if turns_removed <= 1 {
                    "Rewinds this turn and regenerates the response in-place (no new session)."
                        .to_string()
                } else {
                    format!(
                        "Rewinds {turns_removed} turns from this session and regenerates from this prompt in-place (no new session)."
                    )
                }
            }
        };
    }
    match locale {
        Locale::ZhCn => {
            if turns_removed <= 1 {
                "将撤回当前会话中的本轮对话历史与模型上下文（不会新建分支）。".to_string()
            } else {
                format!(
                    "将撤回当前会话中此轮及之后的 {turns_removed} 轮对话历史与模型上下文（不会新建分支）。"
                )
            }
        }
        Locale::ZhTw => {
            if turns_removed <= 1 {
                "將撤回目前會話中的本輪對話歷史與模型上下文（不會新建分支）。".to_string()
            } else {
                format!(
                    "將撤回目前會話中此輪及之後的 {turns_removed} 輪對話歷史與模型上下文（不會新建分支）。"
                )
            }
        }
        _ => {
            if turns_removed <= 1 {
                "Rewinds this turn from the current session history and model context (in-place, no new branch).".to_string()
            } else {
                format!(
                    "Rewinds {turns_removed} turns from the current session history and model context (in-place, no new branch)."
                )
            }
        }
    }
}

fn files_count_summary(locale: Locale, files: &[RewindFilePreview]) -> String {
    let restored = files
        .iter()
        .filter(|f| f.action == RewindFileAction::Restore)
        .count();
    let deleted = files
        .iter()
        .filter(|f| f.action == RewindFileAction::Delete)
        .count();
    let skipped = files
        .iter()
        .filter(|f| f.action == RewindFileAction::Skip)
        .count();
    let mut parts = Vec::new();
    if restored > 0 {
        parts.push(match locale {
            Locale::ZhCn => format!("恢复 {restored} 个"),
            Locale::ZhTw => format!("還原 {restored} 個"),
            _ => format!("restore {restored}"),
        });
    }
    if deleted > 0 {
        parts.push(match locale {
            Locale::ZhCn => format!("删除新建 {deleted} 个"),
            Locale::ZhTw => format!("刪除新建 {deleted} 個"),
            _ => format!("delete {deleted} new"),
        });
    }
    if skipped > 0 {
        parts.push(match locale {
            Locale::ZhCn => format!("跳过 {skipped} 个大/二进制文件"),
            Locale::ZhTw => format!("略過 {skipped} 個大/二進位檔案"),
            _ => format!("skip {skipped} binary/large"),
        });
    }
    parts.join(" · ")
}

/// Renders the centered Rewind & Edit modal over a dimming scrim.
pub fn render(
    locale: Locale,
    pending: &PendingRewind,
    affected_files: &[RewindFilePreview],
    actions: RewindModalActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let close_scrim = actions.close.clone();
    let close_x = actions.close.clone();
    let close_cancel = actions.close.clone();
    let toggle_files = actions.toggle_files.clone();
    let confirm_history_only = actions.confirm.clone();
    let confirm_edit = actions.confirm.clone();
    let confirm_regenerate = actions.confirm.clone();

    let has_files = !affected_files.is_empty();
    let rollback_checked = has_files && pending.rollback_files;

    let file_section = if has_files {
        let mut list = div()
            .id("rewind-files-list")
            .flex()
            .flex_col()
            .gap(px(3.0))
            .max_h(px(156.0))
            .overflow_y_scroll()
            .when(!rollback_checked, |el| el.opacity(0.45));

        for (idx, file) in affected_files.iter().enumerate() {
            let (badge_text, badge_color) = match file.action {
                RewindFileAction::Restore => {
                    (copy(locale, "Restore", "恢复", "還原"), tokens.accent)
                }
                RewindFileAction::Delete => {
                    (copy(locale, "Delete", "删除", "刪除"), tokens.status_error)
                }
                RewindFileAction::Skip => (copy(locale, "Skip", "跳过", "略過"), tokens.text_muted),
            };
            list = list.child(
                div()
                    .id(("rewind-file-row", idx))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .bg(tokens.surface_deep)
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(badge_color.opacity(0.14))
                            .child(
                                Label::new(badge_text)
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(badge_color),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .text_color(tokens.text_primary)
                            .child(file.path.clone()),
                    )
                    .when(file.insertions > 0 || file.deletions > 0, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    Label::new(SharedString::from(format!("+{}", file.insertions)))
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.diff_add_fg),
                                )
                                .child(
                                    Label::new(SharedString::from(format!("-{}", file.deletions)))
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.diff_del_fg),
                                ),
                        )
                    }),
            );
        }

        let hover_bg = tokens.tile_hover;
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(12.0))
            .rounded(px(ITEM_RADIUS))
            .bg(tokens.tile)
            .border_1()
            .border_color(if rollback_checked {
                tokens.accent.opacity(0.32)
            } else {
                tokens.border_subtle
            })
            .child(
                div()
                    .id("rewind-toggle-files")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .min_h(px(tokens.form_control_height()))
                    .p(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        if let Some(cb) = &toggle_files {
                            cb(window, cx);
                        }
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(16.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if rollback_checked {
                                tokens.accent
                            } else {
                                tokens.surface_deep
                            })
                            .border_1()
                            .border_color(if rollback_checked {
                                tokens.accent
                            } else {
                                tokens.border
                            })
                            .when(rollback_checked, |box_el| {
                                box_el.child(Icons::check(11.0, tokens.accent_fg))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                Label::new(copy(
                                    locale,
                                    "Also roll back workspace file changes",
                                    "同时撤回工作区文件改动",
                                    "同時撤回工作區檔案改動",
                                ))
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(SharedString::from(if rollback_checked {
                                    files_count_summary(locale, affected_files)
                                } else {
                                    copy(
                                        locale,
                                        "Unchecked: keep current workspace files, rewind chat history only",
                                        "已取消勾选：保留工作区当前文件改动，仅撤回会话历史",
                                        "已取消勾選：保留工作區目前檔案改動，僅撤回會話歷史",
                                    )
                                    .to_string()
                                }))
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(tokens.text_muted),
                            ),
                    ),
            )
            .child(list)
            .into_any_element()
    } else {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(ITEM_RADIUS))
            .bg(if tokens.is_steel() {
                tokens.surface_deep
            } else {
                tokens.tile
            })
            .border_1()
            .border_color(if tokens.is_steel() {
                tokens.border
            } else {
                tokens.border_subtle
            })
            .child(Icons::file(13.0, tokens.text_muted))
            .child(
                Label::new(copy(
                    locale,
                    "No recorded file mutations from this turn onward (only chat history will be rewound).",
                    "此轮及之后未记录工作区文件写入改动（仅撤回会话历史与上下文）。",
                    "此輪及之後未記錄工作區檔案寫入改動（僅撤回會話歷史與上下文）。",
                ))
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary),
            )
            .into_any_element()
    };

    let scrim_color = tokens.scrim;
    div()
        .id("rewind-modal-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            if let Some(cb) = &close_scrim {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("rewind-modal-card")
                .relative()
                .flex()
                .flex_col()
                .gap(px(crate::theme::FORM_ROW_GAP))
                .max_h_full()
                .overflow_y_scroll()
                .w_full()
                .max_w(px(500.0))
                .p(px(crate::theme::FORM_CARD_PADDING))
                .rounded(px(MODAL_RADIUS))
                .bg(tokens.surface)
                .border_1()
                .border_color(tokens.border)
                .shadow(tokens.shadow_dialog())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .pb(px(10.0))
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(9.0))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(26.0))
                                        .rounded(px(7.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(tokens.accent_tint)
                                        .child(Icons::undo(14.0, tokens.accent)),
                                )
                                .child(
                                    Label::new(if pending.regenerate {
                                        copy(
                                            locale,
                                            "Regenerate from this turn",
                                            "从此处重新生成",
                                            "從此處重新產生",
                                        )
                                    } else {
                                        copy(
                                            locale,
                                            "Rewind & edit message",
                                            "撤回并编辑消息",
                                            "撤回並編輯訊息",
                                        )
                                    })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(tokens.ui_text(TEXT_UI_PX + 1.0))
                                    .text_color(tokens.text_primary),
                                ),
                        )
                        .child(
                            Button::new("rewind-modal-close")
                                .w(px(crate::theme::CONTROL_COMPACT_PX))
                                .h(px(crate::theme::CONTROL_COMPACT_PX))
                                .icon(Icons::close(13.0, tokens.text_secondary))
                                .ghost()
                                .rounded(px(CARD_RADIUS))
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_x {
                                        cb(window, cx);
                                    }
                                })
                                .keyboard_focus_ring(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .overflow_hidden()
                        .rounded(px(ITEM_RADIUS))
                        .bg(tokens.surface_deep)
                        .border_1()
                        .border_color(tokens.border_subtle)
                        .child(div().flex_none().w(px(3.0)).bg(tokens.accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .px(px(10.0))
                                .py(px(8.0))
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary)
                                .child(pending.prompt_preview.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary)
                        .child(turns_summary(
                            locale,
                            pending.turns_removed,
                            pending.regenerate,
                        )),
                )
                .child(file_section)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .pt(px(10.0))
                        .border_t_1()
                        .border_color(tokens.border_subtle)
                        .child(
                            super::controls::form_action(Button::new("rewind-cancel"), tokens)
                                .label(copy(locale, "Cancel", "取消", "取消"))
                                .ghost()
                                .tab_stop(true)
                                .on_click(move |_, window, cx| {
                                    if let Some(cb) = &close_cancel {
                                        cb(window, cx);
                                    }
                                })
                                .keyboard_focus_ring(),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .when(!pending.regenerate, |el| {
                                    el.child(
                                        super::controls::form_action(
                                            Button::new("rewind-history-only"),
                                            tokens,
                                        )
                                        .icon(Icons::undo(12.0, tokens.text_secondary))
                                        .label(copy(
                                            locale,
                                            "Rewind only",
                                            "仅撤回历史",
                                            "僅撤回歷史",
                                        ))
                                        .outline()
                                        .tab_stop(true)
                                        .on_click(move |_, window, cx| {
                                            if let Some(cb) = &confirm_history_only {
                                                cb(false, window, cx);
                                            }
                                        })
                                        .keyboard_focus_ring(),
                                    )
                                    .child(
                                        super::controls::form_action(
                                            Button::new("rewind-and-edit"),
                                            tokens,
                                        )
                                        .icon(Icons::pencil(12.0, tokens.accent_fg))
                                        .label(copy(
                                            locale,
                                            "Rewind & edit",
                                            "撤回并编辑",
                                            "撤回並編輯",
                                        ))
                                        .primary()
                                        .tab_stop(true)
                                        .on_click(move |_, window, cx| {
                                            if let Some(cb) = &confirm_edit {
                                                cb(true, window, cx);
                                            }
                                        })
                                        .keyboard_focus_ring(),
                                    )
                                })
                                .when(pending.regenerate, |el| {
                                    el.child(
                                        super::controls::form_action(
                                            Button::new("rewind-and-regenerate"),
                                            tokens,
                                        )
                                        .icon(Icons::rotate_cw(12.0, tokens.accent_fg))
                                        .label(copy(locale, "Regenerate", "重新生成", "重新產生"))
                                        .primary()
                                        .tab_stop(true)
                                        .on_click(move |_, window, cx| {
                                            if let Some(cb) = &confirm_regenerate {
                                                cb(false, window, cx);
                                            }
                                        })
                                        .keyboard_focus_ring(),
                                    )
                                }),
                        ),
                )
                .with_animation("rewind-modal-in", crate::motion::surface_in(), |el, p| {
                    el.top(px(crate::motion::slide_up(p, 8.0)))
                        .opacity(crate::motion::settle_opacity(p))
                }),
        )
        .with_animation("rewind-scrim-in", crate::motion::pop_in(), move |el, p| {
            el.bg(scrim_color.opacity(crate::motion::fade(p)))
        })
}
