//! "Pick up where you left off" list on the empty Mist home screen.
//!
//! Frame contract: the list is projected once per index change. A repaint only compares an O(1)
//! stamp and reads the live status of at most [`HOME_RECENT_LIMIT`] rows, so its cost does not
//! depend on how many sessions exist. Nothing here animates, reads files or touches the store.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px};
use quench_core::{SessionId, SessionMeta};

use crate::i18n::Locale;
use crate::icons::Icons;
use crate::state::{IndexStamp, SidebarStatus, WorkbenchState};
use crate::theme::{ITEM_RADIUS, TEXT_BODY_PX, TEXT_SMALL_PX, ThemeTokens};

/// Most rows the home screen ever lists.
pub(crate) const HOME_RECENT_LIMIT: usize = 3;
const ROW_HEIGHT: f32 = 49.;
const HEADING_HEIGHT: f32 = 80.;

/// Rows that fit in `space` below the suggestion chips without clipping one.
pub(crate) fn rows_that_fit(space: f32) -> usize {
    let rows = ((space - HEADING_HEIGHT) / ROW_HEIGHT).floor().max(0.) as usize;
    rows.min(HOME_RECENT_LIMIT)
}

/// Display-ready row. Strings are shared, so handing one to a frame does not copy text.
#[derive(Clone)]
pub(crate) struct HomeRecent {
    index: usize,
    id: SessionId,
    title: SharedString,
    project: SharedString,
}

/// Cached projection of the most recently used conversations.
#[derive(Default)]
pub(crate) struct HomeRecents {
    key: Option<(IndexStamp, Option<SessionId>)>,
    rows: Vec<HomeRecent>,
    #[cfg(test)]
    rebuilds: usize,
}

impl HomeRecents {
    /// Returns the rows, walking the session index only when it changed.
    pub(crate) fn sync(&mut self, workbench: &WorkbenchState) -> &[HomeRecent] {
        let stamp = workbench.index_stamp();
        let active = workbench.active_session_id.as_ref();
        let fresh = self
            .key
            .as_ref()
            .is_some_and(|(known, owner)| *known == stamp && owner.as_ref() == active);
        if !fresh {
            self.rows = project(&workbench.sessions, active);
            self.key = Some((stamp, active.cloned()));
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        &self.rows
    }
}

fn project(sessions: &[SessionMeta], active: Option<&SessionId>) -> Vec<HomeRecent> {
    let mut top: Vec<usize> = Vec::with_capacity(HOME_RECENT_LIMIT + 1);
    for (index, meta) in sessions.iter().enumerate() {
        let untouched = meta.last_user_message_at_ms == 0
            && matches!(
                meta.title.as_str(),
                quench_core::session::DEFAULT_SESSION_TITLE | "新会话"
            );
        if meta.archived
            || untouched
            || active == Some(&meta.id)
            || !crate::state::is_main_conversation(meta)
        {
            continue;
        }
        let sent = meta.last_sent_at_ms();
        let slot = top.partition_point(|&other| sessions[other].last_sent_at_ms() >= sent);
        if slot < HOME_RECENT_LIMIT {
            top.insert(slot, index);
            top.truncate(HOME_RECENT_LIMIT);
        }
    }
    top.into_iter()
        .map(|index| {
            let meta = &sessions[index];
            HomeRecent {
                index,
                id: meta.id.clone(),
                title: SharedString::from(meta.title.clone()),
                project: meta
                    .primary_workspace
                    .file_name()
                    .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
                    .unwrap_or_default(),
            }
        })
        .collect()
}

fn copy(locale: Locale, zh: &'static str, tw: &'static str, en: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::ZhTw => tw,
        _ => en,
    }
}

