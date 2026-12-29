//! Centered `Ctrl+K` Search & Command Palette modal.
//!
//! Filters persisted sessions by title/workspace and surfaces quick workbench actions
//! (`New chat`, `New isolated Worktree session`, `Toggle left sidebar`, `Toggle Worktree & Files
//! drawer`, `Compact conversation context`, `Switch theme`, `Open Settings`).

use crate::views::controls::FocusVisibleButton as _;
use std::rc::Rc;

use crate::i18n::{self, Locale, TextKey, t};
use crate::icons::Icons;
use crate::state::{PaletteTarget as Target, SettingsTab, WorkbenchState};
use crate::theme::{ITEM_RADIUS, MODAL_RADIUS, TEXT_MICRO_PX, TEXT_UI_PX, ThemeTokens};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{AnimationExt as _, ScrollHandle};
use gpui_kit::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, px,
};

struct Row {
    section: Option<TextKey>,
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
                section: (cmd.action != crate::state::CommandAction::NewChat || !query.is_empty())
                    .then_some(CommandsSection),
                title: cmd.label.into(),
                detail: cmd.shortcut.into(),
                target: Target::Command(cmd.action),
                enabled: cmd.enabled,
            })
            .collect();
    if !query.is_empty() {
        let exact = t_matches_exact(query);
        let tabs = matching_settings_destinations(query, locale);
        let add_tab = |tab: SettingsTab| Row {
            section: Some(Settings),
            title: t(locale, tab.text_key()).into(),
            detail: t(locale, tab.group().text_key()).into(),
            target: Target::Setting(tab, tab.text_key()),
            enabled: true,
        };
        // An exact page name opens the page. Otherwise put actual controls before broad
        // page-level keyword hits so Enter takes you to the setting, not just its department.
        rows.extend(
            tabs.iter()
                .copied()
                .filter(|tab| exact(locale, tab.text_key()))
                .map(add_tab),
        );
        let matching_fields = || matching_setting_fields(query, locale);
        for (tab, key) in matching_fields()
            .filter(|(_, key)| exact(locale, *key))
            .chain(matching_fields().filter(|(_, key)| !exact(locale, *key)))
        {
            // A localized heading may have the same spelling as the destination name.
            if tab.text_key() == key || same_setting_label(locale, key, tab.text_key()) {
                continue;
            }
            rows.push(Row {
                section: Some(Settings),
                title: t(locale, key).into(),
                detail: t(locale, tab.text_key()).into(),
                target: Target::Setting(tab, key),
                enabled: true,
            });
        }
        rows.extend(
            tabs.into_iter()
                .filter(|tab| !exact(locale, tab.text_key()))
                .map(add_tab),
        );
    }
    for path in &state.file_hits {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        rows.push(Row {
            section: Some(FilesSection),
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
            section: Some(ConversationsSection),
            title: i18n::session_title(locale, &meta.title).to_string(),
            detail: tags.join(" · "),
            target: Target::Session(meta.id.clone()),
            enabled: true,
        });
    }
    for hit in state.transcript_hits.iter().take(6) {
        if let Some(rec_idx) = hit.record_index {
            rows.push(Row {
                section: Some(TranscriptMatchesSection),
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
const SETTING_FIELDS: &[(SettingsTab, &[TextKey])] = &[
    (
        SettingsTab::Appearance,
        &[
            ThemePaletteSection,
            LanguageSection,
            FontSizeSection,
            SettingsInterfaceTextSize,
            SettingsInterfaceFont,
            SettingsReplyFontFamily,
            SettingsCodeFontFamily,
            SettingsReplySize,
            SettingsPromptTextSize,
            SettingsSidebarRecentCount,
            SettingsSidebarIndicators,
            SettingsSidebarTimestamps,
            SettingsSidebarModules,
            ImportSession,
            SettingsSidebarModuleVersion,
            SettingsSidebarModuleReset,
        ],
    ),
    (
        SettingsTab::Conversation,
        &[
            ShowThinkingLabel,
            SettingsAutoCollapseThinking,
            DialogueRunningProcess,
            DialogueFollowLiveItems,
            DialogueToolDurations,
            DialogueChangedFiles,
            DialogueTurnStats,
            SettingsContextUsage,
            SettingsContextDisplay,
            SettingsTranscriptDisplay,
            #[cfg(windows)]
            SettingsTranscriptLinkTarget,
            SettingsEnterToSend,
        ],
    ),
    (
        SettingsTab::Shortcuts,
        &[ShortcutsTitle, SettingsResetAllShortcuts],
    ),
    (
        SettingsTab::Voice,
        &[
            VoiceTitle,
            VoiceUseLocalLabel,
            VoiceSttModelLabel,
            VoiceLanguageLabel,
            SettingsVoiceMicrophone,
            SettingsVoiceProvider,
        ],
    ),
    (
        SettingsTab::Ai,
        &[
            DefaultAgentModeLabel,
            PermissionLabel,
            SessionAutoArchiveLabel,
            ComputerUseLabel,
            ToolsPermissionsTitle,
        ],
    ),
    (
        SettingsTab::Providers,
        &[
            SavedProfiles,
            DisplayName,
            ModelLabel,
            ApiBaseUrlLabel,
            ApiKeyLabel,
            TestConnection,
        ],
    ),
    (
        SettingsTab::Instructions,
        &[
            GlobalInstructionsLabel,
            ProjectInstructionsTitle,
            ProjectMemoryTitle,
            SaveMemory,
        ],
    ),
    (
        SettingsTab::Mcp,
        &[McpServersLabel, McpCommandOrUrlLabel, McpRawJsonToggle],
    ),
    (
        SettingsTab::Subagents,
        &[
            ToolsSubagentDepthTitle,
            AddSubagent,
            SubagentModelLabel,
            SubagentFallbackLabel,
        ],
    ),
    (
        SettingsTab::Network,
        &[
            NetworkProxyTitle,
            ProxyUrlLabel,
            LanWebUiTitle,
            StorageCleanupTitle,
            NotificationsTitle,
        ],
    ),
    (
        SettingsTab::Info,
        &[
            UpdatesTitle,
            CheckUpdatesBtn,
            AgentGuideTitle,
            AgentGuideReview,
        ],
    ),
    (SettingsTab::Automation, &[ScheduledTasksTitle]),
    (SettingsTab::Editor, &[EditorCommandLabel]),
];

fn t_matches_exact(query: &str) -> impl Fn(Locale, TextKey) -> bool {
    let needle = query.trim().to_lowercase();
    move |locale, key| {
        [locale, Locale::En]
            .into_iter()
            .any(|lang| t(lang, key).to_lowercase() == needle)
    }
}

fn same_setting_label(locale: Locale, a: TextKey, b: TextKey) -> bool {
    t(locale, a).eq_ignore_ascii_case(t(locale, b))
}

fn matching_setting_fields(
    query: &str,
    locale: Locale,
) -> impl Iterator<Item = (SettingsTab, TextKey)> {
    let needle = query.trim().to_lowercase();
    SETTING_FIELDS.iter().copied().flat_map(move |(tab, keys)| {
        let needle = needle.clone();
        keys.iter().copied().filter_map(move |key| {
            (!needle.is_empty()
                && [locale, Locale::En]
                    .into_iter()
                    .any(|lang| t(lang, key).to_lowercase().contains(&needle)))
            .then_some((tab, key))
        })
    })
}

/// Filters the settings rail by localized page names, aliases, or control labels.
pub(super) fn matching_settings_destinations(query: &str, locale: Locale) -> Vec<SettingsTab> {
    let page_hits = SettingsTab::matching_tabs(query, locale);
    let field_hits: Vec<_> = matching_setting_fields(query, locale)
        .map(|(tab, _)| tab)
        .collect();
    SettingsTab::ALL
        .into_iter()
        .filter(|tab| page_hits.contains(tab) || field_hits.contains(tab))
        .collect()
}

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
    scroll.scroll_to_item(visual_row_index(&list, i));
}

/// Translate a selectable row to its position in the rendered scroll body.
fn visual_row_index(rows: &[Row], row_index: usize) -> usize {
    let mut section = None;
    let mut headers = 0;
    for row in &rows[..=row_index] {
        if row.section != section {
            section = row.section;
            headers += usize::from(section.is_some());
        }
    }
    row_index + headers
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
    viewport_height: f32,
) -> impl IntoElement {
    let locale = workbench.locale;
    let top = viewport_height * 0.16;
    let list = rows(workbench);
    let active = selected(&list, workbench.selection.as_ref());
    let mut body = div()
        .id("search-modal-list")
        .flex()
        .flex_col()
        .min_h(px(0.))
        .max_h(px((viewport_height - top - 154.).clamp(80., 326.)))
        .overflow_y_scroll()
        .track_scroll(scroll);
    let mut last = None;
    if list.is_empty() {
        body = body.child(
            div()
                .py(px(28.))
                .px(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .text_color(tokens.text_secondary)
                .child(Icons::search(20., tokens.text_secondary))
                .child(t(locale, TextKey::NoMatchingResults)),
        );
    }
    for (index, row) in list.into_iter().enumerate() {
        if last != row.section {
            if let Some(section) = row.section {
                body = body.child(section_label(index, t(locale, section), tokens));
            }
            last = row.section;
        }
        let fg = if row.enabled {
            tokens.text_primary
        } else {
            tokens.text_muted
        };
        let selected = active == Some(index);
        let is_command = matches!(row.target, Target::Command(_));
        let icon_color = if selected { tokens.accent } else { fg };
        let icon = match row.target {
            Target::Command(crate::state::CommandAction::NewChat) => Icons::plus(13., icon_color),
            Target::Command(_) => Icons::settings_2(13., icon_color),
            Target::Setting(..) => Icons::settings(13., icon_color),
            Target::File(_) => Icons::file(13., icon_color),
            Target::Session(_) => Icons::folder(13., icon_color),
            Target::TranscriptHit(..) => Icons::search(13., icon_color),
        };
        let label = if row.detail.is_empty() {
            row.title.clone()
        } else {
            format!("{} · {}", row.title, row.detail)
        };
        let target = row.target;
        let hover = target.clone();
        let activate = actions.activate.clone();
        let highlight = actions.highlight.clone();
        let tile = Button::new(("search-result", index))
            .ghost()
            .relative()
            .w_full()
            .flex_none()
            .h(px(tokens.form_control_height()))
            .rounded(px(ITEM_RADIUS))
            .selected(selected)
            .tab_stop(false)
            .disabled(!row.enabled)
            .accessibility_label(SharedString::from(label))
            .when(selected, |el| {
                el.bg(tokens.active).child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(8.0))
                        .w(px(3.0))
                        .h(px(20.0))
                        .rounded_r(px(2.0))
                        .bg(tokens.accent),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(9.))
                    .text_color(fg)
                    .text_size(tokens.ui_text(TEXT_UI_PX))
                    .child(
                        div()
                            .flex_none()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(if selected {
                                tokens.accent_tint
                            } else {
                                tokens.tile
                            })
                            .child(icon),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(row.title),
                    )
                    .children((!row.detail.is_empty()).then(|| {
                        let detail_el = div()
                            .max_w(px(174.))
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary)
                            .child(row.detail);
                        if is_command {
                            div()
                                .flex_none()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(tokens.surface_deep)
                                .border_1()
                                .border_color(tokens.border_subtle)
                                .child(detail_el)
                                .into_any_element()
                        } else {
                            detail_el.into_any_element()
                        }
                    })),
            )
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                activate(target.clone(), window, cx)
            })
            .keyboard_focus_ring();
        let item = div()
            .id(("search-result-hit", index))
            .debug_selector(move || format!("palette-pointer-row-{index}"))
            .flex_none()
            .when(row.enabled, |el| {
                // Only crossing into a result changes pointer selection. Moving inside it
                // should not keep updating the workbench or steal a keyboard selection.
                el.on_hover(move |over, window, cx| {
                    if *over {
                        highlight(hover.clone(), window, cx);
                    }
                })
            })
            .child(tile);
        body = body.child(item);
    }
    let close_scrim = actions.close.clone();
    let close_key = actions.close;

    let scrim_color = tokens.scrim;
    div()
        .id("search-modal-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_start()
        .justify_center()
        .pt(px(top))
        .px(px(16.))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            if let Some(cb) = &close_scrim {
                cb(window, cx);
            }
        })
        .child(
            div()
                .id("search-modal")
                .relative()
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(620.))
                .p(px(12.))
                .rounded(px(MODAL_RADIUS))
                .bg(tokens.surface)
                .shadow(tokens.shadow_dialog())
                .border_1()
                .border_color(tokens.border)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .min_h(px(44.))
                        .px(px(10.))
                        .mb(px(7.))
                        .rounded(px(9.))
                        .border_1()
                        .border_color(if tokens.is_steel() {
                            tokens.border
                        } else {
                            tokens.border_subtle
                        })
                        .bg(tokens.surface_deep)
                        .child(Icons::search(16., tokens.text_secondary))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&search_input).appearance(false).small()),
                        )
                        .child(
                            Button::new("search-escape")
                                .ghost()
                                .xsmall()
                                .tab_stop(false)
                                .label("Esc")
                                .accessibility_label(t(locale, Cancel))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(close) = &close_key {
                                        close(window, cx);
                                    }
                                })
                                .keyboard_focus_ring(),
                        ),
                )
                .child(body)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .mt(px(7.))
                        .px(px(9.))
                        .pt(px(7.))
                        .pb(px(1.))
                        .border_t_1()
                        .border_color(tokens.border_subtle)
                        .text_color(tokens.text_secondary)
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .child("↑  ↓")
                        .child("↵  Enter"),
                )
                .with_animation("palette-in", crate::motion::surface_in(), |el, p| {
                    el.opacity(crate::motion::settle_opacity(p))
                }),
        )
        .with_animation("palette-scrim-in", crate::motion::pop_in(), move |el, p| {
            el.bg(scrim_color.opacity(crate::motion::fade(p)))
        })
}

