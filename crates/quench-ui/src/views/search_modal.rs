//! Centered `Ctrl+K` Search & Command Palette modal.
//!
//! Filters persisted sessions by title/workspace and surfaces quick workbench actions
//! (`New chat`, `New isolated Worktree session`, `Toggle left sidebar`, `Toggle Worktree & Files
//! drawer`, `Compact conversation context`, `Switch theme`, `Open Settings`).

use std::rc::Rc;

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{PaletteTarget as Target, SettingsTab, WorkbenchState};
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, MODAL_RADIUS, TEXT_MICRO_PX, TEXT_UI_PX, ThemeTokens,
};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{AnimationExt as _, ScrollHandle};
use gpui_kit::{
    App, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};

struct Row {
    section: TextKey,
    title: String,
    detail: String,
    target: Target,
    enabled: bool,
}

fn rows(state: &WorkbenchState) -> Vec<Row> {
    let locale = state.locale;
    let query = state.search_query.trim();
    let mut rows: Vec<Row> =
        WorkbenchState::filter_commands_for_locale(locale, query, state.worktree_available)
            .into_iter()
            .map(|cmd| Row {
                section: CommandsSection,
                title: cmd.label.into(),
                detail: cmd.shortcut.into(),
                target: Target::Command(cmd.action),
                enabled: cmd.enabled,
            })
            .collect();
    if !query.is_empty() {
        let needle = query.to_lowercase();
        for &(tab, section, keys) in SETTINGS {
            for &key in keys {
                let title = t(locale, key);
                if title.to_lowercase().contains(&needle)
                    || t(Locale::En, key).to_lowercase().contains(&needle)
                {
                    rows.push(Row {
                        section: Settings,
                        title: title.into(),
                        detail: t(locale, section).into(),
                        target: Target::Setting(tab, key),
                        enabled: true,
                    });
                }
            }
        }
    }
    for path in &state.file_hits {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        rows.push(Row {
            section: FilesSection,
            title: file.into(),
            detail: dir.into(),
            target: Target::File(path.clone()),
            enabled: true,
        });
    }
    for meta in state.filter_sessions(query).into_iter().take(6) {
        let mut tags = Vec::new();
        if let Some(branch) = &meta.worktree_branch {
            tags.push(branch.as_str())
        }
        if meta.parent_session_id.is_some() {
            tags.push(t(locale, WorkerBadge))
        }
        if meta.archived {
            tags.push(t(locale, ArchivedBadge))
        }
        rows.push(Row {
            section: ConversationsSection,
            title: i18n::session_title(locale, &meta.title).to_string(),
            detail: tags.join(" · "),
            target: Target::Session(meta.id.clone()),
            enabled: true,
        });
    }
    for hit in state.transcript_hits.iter().take(6) {
        if let Some(rec_idx) = hit.record_index {
            rows.push(Row {
                section: TranscriptMatchesSection,
                title: hit.snippet.clone(),
                detail: i18n::session_title(locale, &hit.title).to_string(),
                target: Target::TranscriptHit(hit.id.clone(), rec_idx),
                enabled: true,
            });
        }
    }
    rows
}

use TextKey::*;
const SETTINGS: &[(SettingsTab, TextKey, &[TextKey])] = &[
    (
        SettingsTab::Providers,
        TabProviders,
        &[
            SavedProfiles,
            DisplayName,
            ModelLabel,
            ApiBaseUrlLabel,
            ApiKeyLabel,
            TestConnection,
            MaxStepsLabel,
            ContextWindowLabel,
            AutoCompactPctLabel,
            ProviderHeadersLabel,
            McpServersLabel,
        ],
    ),
    (
        SettingsTab::Appearance,
        TabAppearance,
        &[ThemePaletteSection, LanguageSection, FontSizeSection],
    ),
    (
        SettingsTab::Tools,
        TabTools,
        &[
            ComputerUseLabel,
            ToolsPermissionsTitle,
            ToolsSubagentDepthTitle,
        ],
    ),
    (SettingsTab::Editor, TabEditor, &[EditorCommandLabel]),
    (SettingsTab::Shortcuts, TabShortcuts, &[ShortcutsTitle]),
];

fn selected(rows: &[Row], active: Option<&Target>) -> Option<usize> {
    rows.iter()
        .position(|r| r.enabled && Some(&r.target) == active)
        .or_else(|| rows.iter().position(|r| r.enabled))
}
pub(crate) fn current(state: &WorkbenchState) -> Option<Target> {
    let rows = rows(state);
    selected(&rows, state.selection.as_ref()).map(|i| rows[i].target.clone())
}
pub(crate) fn step(state: &mut WorkbenchState, delta: isize, scroll: &ScrollHandle) {
    let list = rows(state);
    let Some(mut i) = selected(&list, state.selection.as_ref()) else {
        return;
    };
    loop {
        i = (i as isize + delta).rem_euclid(list.len() as isize) as usize;
        if list[i].enabled {
            break;
        }
    }
    state.selection = Some(list[i].target.clone());
    let headers = 1 + list[..=i]
        .windows(2)
        .filter(|pair| pair[0].section != pair[1].section)
        .count();
    scroll.scroll_to_item(i + headers);
}

