//! A compact progress strip for the agent's todo list.
//!
//! The `todo` tool replaces the entire list. The checklist derives its count and rows
//! from that one snapshot. Only the local disclosure and scroll position are UI state.
//!
//! Rendering rules that matter:
//!
//! * **Nothing renders when the list is empty** — the strip must not reserve space in a
//!   chat that never used the tool.
//! * **The in-progress item is always visible**, even when it falls outside
//!   [`MAX_VISIBLE_TODOS`], because that is the one row a reader is looking for.
//! * **Counts come from the list, not from separate state**, so the header can never
//!   disagree with the rows underneath it.

use crate::views::controls::FocusVisibleButton as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{
    App, FontWeight, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
    relative,
};
use quench_core::{TodoItem, TodoStatus};

use crate::i18n::{self, Locale};
use crate::icons::Icons;
use crate::theme::{CARD_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, ThemeTokens};

pub(super) fn work_words(locale: Locale) -> [&'static str; 10] {
    match locale {
        Locale::En => [
            "Delegated work",
            "settled",
            "Queued",
            "Running",
            "Needs approval",
            "Report returned",
            "Limit reached",
            "Failed",
            "Cancelled",
            "Unconfirmed after reconnect",
        ],
        Locale::ZhCn => [
            "委派任务",
            "已结束",
            "排队中",
            "运行中",
            "需要审批",
            "已返回报告",
            "达到限制",
            "失败",
            "已取消",
            "重连后未确认",
        ],
        Locale::ZhTw => [
            "委派工作",
            "已結束",
            "排隊中",
            "執行中",
            "需要核准",
            "已回報",
            "已達上限",
            "失敗",
            "已取消",
            "重新連線後未確認",
        ],
        Locale::Ja => [
            "委任タスク",
            "終了",
            "待機中",
            "実行中",
            "承認待ち",
            "報告済み",
            "上限到達",
            "失敗",
            "キャンセル",
            "再接続後未確認",
        ],
        Locale::Ko => [
            "위임 작업",
            "종료",
            "대기 중",
            "실행 중",
            "승인 필요",
            "보고서 반환",
            "한도 도달",
            "실패",
            "취소됨",
            "재연결 후 미확인",
        ],
        Locale::De => [
            "Delegierte Aufgaben",
            "beendet",
            "Wartend",
            "Läuft",
            "Freigabe nötig",
            "Bericht zurück",
            "Limit erreicht",
            "Fehlgeschlagen",
            "Abgebrochen",
            "Nach Neustart unbestätigt",
        ],
        Locale::Es => [
            "Tareas delegadas",
            "finalizadas",
            "En cola",
            "En curso",
            "Requiere aprobación",
            "Informe recibido",
            "Límite alcanzado",
            "Fallida",
            "Cancelada",
            "Sin confirmar tras reconectar",
        ],
        Locale::Fr => [
            "Tâches déléguées",
            "terminées",
            "En attente",
            "En cours",
            "Approbation requise",
            "Rapport reçu",
            "Limite atteinte",
            "Échec",
            "Annulée",
            "Non confirmée après reconnexion",
        ],
        Locale::PtBr => [
            "Tarefas delegadas",
            "encerradas",
            "Na fila",
            "Em execução",
            "Aprovação necessária",
            "Relatório recebido",
            "Limite atingido",
            "Falhou",
            "Cancelada",
            "Não confirmada após reconectar",
        ],
    }
}

/// How many todo rows the strip shows before it collapses into "+N more".
pub const MAX_VISIBLE_TODOS: usize = 3;

/// One row of the strip: the marker, the text and the colour it is drawn in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoRow {
    /// `[ ]` / `[~]` / `[x]`.
    pub marker: String,
    pub index: usize,
    pub status: TodoStatus,
    /// Item text, single line.
    pub text: String,
    /// Whether the row is the one currently being worked on.
    pub in_progress: bool,
    /// Whether the row is finished.
    pub completed: bool,
}

/// Builds the visible rows plus the count of rows that did not fit.
///
/// Keep the author's order. If only a subset fits, prioritize active/blocked work within that order.
pub fn visible_rows(todos: &[TodoItem], max: usize) -> (Vec<TodoRow>, usize) {
    build_rows(todos, max, false)
}