/// Renders up to `limit` rows; conversations waiting for the user come first.
pub(crate) fn render_recents(
    locale: Locale,
    workbench: &WorkbenchState,
    recents: &[HomeRecent],
    limit: usize,
    on_open: super::sidebar::SessionCallback,
    tokens: &ThemeTokens,
    keyboard: bool,
) -> Option<gpui_kit::AnyElement> {
    let mut rows: Vec<(SidebarStatus, &HomeRecent, &SessionMeta)> = recents
        .iter()
        .filter_map(|row| {
            let meta = workbench.sessions.get(row.index)?;
            (meta.id == row.id).then(|| (workbench.session_status_for_meta(meta), row, meta))
        })
        .collect();
    rows.sort_by_key(|(status, ..)| *status != SidebarStatus::AwaitingApproval);
    rows.truncate(limit);
    if rows.is_empty() {
        return None;
    }
    let here = workbench.active_workspace_path();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    let mut list = div().w_full().flex().flex_col().pt(px(52.)).child(
        div()
            .pb(px(6.))
            .text_size(tokens.ui_text(TEXT_BODY_PX))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tokens.text_primary)
            .child(copy(
                locale,
                "接着上次继续",
                "接續上次",
                "Pick up where you left off",
            )),
    );
    for (position, (status, row, meta)) in rows.into_iter().enumerate() {
        let state = workbench.states.get(&row.id);
        let asks_about_file = state
            .and_then(|state| state.pending_approval.as_ref())
            .is_some_and(|request| matches!(request.kind, quench_core::ApprovalKind::Diff { .. }));
        let note: Option<(&'static str, gpui_kit::Hsla)> = match status {
            SidebarStatus::AwaitingApproval if asks_about_file => Some((
                copy(
                    locale,
                    "1 个文件等你确认",
                    "1 個檔案等你確認",
                    "1 file needs review",
                ),
                tokens.status_approval,
            )),
            SidebarStatus::AwaitingApproval => Some((
                copy(locale, "等你处理", "等你處理", "Needs you"),
                tokens.status_approval,
            )),
            SidebarStatus::Running => Some((
                copy(locale, "正在运行", "正在執行", "Running"),
                tokens.status_running,
            )),
            SidebarStatus::Error => Some((
                copy(locale, "上次出错", "上次出錯", "Failed"),
                tokens.status_error,
            )),
            SidebarStatus::Completed | SidebarStatus::Idle => None,
        };
        let age = super::mist::age_label(locale, now_ms, meta.last_sent_at_ms(), true);
        // Only sessions already in memory can report edits; nothing is loaded for this label.
        let edited = state.map_or(0, |state| {
            state
                .items
                .touched_files()
                .iter()
                .filter(|file| file.kind != crate::state::FileTouchKind::Read)
                .count()
        });
        let comma = if matches!(locale, Locale::ZhCn | Locale::ZhTw) {
            "，"
        } else {
            ", "
        };
        let detail = match note {
            Some((label, _)) => SharedString::from(label),
            None if edited > 0 => SharedString::from(match locale {
                Locale::ZhCn => format!("改了 {edited} 个文件{comma}{age}"),
                Locale::ZhTw => format!("改了 {edited} 個檔案{comma}{age}"),
                _ => format!("{edited} edited{comma}{age}"),
            }),
            None if row.project.is_empty() || meta.primary_workspace == here => {
                SharedString::from(age)
            }
            None => SharedString::from(format!("{}{comma}{age}", row.project)),
        };
        let open = on_open.clone();
        let id = row.id.clone();
        list = list.child(
            div()
                .w_full()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    super::controls::action_button(keyboard, ("home-recent", position))
                        .ghost()
                        .small()
                        .tab_stop(true)
                        .w_full()
                        .h(px(ROW_HEIGHT - 1.))
                        .px(px(0.))
                        .rounded(px(ITEM_RADIUS))
                        .accessibility_label(row.title.clone())
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .child(match note {
                                    Some((_, color)) => div()
                                        .flex_none()
                                        .size(px(10.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(div().size(px(8.)).rounded_full().bg(color)),
                                    None => div()
                                        .flex_none()
                                        .w(px(10.))
                                        .child(Icons::check(12., tokens.status_ok)),
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(tokens.ui_text(TEXT_BODY_PX))
                                        .text_color(tokens.text_primary)
                                        .child(row.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                        .text_color(
                                            note.map_or(tokens.text_muted, |(_, color)| color),
                                        )
                                        .when(note.is_some(), |label| {
                                            label.font_weight(FontWeight::MEDIUM)
                                        })
                                        .child(detail),
                                ),
                        )
                        .on_click(move |_, window, cx| open(id.clone(), window, cx)),
                ),
        );
    }
    Some(list.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, sent: u64) -> SessionMeta {
        let mut meta = SessionMeta::new(
            SessionId::new(id).unwrap(),
            format!("Task {id}"),
            "C:/work/demo",
            "model",
        );
        meta.last_user_message_at_ms = sent;
        meta
    }

    #[test]
    fn lists_the_three_latest_conversations_without_hidden_or_active_ones() {
        let mut archived = session("archived", 900);
        archived.archived = true;
        let mut worker = session("worker", 800);
        worker.parent_session_id = Some(SessionId::new("a").unwrap());
        let mut blank = session("blank", 0);
        blank.title = quench_core::session::DEFAULT_SESSION_TITLE.into();
        blank.created_at_ms = 950;
        let sessions = [
            session("a", 100),
            archived,
            session("b", 400),
            worker,
            session("current", 700),
            session("c", 300),
            blank,
            session("d", 200),
        ];
        let active = SessionId::new("current").unwrap();
        let ids: Vec<_> = project(&sessions, Some(&active))
            .iter()
            .map(|row| row.id.as_str().to_owned())
            .collect();
        assert_eq!(ids, ["b", "c", "d"]);
    }

    #[test]
    fn repaints_never_rescan_a_long_history() {
        let mut workbench = WorkbenchState::new("C:/work/demo", "model");
        workbench.sessions = (0..5_000)
            .map(|i| session(&format!("s{i}"), i as u64 + 1))
            .collect();
        let mut recents = HomeRecents::default();
        for _ in 0..240 {
            assert_eq!(recents.sync(&workbench)[0].id.as_str(), "s4999");
        }
        assert_eq!(recents.rebuilds, 1);

        workbench.sessions.push(session("newest", 9_000));
        assert_eq!(recents.sync(&workbench)[0].id.as_str(), "newest");
        assert_eq!(recents.rebuilds, 2);
    }

    #[test]
    fn short_windows_drop_whole_rows_instead_of_clipping() {
        assert_eq!(rows_that_fit(0.), 0);
        assert_eq!(rows_that_fit(HEADING_HEIGHT + ROW_HEIGHT - 1.), 0);
        assert_eq!(rows_that_fit(HEADING_HEIGHT + ROW_HEIGHT), 1);
        assert_eq!(rows_that_fit(900.), HOME_RECENT_LIMIT);
    }
}