type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type Handler = Rc<dyn Fn(Target, &mut Window, &mut App)>;
pub(crate) struct SearchModalActions {
    pub close: Option<CloseHandler>,
    pub activate: Handler,
    pub highlight: Handler,
}

pub(crate) fn render(
    workbench: &WorkbenchState,
    search_input: Entity<InputState>,
    scroll: &ScrollHandle,
    actions: SearchModalActions,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let locale = workbench.locale;
    let list = rows(workbench);
    let active = selected(&list, workbench.selection.as_ref());
    let mut body = div()
        .id("search-modal-list")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .max_h(px(360.0))
        .overflow_y_scroll()
        .track_scroll(scroll);
    let mut last = None;
    if list.is_empty() {
        body = body.child(
            div()
                .p(px(12.))
                .text_color(tokens.text_muted)
                .child(t(locale, TextKey::NoMatchingResults)),
        );
    }
    for (index, row) in list.into_iter().enumerate() {
        if last != Some(row.section) {
            body = body.child(section_label(index, t(locale, row.section), tokens));
            last = Some(row.section);
        }
        let fg = if row.enabled {
            tokens.text_primary
        } else {
            tokens.text_muted
        };
        let icon = match row.target {
            Target::Command(_) => Icons::command(13., fg),
            Target::Setting(..) => Icons::settings(13., fg),
            Target::File(_) => Icons::file(13., fg),
            Target::Session(_) => Icons::folder(13., fg),
            Target::TranscriptHit(..) => Icons::search(13., fg),
        };
        let mut item = div()
            .id(("search-result", index))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(ITEM_RADIUS))
            .text_color(fg)
            .text_size(px(TEXT_UI_PX))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(row.title),
            )
            .child(
                div()
                    .max_w(px(210.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(TEXT_MICRO_PX))
                    .text_color(tokens.text_muted)
                    .child(row.detail),
            );
        if active == Some(index) {
            item = item.bg(tokens.tile_deep);
        }
        if row.enabled {
            let activate = actions.activate.clone();
            let highlight = actions.highlight.clone();
            let hover = row.target.clone();
            item = item
                .cursor_pointer()
                .on_mouse_move(move |_, window, cx| highlight(hover.clone(), window, cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    activate(row.target.clone(), window, cx)
                });
        } else {
            item = item.opacity(0.5)
        }
        body = body.child(item);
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
                .child(body)
                .with_animation("palette-in", crate::motion::surface_in(), |el, p| {
                    el.opacity(p).mt(px(-8. * (1. - p)))
                }),
        )
}

fn section_label(key: usize, title: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div().px(px(10.0)).pt(px(6.0)).pb(px(2.0)).child(
        Label::new(title)
            .id(SharedString::from(format!("search-sec-{key}")))
            .text_size(px(TEXT_MICRO_PX))
            .text_color(tokens.text_muted),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::BridgeEvent, state::CommandAction};

    #[test]
    fn palette_selection_tracks_visible_localized_rows_and_rejects_late_files() {
        let mut state = WorkbenchState::new("project", "model");
        state.locale = Locale::ZhCn;
        state.toggle_search();
        state.set_search_query("设置");
        assert_eq!(
            current(&state),
            Some(Target::Command(CommandAction::OpenSettings))
        );
        let old = state.search_revision;
        state.set_search_query("MCP");
        assert_eq!(
            current(&state),
            Some(Target::Setting(SettingsTab::Providers, McpServersLabel))
        );
        state.set_search_query("navigator");
        let response = |revision, root: &str| BridgeEvent::SearchResults {
            workspace: root.into(),
            revision,
            files: vec!["navigator.rs".into(), "navigator.md".into()],
        };
        state.apply_bridge_event(response(old, "project"));
        state.apply_bridge_event(response(state.search_revision, "elsewhere"));
        assert_eq!(current(&state), None);
        state.apply_bridge_event(response(state.search_revision, "project"));
        assert_eq!(current(&state), Some(Target::File("navigator.rs".into())));
        let scroll = ScrollHandle::default();
        step(&mut state, -1, &scroll);
        assert_eq!(current(&state), Some(Target::File("navigator.md".into())));
        step(&mut state, 1, &scroll);
        assert_eq!(current(&state), Some(Target::File("navigator.rs".into())));
        state.close_search();
        state.toggle_search();
        state.apply_bridge_event(response(old, "project"));
        assert!(state.file_hits.is_empty());
    }
}