fn build_rows(todos: &[TodoItem], max: usize, expanded: bool) -> (Vec<TodoRow>, usize) {
    if todos.is_empty() || max == 0 {
        return (Vec::new(), todos.len());
    }

    // The expanded plan never moves a task just because its status changed. When a
    // preview cannot fit all rows, select the most actionable subset, then restore
    // the author's ordering within it.
    let shown = todos.len().min(max);
    let mut chosen: Vec<_> = (0..todos.len()).collect();
    if !expanded && shown < todos.len() {
        chosen.sort_by_key(|i| match todos[*i].status {
            TodoStatus::InProgress => 0,
            TodoStatus::Blocked => 1,
            TodoStatus::Pending => 2,
            TodoStatus::Completed | TodoStatus::Cancelled => 3,
        });
        chosen.truncate(shown);
        chosen.sort_unstable();
    }
    let rows = chosen
        .into_iter()
        .take(shown)
        .map(|index| {
            let item = &todos[index];
            TodoRow {
                index,
                status: item.status,
                marker: item.status.marker().to_owned(),
                text: if expanded {
                    item.content.clone()
                } else {
                    single_line(&item.content)
                },
                in_progress: item.status == TodoStatus::InProgress,
                completed: item.status == TodoStatus::Completed,
            }
        })
        .collect();
    (rows, todos.len().saturating_sub(shown))
}