fn section_label(key: usize, title: &'static str, tokens: &ThemeTokens) -> impl IntoElement {
    div().flex_none().px(px(10.0)).pt(px(7.)).pb(px(4.)).child(
        Label::new(title)
            .id(SharedString::from(format!("search-sec-{key}")))
            .text_size(tokens.ui_text(TEXT_MICRO_PX))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tokens.text_secondary),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::BridgeEvent, state::CommandAction};

    #[cfg(feature = "ui-test-support")]
    #[gpui_kit::test]
    fn palette_hover_is_edge_triggered_and_does_not_move_results(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext as _, Context, Render};
        use std::{cell::Cell, time::Duration};

        struct PaletteScene {
            input: Entity<InputState>,
            entered: Rc<Cell<usize>>,
        }

        impl Render for PaletteScene {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let entered = self.entered.clone();
                let mut state = WorkbenchState::new("project", "model");
                state.worktree_available = true;
                state.toggle_search();
                div().relative().size_full().child(super::render(
                    &state,
                    self.input.clone(),
                    &ScrollHandle::new(),
                    SearchModalActions {
                        close: None,
                        activate: Rc::new(|_, _, _| {}),
                        highlight: Rc::new(move |_, _, _| entered.set(entered.get() + 1)),
                    },
                    &ThemeTokens::for_mode(crate::state::UiThemeMode::PiDark),
                    600.,
                ))
            }
        }

        cx.update(gpui_kit::init);
        for reduced in [false, true] {
            let entered = Rc::new(Cell::new(0));
            let recorder = entered.clone();
            let (_, v) = cx.add_window_view(move |w, cx| {
                cx.set_reduce_motion(reduced);
                let view = cx.new(|cx| PaletteScene {
                    input: cx.new(|cx| InputState::new(w, cx)),
                    entered: recorder,
                });
                gpui_kit::base::Root::new(view, w, cx)
            });
            v.simulate_resize(gpui_kit::size(px(800.), px(600.)));
            v.update(|w, cx| w.draw(cx).clear(cx));
            let row = v.debug_bounds("palette-pointer-row-0").unwrap();
            v.simulate_mouse_move(row.center(), None, Default::default());
            assert_eq!(entered.get(), 1);
            // Sample inside one result at 240 Hz intervals including the entrance.
            // This verifies hit geometry, not the host monitor's rendered frame rate.
            for i in 1..=50 {
                v.executor().advance_clock(Duration::from_micros(4167));
                let x = if i % 2 == 0 {
                    row.left() + px(4.)
                } else {
                    row.right() - px(4.)
                };
                v.simulate_mouse_move(gpui_kit::point(x, row.center().y), None, Default::default());
                v.update(|w, cx| w.draw(cx).clear(cx));
                assert_eq!(row, v.debug_bounds("palette-pointer-row-0").unwrap());
                assert_eq!(entered.get(), 1);
            }
            let next = v.debug_bounds("palette-pointer-row-1").unwrap();
            v.simulate_mouse_move(next.center(), None, Default::default());
            assert_eq!(entered.get(), 2);
        }
    }

    #[test]
    fn empty_palette_has_an_ungrouped_new_chat_action_without_a_duplicate() {
        let state = WorkbenchState::new("project", "model");
        let list = rows(&state);
        assert!(matches!(
            list.first(),
            Some(Row {
                section: None,
                target: Target::Command(CommandAction::NewChat),
                ..
            })
        ));
        assert_eq!(
            list.iter()
                .filter(|row| row.target == Target::Command(CommandAction::NewChat))
                .count(),
            1,
        );
    }

    #[test]
    fn palette_scroll_counts_only_headers_that_render() {
        let mut state = WorkbenchState::new("project", "model");
        let list = rows(&state);
        assert!(list.len() > 2);
        assert_eq!(visual_row_index(&list, 0), 0);
        assert_eq!(visual_row_index(&list, 1), 2);
        assert_eq!(visual_row_index(&list, 2), 3);
        state.locale = Locale::En;
        state.set_search_query("Show thinking process");
        let list = rows(&state);
        assert!(list[0].section.is_some());
        assert_eq!(visual_row_index(&list, 0), 1);
    }

    #[test]
    fn exact_setting_match_precedes_its_broad_page_hit() {
        let mut state = WorkbenchState::new("project", "model");
        state.toggle_search();
        state.locale = Locale::En;
        state.set_search_query("Show thinking process");
        assert_eq!(
            current(&state),
            Some(Target::Setting(
                SettingsTab::Conversation,
                ShowThinkingLabel
            )),
        );
        state.set_search_query("MCP");
        assert_eq!(
            current(&state),
            Some(Target::Setting(SettingsTab::Mcp, McpTab))
        );
    }

    #[test]
    fn settings_rail_filters_by_visible_control_labels_including_translations() {
        for (locale, key, tab) in [
            (Locale::ZhCn, CheckUpdatesBtn, SettingsTab::Info),
            (Locale::De, ProxyUrlLabel, SettingsTab::Network),
            (Locale::Fr, VoiceSttModelLabel, SettingsTab::Voice),
        ] {
            assert!(matching_settings_destinations(t(locale, key), locale).contains(&tab));
        }
        assert!(matching_settings_destinations("qq-no-matching-setting", Locale::ZhCn).is_empty());
    }

    #[test]
    fn retired_pages_and_fields_do_not_appear_in_either_settings_search() {
        for retired in [
            SettingsSidebarModuleRecentNew,
            SettingsSidebarModuleNewTask,
            SettingsSidebarModuleScheduled,
            SettingsSidebarModuleProjects,
            SettingsSidebarModuleProjectsAdd,
            SettingsSidebarModuleProjectNew,
        ] {
            assert!(
                !SETTING_FIELDS
                    .iter()
                    .any(|(_, keys)| keys.contains(&retired))
            );
        }
        for locale in [Locale::En, Locale::ZhCn] {
            let mut state = WorkbenchState::new("project", "model");
            state.locale = locale;
            state.toggle_search();
            for key in [
                SettingsCloudSync,
                SettingsRemoteHosts,
                EncryptedSyncTitle,
                SyncPassphraseLabel,
                AddRemoteHost,
                SettingsSidebarRunningBadge,
                SettingsSidebarModulePinned,
                SettingsSidebarModuleRecentSort,
            ] {
                let query = t(locale, key);
                assert!(
                    matching_settings_destinations(query, locale).is_empty(),
                    "{query}"
                );
                state.set_search_query(query);
                assert!(
                    !rows(&state)
                        .into_iter()
                        .any(|row| matches!(row.target, Target::Setting(..))),
                    "{query}"
                );
            }
        }
    }

    #[test]
    fn palette_results_follow_the_regrouped_settings() {
        let mut state = WorkbenchState::new("project", "model");
        state.toggle_search();
        state.locale = Locale::ZhCn;
        for (query, tab, key) in [
            ("Whisper", SettingsTab::Voice, SettingsVoice),
            (
                "show thinking",
                SettingsTab::Conversation,
                ShowThinkingLabel,
            ),
        ] {
            state.set_search_query(query);
            assert!(
                rows(&state)
                    .into_iter()
                    .any(|row| row.target == Target::Setting(tab, key)),
                "missing setting or destination for {query}",
            );
        }
    }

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
            Some(Target::Setting(SettingsTab::Mcp, McpTab))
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