/// Collapses every whitespace run into one space so a row can never grow tall.
fn single_line(text: &str) -> String {
    // The list repaints while the agent is streaming. Never normalize or shape a
    // megabyte-long path for a 1-line summary; expanded rows keep the original.
    const PREVIEW: usize = 240;
    let mut chars = text.trim_start().chars();
    let mut out = String::with_capacity(64);
    let mut previous_space = false;
    for _ in 0..PREVIEW {
        let Some(ch) = chars.next() else {
            return out.trim_end().to_owned();
        };
        if ch.is_whitespace() {
            if !previous_space {
                out.push(' ');
            }
            previous_space = true;
        } else {
            out.push(ch);
            previous_space = false;
        }
    }
    if chars.next().is_some() {
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// Header text such as `已完成 2/5` / `2/5 done`.
pub fn summary_label(locale: Locale, todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return String::new();
    }
    let p = Progress::new(todos);
    if p.denominator() == 0 {
        plan_words(locale)[12].into()
    } else {
        i18n::fmt_todo_summary(locale, p.done, p.denominator())
    }
}

type PlanWords = [&'static str; 14];
fn plan_words(locale: Locale) -> PlanWords {
    match locale {
        Locale::En => [
            "Model checklist",
            "Pending",
            "In progress",
            "Blocked",
            "Completed",
            "Cancelled",
            "Turn finished · unconfirmed",
            "Turn stopped · unfinished",
            "Turn failed · unfinished",
            "Awaiting approval",
            "Retrying",
            "Not running · last recorded plan",
            "All cancelled",
            "Last marked in progress",
        ],
        Locale::ZhCn => [
            "模型任务清单",
            "待开始",
            "进行中",
            "受阻",
            "已完成",
            "已取消",
            "本轮已结束 · 未确认",
            "本轮已停止 · 未完成",
            "本轮失败 · 未完成",
            "等待审批",
            "等待重试",
            "未在运行 · 最近的清单",
            "全部已取消",
            "上次标记为进行中",
        ],
        Locale::ZhTw => [
            "模型工作清單",
            "待開始",
            "進行中",
            "受阻",
            "已完成",
            "已取消",
            "本回合已結束 · 未確認",
            "本回合已停止 · 未完成",
            "本回合失敗 · 未完成",
            "等待核准",
            "等待重試",
            "未在執行 · 最近的清單",
            "全部已取消",
            "上次標示為進行中",
        ],
        Locale::Ja => [
            "モデルのチェックリスト",
            "未着手",
            "進行中",
            "ブロック中",
            "完了",
            "取消済み",
            "ターン終了 · 未確認",
            "ターン停止 · 未完了",
            "ターン失敗 · 未完了",
            "承認待ち",
            "再試行中",
            "停止中 · 最後の記録",
            "すべて取消済み",
            "前回は進行中",
        ],
        Locale::Ko => [
            "모델 작업 목록",
            "대기",
            "진행 중",
            "차단됨",
            "완료",
            "취소",
            "턴 종료 · 미확인",
            "턴 중단 · 미완료",
            "턴 실패 · 미완료",
            "승인 대기",
            "재시도 중",
            "실행 안 함 · 마지막 기록",
            "모두 취소됨",
            "마지막 기록: 진행 중",
        ],
        Locale::De => [
            "Modell-Checkliste",
            "Offen",
            "In Arbeit",
            "Blockiert",
            "Erledigt",
            "Abgebrochen",
            "Runde beendet · unbestätigt",
            "Runde gestoppt · offen",
            "Runde fehlgeschlagen · offen",
            "Wartet auf Freigabe",
            "Neuer Versuch",
            "Nicht aktiv · letzter Plan",
            "Alle abgebrochen",
            "Zuletzt in Arbeit",
        ],
        Locale::Es => [
            "Plan del modelo",
            "Pendiente",
            "En curso",
            "Bloqueado",
            "Completado",
            "Cancelado",
            "Turno terminado · sin confirmar",
            "Turno detenido · pendiente",
            "Turno fallido · pendiente",
            "Esperando aprobación",
            "Reintentando",
            "Inactivo · último plan",
            "Todo cancelado",
            "Antes en curso",
        ],
        Locale::Fr => [
            "Plan du modèle",
            "En attente",
            "En cours",
            "Bloqué",
            "Terminé",
            "Annulé",
            "Tour terminé · non confirmé",
            "Tour arrêté · inachevé",
            "Échec du tour · inachevé",
            "En attente d’approbation",
            "Nouvel essai",
            "Inactif · dernier plan",
            "Tout annulé",
            "Précédemment en cours",
        ],
        Locale::PtBr => [
            "Plano do modelo",
            "Pendente",
            "Em andamento",
            "Bloqueado",
            "Concluído",
            "Cancelado",
            "Turno encerrado · não confirmado",
            "Turno interrompido · pendente",
            "Turno com falha · pendente",
            "Aguardando aprovação",
            "Tentando novamente",
            "Inativo · último plano",
            "Tudo cancelado",
            "Antes em andamento",
        ],
    }
}

/// Content ownership and item statuses are independent: a finished model turn is
/// not evidence that a pending item was done, nor is a cancelled item a success.
#[derive(Default)]
struct Progress {
    done: usize,
    pending: usize,
    working: usize,
    blocked: usize,
    cancelled: usize,
}
impl Progress {
    fn new(items: &[TodoItem]) -> Self {
        let mut p = Self::default();
        for item in items {
            match item.status {
                TodoStatus::Pending => p.pending += 1,
                TodoStatus::InProgress => p.working += 1,
                TodoStatus::Completed => p.done += 1,
                TodoStatus::Blocked => p.blocked += 1,
                TodoStatus::Cancelled => p.cancelled += 1,
            }
        }
        p
    }
    fn denominator(&self) -> usize {
        self.done + self.pending + self.working + self.blocked
    }
    fn phase(&self, owner: crate::state::ChecklistContext) -> (&'static str, usize) {
        use crate::state::ChecklistContext as C;
        if self.denominator() == 0 {
            return ("cancelled", 12);
        }
        if self.done == self.denominator() {
            return ("done", 4);
        }
        match owner {
            C::Completed => ("partial-finished", 6),
            C::Stopped => ("partial-stopped", 7),
            C::Failed => ("partial-failed", 8),
            C::Waiting => ("waiting", 9),
            C::Retrying => ("retrying", 10),
            _ if self.blocked > 0 && self.working == 0 => ("blocked", 3),
            C::Idle => ("paused", 11),
            C::Live if self.working > 0 => ("running", 2),
            C::Live => ("pending", 1),
        }
    }
}

pub(crate) struct TodoStrip<'a> {
    pub locale: Locale,
    pub todos: &'a [TodoItem],
    pub expanded: bool,
    pub summary_only: bool,
    pub context: crate::state::ChecklistContext,
    pub turn_id: Option<quench_core::TurnId>,
    pub scope: u64,
    pub height: f32,
}

impl<'a> TodoStrip<'a> {
    /// The composer dock is only a model checklist; delegated jobs are presented in their inspector.
    pub(crate) fn for_parent(
        plan: Option<&'a crate::state::AppState>,
        locale: Locale,
        scope: u64,
        height: f32,
    ) -> Self {
        Self {
            locale,
            scope,
            height,
            todos: plan.map_or(&[], |s| s.todos.as_slice()),
            expanded: plan.is_some_and(|s| s.todos_expanded),
            summary_only: plan.is_some_and(|s| s.todo_summary_only()),
            context: plan.map(|s| s.checklist_context()).unwrap_or_default(),
            turn_id: plan.and_then(|s| s.todo_turn_id),
        }
    }
}
fn disclosure_label(locale: Locale, expanded: bool) -> &'static str {
    let (open, close) = match locale {
        Locale::ZhCn => ("展开任务明细", "收起任务明细"),
        Locale::ZhTw => ("展開任務明細", "收合任務明細"),
        Locale::Ja => ("すべてのタスクを表示", "タスクを折りたたむ"),
        Locale::Ko => ("작업 목록 펼치기", "작업 목록 접기"),
        Locale::De => ("Alle Aufgaben anzeigen", "Aufgaben einklappen"),
        Locale::Es => ("Ver todas las tareas", "Contraer la lista"),
        Locale::Fr => ("Afficher les tâches", "Réduire la liste"),
        Locale::PtBr => ("Ver todas as tarefas", "Recolher lista"),
        Locale::En => ("Show all tasks", "Collapse task details"),
    };
    if expanded { close } else { open }
}

/// This panel uses exactly the same gutters and custom reading width as the input capsule.
/// It does not read the desktop/window width to size itself: the parent is the actual chat lane.
pub(crate) fn render(
    props: TodoStrip<'_>,
    tokens: &ThemeTokens,
    toggle: impl Fn(&mut Window, &mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui_kit::AnyElement> {
    let TodoStrip {
        locale,
        todos,
        expanded,
        summary_only,
        context,
        turn_id,
        scope,
        height,
    } = props;
    if todos.is_empty() {
        return None;
    }
    let words = plan_words(locale);
    let p = Progress::new(todos);
    let total = p.denominator();
    let done = p.done;
    let (phase, phase_key) = p.phase(context);
    let settled = done == total;
    let max = if expanded {
        todos.len()
    } else if summary_only || settled {
        0
    } else if height < 520. {
        1
    } else {
        MAX_VISIBLE_TODOS
    };
    let (rows, hidden) = build_rows(todos, max, expanded);
    let accent = match phase {
        "done" => tokens.status_ok,
        "partial-failed" => tokens.status_error,
        "blocked" | "waiting" | "partial-finished" => tokens.status_approval,
        "paused" | "cancelled" | "partial-stopped" => tokens.text_muted,
        _ => tokens.accent,
    };
    let title = words[0];
    let label = disclosure_label(locale, expanded);
    let counter = if total == 0 {
        words[12].into()
    } else {
        format!("{done}/{total}")
    };
    let mut phase_text = words[phase_key].to_owned();
    if phase.starts_with("partial-") {
        phase_text.push_str(&format!(" {}", total - done));
    }
    if p.blocked > 0 && phase != "blocked" {
        phase_text.push_str(&format!(" · {} {}", words[3], p.blocked));
    }
    if p.cancelled > 0 && total != 0 {
        phase_text.push_str(&format!(" · {} {}", words[5], p.cancelled));
    }
    let focus = todos
        .iter()
        .find(|i| i.status == TodoStatus::InProgress)
        .or_else(|| todos.iter().find(|i| i.status == TodoStatus::Blocked))
        .or_else(|| todos.iter().find(|i| i.status == TodoStatus::Pending));
    if !expanded
        && matches!(
            phase,
            "pending" | "running" | "blocked" | "waiting" | "retrying"
        )
        && let Some(item) = focus
    {
        phase_text.push_str(" · ");
        phase_text.push_str(&single_line(&item.content));
    }
    let summary = if total == 0 {
        words[12].to_owned()
    } else {
        i18n::fmt_todo_summary(locale, done, total)
    };
    let accessible = format!("{title}, {summary}, {phase_text}, {label}");
    let chevron = gpui_kit::base::motion::transition(
        (crate::motion::scoped_id("checklist", scope), "chevron"),
        if expanded { 1.0_f32 } else { 0.0 },
        crate::motion::focus_transition(),
        window,
        cx,
    );
    let header_toggle = toggle.clone();
    let settled_minimal = settled && !expanded;
    let header = Button::new("todo-header")
        .ghost()
        .small()
        .tab_stop(true)
        .aria_expanded(expanded)
        .accessibility_label(SharedString::from(accessible.clone()))
        .tooltip(SharedString::from(accessible))
        .debug_selector(|| "todo-disclosure".into())
        .w_full()
        .min_w(px(0.))
        .h(tokens.ui_text(if settled_minimal { 22. } else { 24. }))
        .px(px(0.))
        .on_click(move |_, w, cx| header_toggle(w, cx))
        .child(
            div()
                .w_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(if settled && total > 0 {
                            Icons::circle_check(14., accent)
                        } else {
                            Icons::layers(14., accent)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary)
                        .child(title),
                )
                .when(settled_minimal, |row| {
                    row.child(
                        div()
                            .debug_selector(move || format!("todo-phase-{phase}"))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(accent)
                            .child(SharedString::from(phase_text.clone())),
                    )
                })
                .child(
                    div()
                        .debug_selector(move || {
                            if total == 0 {
                                "todo-cancelled-all".into()
                            } else {
                                format!("todo-count-{done}-{total}")
                            }
                        })
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(if settled && total > 0 {
                            tokens.status_ok
                        } else {
                            tokens.text_secondary
                        })
                        .child(SharedString::from(counter)),
                )
                .child(
                    div().flex_none().flex().items_center().child(
                        Icons::chevron_down(12., tokens.text_secondary)
                            .rotate(gpui_kit::radians(-std::f32::consts::PI * chevron)),
                    ),
                ),
        )
        .keyboard_focus_ring();
    let mut list = div()
        .id(("todo-list", scope))
        .debug_selector(|| "todo-list".into())
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(3.))
        .overflow_x_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        let status_name = match row.status {
            TodoStatus::Pending => words[1],
            TodoStatus::InProgress if matches!(context, crate::state::ChecklistContext::Live) => {
                words[2]
            }
            TodoStatus::InProgress => words[13],
            TodoStatus::Blocked => words[3],
            TodoStatus::Completed => words[4],
            TodoStatus::Cancelled => words[5],
        };
        let glyph = if row.status == TodoStatus::Blocked {
            Icons::alert(12., tokens.status_approval).into_any_element()
        } else if row.status == TodoStatus::Cancelled {
            Icons::close(11., tokens.text_muted).into_any_element()
        } else if row.completed {
            Icons::check(11., tokens.status_ok).into_any_element()
        } else if row.in_progress && !matches!(context, crate::state::ChecklistContext::Live) {
            Icons::clock(11., tokens.text_muted).into_any_element()
        } else if row.in_progress {
            div()
                .size(px(7.))
                .rounded_full()
                .bg(accent)
                .into_any_element()
        } else {
            div()
                .size(px(7.))
                .rounded_full()
                .border_1()
                .border_color(tokens.text_muted)
                .into_any_element()
        };
        let line = tokens.ui_text(TEXT_SMALL_PX + 5.);
        list = list.child(
            div()
                .debug_selector(move || format!("todo-row-{index}"))
                .w_full()
                .min_w(px(0.))
                .max_w_full()
                .flex_none()
                .flex()
                .items_start()
                .gap(px(7.))
                .overflow_hidden()
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "todo-item:{scope}:{turn_id:?}:{}",
                            row.index
                        )))
                        .debug_selector(move || {
                            format!("todo-item-{}-{}", row.index, row.status.as_str())
                        })
                        .role(gpui_kit::Role::Image)
                        .aria_label(status_name)
                        .flex_none()
                        .h(line)
                        .w(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .line_height(line)
                        .text_color(if row.in_progress {
                            tokens.text_primary
                        } else if row.completed {
                            tokens.text_muted
                        } else if row.status == TodoStatus::Blocked {
                            tokens.status_approval
                        } else if row.status == TodoStatus::Cancelled {
                            tokens.text_muted
                        } else {
                            tokens.text_secondary
                        })
                        .when(
                            row.in_progress
                                && matches!(context, crate::state::ChecklistContext::Live),
                            |el| el.font_weight(FontWeight::MEDIUM),
                        )
                        .when(!expanded, |el| {
                            el.h(line).whitespace_nowrap().text_ellipsis()
                        })
                        .when(expanded, |el| el.whitespace_normal())
                        .child(SharedString::from(row.text))
                        .when(
                            expanded
                                && (matches!(
                                    row.status,
                                    TodoStatus::Cancelled | TodoStatus::Blocked
                                ) || (row.in_progress
                                    && !matches!(context, crate::state::ChecklistContext::Live))),
                            |el| {
                                el.child(
                                    div()
                                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                        .text_color(tokens.text_muted)
                                        .child(status_name),
                                )
                            },
                        ),
                ),
        );
    }
    let mut card = super::composer_column(tokens)
        .id("todo-card")
        .debug_selector(|| "todo-card".into())
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(if settled_minimal { 0. } else { 4. }))
        .px(px(10.))
        .py(px(if settled_minimal { 3. } else { 6. }))
        .overflow_hidden()
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface)
        .border_1()
        .border_color(if tokens.is_steel() {
            tokens.border
        } else {
            tokens.border_subtle
        })
        .child(header)
        .when(!settled_minimal, |card| {
            card.child(
                div()
                    .debug_selector(move || format!("todo-phase-{phase}"))
                    .w_full()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                    .text_color(accent)
                    .child(SharedString::from(phase_text)),
            )
            .children((total > 0).then(|| {
                let target_ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
                let fill_ratio = if cx.reduce_motion() {
                    target_ratio
                } else {
                    gpui_kit::base::motion::transition(
                        (crate::motion::scoped_id("checklist", scope), "progress"),
                        target_ratio,
                        crate::motion::focus_transition().ease(crate::motion::ease_out()),
                        window,
                        cx,
                    )
                    .clamp(0.0, 1.0)
                };
                div()
                    .debug_selector(|| "todo-progress-track".into())
                    .flex_none()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(tokens.tile_deep)
                    .child(
                        div()
                            .debug_selector(|| "todo-progress-fill".into())
                            .h_full()
                            .w(relative(fill_ratio))
                            .rounded_full()
                            .bg(accent),
                    )
            }))
        });
    if expanded {
        let scroll = window
            .use_keyed_state(
                SharedString::from(format!("todo-scroll-{scope}-{turn_id:?}")),
                cx,
                |_, _| gpui_kit::ScrollHandle::new(),
            )
            .read(cx)
            .clone();
        let keyboard = scroll.clone();
        let focus = window
            .use_keyed_state(
                SharedString::from(format!("todo-list-focus-{scope}-{turn_id:?}")),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone();
        card = card.child(crate::motion::enter_in_place(
            div()
                .relative()
                .w_full()
                .min_w(px(0.))
                .overflow_hidden()
                .child(
                    list.max_h(px((height * 0.25).clamp(68., 220.)))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .track_focus(&focus)
                        .tab_index(0)
                        .on_key_down(move |event, w, cx| {
                            if event.keystroke.modifiers.modified() {
                                return;
                            }
                            let offset = keyboard.offset();
                            let limit = keyboard.max_offset().y;
                            let page = keyboard.bounds().size.height;
                            let y = match event.keystroke.key.as_str() {
                                "home" => px(0.),
                                "end" => -limit,
                                "pageup" => offset.y + page,
                                "pagedown" => offset.y - page,
                                "up" => offset.y + px(24.),
                                "down" => offset.y - px(24.),
                                _ => return,
                            };
                            keyboard.set_offset(gpui_kit::point(offset.x, y.clamp(-limit, px(0.))));
                            w.refresh();
                            cx.stop_propagation();
                        })
                        .pr(px(12.)),
                )
                .child(
                    gpui_kit::base::Scrollbar::vertical(&scroll)
                        .id(("todo-scrollbar", scope))
                        .mode(gpui_kit::base::ScrollbarMode::Always),
                ),
            "checklist-expanded-in",
            cx.reduce_motion(),
        ));
    } else if max > 0 {
        card = card.child(crate::motion::enter_in_place(
            list,
            "checklist-summary-in",
            cx.reduce_motion(),
        ));
        if hidden > 0 {
            let hint = SharedString::from(i18n::fmt_todo_hidden(locale, hidden));
            card = card.child(
                div().flex().items_center().child(
                    Button::new("todo-more")
                        .debug_selector(|| "todo-more".into())
                        .ghost()
                        .xsmall()
                        .tab_stop(true)
                        .aria_expanded(false)
                        .tooltip(label)
                        .accessibility_label(SharedString::from(format!("{hint}, {label}")))
                        .label(hint)
                        .text_color(tokens.accent)
                        .on_click(move |_, w, cx| toggle(w, cx))
                        .keyboard_focus_ring(),
                ),
            );
        }
    }
    Some(
        super::composer_lane(tokens)
            .flex_none()
            .pb(px(2.))
            .overflow_x_hidden()
            .child(card)
            .into_any_element(),
    )
}

#[cfg(all(test, feature = "ui-test-support"))]
#[path = "task_progress_window_tests.rs"]
mod session_lifecycle_tests;
#[cfg(all(test, feature = "ui-test-support"))]
#[path = "todo_strip_window_tests.rs"]
mod window_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.to_string(),
            status,
        }
    }

    #[test]
    fn an_empty_list_renders_nothing() {
        let (rows, hidden) = visible_rows(&[], MAX_VISIBLE_TODOS);
        assert!(rows.is_empty());
        assert_eq!(hidden, 0);
    }

    #[test]
    fn the_in_progress_row_always_survives_the_cap() {
        let todos = vec![
            item("done a", TodoStatus::Completed),
            item("done b", TodoStatus::Completed),
            item("done c", TodoStatus::Completed),
            item("working", TodoStatus::InProgress),
        ];
        let (rows, hidden) = visible_rows(&todos, 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "working");
        assert!(rows[0].in_progress);
        assert_eq!(hidden, 3);
    }

    #[test]
    fn authored_order_survives_status_changes() {
        let todos = vec![
            item("finished", TodoStatus::Completed),
            item("next up", TodoStatus::Pending),
        ];
        let (rows, hidden) = visible_rows(&todos, 2);
        assert_eq!(hidden, 0);
        assert_eq!(rows[0].text, "finished");
        assert_eq!(rows[1].text, "next up");
    }

    #[test]
    fn rows_stay_on_a_single_line() {
        let todos = vec![item("first\nsecond\tthird", TodoStatus::Pending)];
        let (rows, _) = visible_rows(&todos, MAX_VISIBLE_TODOS);
        assert_eq!(rows[0].text, "first second third");
    }

    #[test]
    fn a_long_summary_is_bounded_but_the_expanded_body_is_not_truncated() {
        let full = format!("当前项\\n{}", "多字符🙂".repeat(1_000));
        let todos = vec![item(&full, TodoStatus::InProgress)];
        assert!(visible_rows(&todos, 1).0[0].text.chars().count() <= 241);
        assert_eq!(build_rows(&todos, 1, true).0[0].text, full);
    }

    #[test]
    fn markers_follow_the_status() {
        let todos = vec![
            item("a", TodoStatus::Pending),
            item("b", TodoStatus::InProgress),
            item("c", TodoStatus::Completed),
        ];
        let (rows, _) = visible_rows(&todos, MAX_VISIBLE_TODOS);
        assert_eq!(rows[0].marker, "[ ]");
        assert!(rows[1].in_progress);
        assert_eq!(rows[1].marker, "[~]");
        assert_eq!(rows[2].marker, "[x]");
        assert!(rows[2].completed);
    }

    #[test]
    fn zero_capacity_hides_everything_without_panicking() {
        let todos = vec![item("a", TodoStatus::Pending)];
        let (rows, hidden) = visible_rows(&todos, 0);
        assert!(rows.is_empty());
        assert_eq!(hidden, 1);
    }

    #[test]
    fn the_summary_counts_only_completed_items() {
        for locale in crate::i18n::ALL_LOCALES {
            let todos = vec![
                item("a", TodoStatus::Completed),
                item("b", TodoStatus::Pending),
                item("c", TodoStatus::Completed),
            ];
            let label = summary_label(locale, &todos);
            assert!(label.contains('2'), "{locale:?}: {label}");
            assert!(label.contains('3'), "{locale:?}: {label}");
        }
    }
}
