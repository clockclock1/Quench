//! Parent-session delegation inspector. A row identifies one run, not a role or a reusable child.
use crate::views::controls::FocusVisibleButton as _;
use crate::{
    i18n::Locale,
    icons::Icons,
    state::AppState,
    theme::{CARD_RADIUS, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, ThemeTokens},
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px,
};
use quench_core::{
    GENERATION_STALE_AFTER, GenerationState, SessionId, WorkPhase, WorkSnapshot, WorkTraceKind,
};
use std::{
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "agent_run_index.rs"]
mod run_index;
use run_index::{Related, Section};

type Select = Rc<dyn Fn(Option<SessionId>, &mut Window, &mut App)>;
type Manage = Rc<dyn Fn(&mut Window, &mut App)>;

/// Child transcript view is intentionally not an editable top-level composer.
pub(crate) fn worker_transcript_notice(
    locale: Locale,
    open_parent: Option<Manage>,
    t: &ThemeTokens,
) -> AnyElement {
    let (title, desc, button) = match locale {
        Locale::ZhCn => (
            "子智能体记录 · 只读",
            "请在父会话的智能体面板继续、取消或释放此智能体。",
            "返回父会话",
        ),
        Locale::ZhTw => (
            "子智能體記錄 · 唯讀",
            "請在父會話的智能體面板繼續、取消或釋放此智能體。",
            "返回父會話",
        ),
        Locale::Ja => (
            "サブエージェント記録 · 読み取り専用",
            "親の会話からこのエージェントを操作してください。",
            "親の会話へ",
        ),
        Locale::Ko => (
            "하위 에이전트 기록 · 읽기 전용",
            "상위 대화에서 에이전트를 제어하세요.",
            "상위 대화",
        ),
        Locale::De => (
            "Agentenverlauf · Nur lesen",
            "Steuere den Agenten in der übergeordneten Unterhaltung.",
            "Zur Unterhaltung",
        ),
        Locale::Es => (
            "Registro del agente · Solo lectura",
            "Controla el agente desde la conversación principal.",
            "Volver al principal",
        ),
        Locale::Fr => (
            "Historique de l’agent · Lecture seule",
            "Contrôlez l’agent depuis la conversation parente.",
            "Conversation parente",
        ),
        Locale::PtBr => (
            "Histórico do agente · Somente leitura",
            "Controle o agente na conversa principal.",
            "Voltar à conversa",
        ),
        Locale::En => (
            "Worker transcript · Read-only",
            "Control, continue, cancel or release this worker from its parent conversation.",
            "Open parent",
        ),
    };
    super::composer_lane(t)
        .flex_none()
        .py(px(10.))
        .child(
            super::composer_column(t)
                .debug_selector(|| "worker-transcript-read-only".into())
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .rounded(px(CARD_RADIUS))
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.surface)
                .p(px(12.))
                .child(
                    div()
                        .min_w(px(120.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(t.ui_text(TEXT_SMALL_PX))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(t.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(t.ui_text(TEXT_MICRO_PX))
                                .whitespace_normal()
                                .text_color(t.text_secondary)
                                .child(desc),
                        ),
                )
                .children(open_parent.map(|open| {
                    Button::new("worker-transcript-parent")
                        .debug_selector(|| "worker-transcript-parent".into())
                        .small()
                        .outline()
                        .label(button)
                        .on_click(move |_, w, cx| open(w, cx))
                        .keyboard_focus_ring()
                })),
        )
        .into_any_element()
}
#[derive(Clone, Default)]
pub(crate) struct AgentRunActions {
    pub select: Option<Select>,
    pub manage: Option<Manage>,
}

type Words = [&'static str; 23];
fn words(locale: Locale) -> Words {
    match locale {
        Locale::En => [
            "Session agents",
            "Active",
            "History",
            "Earlier worker sessions",
            "No agents have run in this conversation yet.",
            "Manage agent roles",
            "All runs",
            "Activity",
            "Result",
            "model requests",
            "tools",
            "No activity recorded.",
            "No result recorded.",
            "Model request",
            "Responding",
            "Tool started",
            "Tool finished",
            "Tool error",
            "Retrying",
            "Waiting for approval",
            "Earlier events omitted",
            "Turn",
            "Unconfirmed",
        ],
        Locale::ZhCn => [
            "本会话的代理",
            "进行中",
            "历史记录",
            "旧版子会话",
            "此会话尚未运行子代理。",
            "管理代理角色",
            "所有运行",
            "执行轨迹",
            "结果",
            "模型请求",
            "工具调用",
            "暂无轨迹记录。",
            "暂无结果记录。",
            "请求模型",
            "正在回复",
            "开始调用工具",
            "工具已结束",
            "工具出错",
            "正在重试",
            "等待审批",
            "已省略更早的事件",
            "轮次",
            "未确认",
        ],
        Locale::ZhTw => [
            "本對話的代理",
            "進行中",
            "歷史紀錄",
            "舊版子對話",
            "此對話尚未執行子代理。",
            "管理代理角色",
            "所有執行紀錄",
            "執行軌跡",
            "結果",
            "模型請求",
            "工具呼叫",
            "尚無軌跡紀錄。",
            "尚無結果紀錄。",
            "請求模型",
            "正在回覆",
            "開始使用工具",
            "工具已結束",
            "工具錯誤",
            "正在重試",
            "等待核准",
            "已省略較早的事件",
            "回合",
            "未確認",
        ],
        Locale::Ja => [
            "この会話のエージェント",
            "進行中",
            "履歴",
            "以前の子セッション",
            "この会話ではまだエージェントが実行されていません。",
            "ロール設定",
            "実行一覧",
            "実行履歴",
            "結果",
            "モデル要求",
            "ツール",
            "履歴はありません。",
            "結果はありません。",
            "モデルに要求",
            "応答中",
            "ツール開始",
            "ツール終了",
            "ツールエラー",
            "再試行",
            "承認待ち",
            "以前のイベントを省略",
            "ターン",
            "未確認",
        ],
        Locale::Ko => [
            "이 대화의 에이전트",
            "진행 중",
            "기록",
            "이전 하위 세션",
            "아직 이 대화에서 실행한 에이전트가 없습니다.",
            "역할 관리",
            "실행 목록",
            "실행 기록",
            "결과",
            "모델 요청",
            "도구",
            "기록된 활동이 없습니다.",
            "기록된 결과가 없습니다.",
            "모델 요청",
            "응답 중",
            "도구 시작",
            "도구 종료",
            "도구 오류",
            "재시도",
            "승인 대기",
            "이전 이벤트 생략",
            "턴",
            "미확인",
        ],
        Locale::De => [
            "Agenten dieser Sitzung",
            "Aktiv",
            "Verlauf",
            "Frühere Untersitzungen",
            "In diesem Gespräch wurde noch kein Agent ausgeführt.",
            "Rollen verwalten",
            "Alle Läufe",
            "Aktivität",
            "Ergebnis",
            "Modellanfragen",
            "Aufrufe",
            "Keine Aktivität aufgezeichnet.",
            "Kein Ergebnis aufgezeichnet.",
            "Modellanfrage",
            "Antwortet",
            "Werkzeug gestartet",
            "Werkzeug beendet",
            "Werkzeugfehler",
            "Neuer Versuch",
            "Wartet auf Freigabe",
            "Ältere Ereignisse ausgelassen",
            "Runde",
            "Unbestätigt",
        ],
        Locale::Es => [
            "Agentes de esta sesión",
            "Activos",
            "Historial",
            "Sesiones secundarias anteriores",
            "Aún no se han ejecutado agentes en esta conversación.",
            "Gestionar roles",
            "Todas las ejecuciones",
            "Actividad",
            "Resultado",
            "peticiones al modelo",
            "herramientas",
            "No se registró actividad.",
            "No se registró un resultado.",
            "Solicitud al modelo",
            "Respondiendo",
            "Herramienta iniciada",
            "Herramienta terminada",
            "Error de herramienta",
            "Reintentando",
            "Esperando aprobación",
            "Eventos anteriores omitidos",
            "Turno",
            "Sin confirmar",
        ],
        Locale::Fr => [
            "Agents de cette session",
            "En cours",
            "Historique",
            "Anciennes sous-sessions",
            "Aucun agent n’a encore été exécuté dans cette conversation.",
            "Gérer les rôles",
            "Toutes les exécutions",
            "Activité",
            "Résultat",
            "requêtes au modèle",
            "outils",
            "Aucune activité enregistrée.",
            "Aucun résultat enregistré.",
            "Requête au modèle",
            "Réponse en cours",
            "Outil lancé",
            "Outil terminé",
            "Erreur d’outil",
            "Nouvel essai",
            "En attente d’approbation",
            "Événements antérieurs omis",
            "Tour",
            "Non confirmé",
        ],
        Locale::PtBr => [
            "Agentes desta sessão",
            "Em andamento",
            "Histórico",
            "Sessões secundárias anteriores",
            "Nenhum agente foi executado nesta conversa ainda.",
            "Gerenciar funções",
            "Todas as execuções",
            "Atividade",
            "Resultado",
            "solicitações ao modelo",
            "ferramentas",
            "Nenhuma atividade registrada.",
            "Nenhum resultado registrado.",
            "Solicitação ao modelo",
            "Respondendo",
            "Ferramenta iniciada",
            "Ferramenta concluída",
            "Erro na ferramenta",
            "Tentando novamente",
            "Aguardando aprovação",
            "Eventos anteriores omitidos",
            "Turno",
            "Não confirmado",
        ],
    }
}

fn active(p: WorkPhase) -> bool {
    matches!(
        p,
        WorkPhase::Queued | WorkPhase::Running | WorkPhase::Blocked
    )
}
pub(crate) fn needs_clock(state: &AppState) -> bool {
    state.work_runs.values().flatten().any(|j| {
        active(j.phase)
            && j.details.started_at_ms.or(j.details.queued_at_ms).is_some()
            && state
                .selected_work_run
                .as_ref()
                .is_none_or(|id| id == &j.id)
    })
}
fn phase(p: WorkPhase, l: Locale, t: &ThemeTokens) -> (&'static str, Hsla) {
    use WorkPhase::*;
    let (i, color) = match p {
        Queued => (2, t.text_secondary),
        Running => (3, t.accent),
        Blocked => (4, t.status_approval),
        Returned => (5, t.status_ok),
        Limited => (6, t.status_approval),
        Failed => (7, t.status_error),
        Cancelled => (8, t.text_muted),
        Unconfirmed => (9, t.text_muted),
    };
    (super::todo_strip::work_words(l)[i], color)
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn time(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}:{:02}", s / 60, s % 60)
    } else {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    }
}
fn duration(j: &WorkSnapshot, now: u64) -> Option<String> {
    let start = j.details.started_at_ms.or(j.details.queued_at_ms)?;
    // Never advance an archived or unconfirmed run's clock from wall time.
    let end = j
        .details
        .ended_at_ms
        .or_else(|| active(j.phase).then_some(now))?;
    Some(time(end.saturating_sub(start)))
}
fn trace_label(k: &WorkTraceKind, w: &Words) -> &'static str {
    use WorkTraceKind::*;
    w[match k {
        ModelRequest => 13,
        Responding => 14,
        ToolStarted => 15,
        ToolFinished => 16,
        ToolError => 17,
        Retrying => 18,
        Blocked => 19,
    }]
}
fn heading(label: String, color: Hsla) -> gpui_kit::Div {
    div()
        .w_full()
        .min_w(px(0.))
        .flex_none()
        .text_size(px(TEXT_SMALL_PX))
        .text_color(color)
        .child(SharedString::from(label))
}
fn clipped(text: String, color: Hsla, size: f32) -> gpui_kit::Div {
    div()
        .min_w(px(0.))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_size(px(size))
        .text_color(color)
        .child(SharedString::from(text))
}
fn meta(j: &WorkSnapshot) -> String {
    let d = &j.details;
    [
        d.role.as_deref(),
        d.model.as_deref(),
        d.thinking.map(|v| v.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|v| !v.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// A separate stable badge per run. Rates are explicitly estimated, since the
/// provider's exact token accounting arrives at request completion, not per delta.
fn generation_label(
    locale: Locale,
    j: &WorkSnapshot,
    age: Option<Duration>,
    t: &ThemeTokens,
) -> Option<(String, Hsla)> {
    if j.phase != WorkPhase::Running {
        return None;
    }
    let labels = match locale {
        Locale::En => [
            "Waiting for output",
            "Output rate unknown",
            "Output paused",
            "Running tool",
            "Retrying",
            "Rate unknown",
        ],
        Locale::ZhCn => [
            "等待输出",
            "速率未知",
            "输出暂缓",
            "执行工具",
            "重试中",
            "速率未知",
        ],
        Locale::ZhTw => [
            "等待輸出",
            "速率未知",
            "輸出暫停",
            "執行工具",
            "重試中",
            "速率未知",
        ],
        Locale::Ja => [
            "出力待ち",
            "速度不明",
            "出力停止中",
            "ツール実行中",
            "再試行中",
            "速度不明",
        ],
        Locale::Ko => [
            "출력 대기",
            "속도 미확인",
            "출력 일시 중지",
            "도구 실행 중",
            "재시도 중",
            "속도 미확인",
        ],
        Locale::De => [
            "Warte auf Ausgabe",
            "Rate unbekannt",
            "Ausgabe pausiert",
            "Werkzeug läuft",
            "Neuer Versuch",
            "Rate unbekannt",
        ],
        Locale::Es => [
            "Esperando salida",
            "Velocidad desconocida",
            "Salida en pausa",
            "Ejecutando herramienta",
            "Reintentando",
            "Velocidad desconocida",
        ],
        Locale::Fr => [
            "En attente de sortie",
            "Débit inconnu",
            "Sortie en pause",
            "Outil en cours",
            "Nouvel essai",
            "Débit inconnu",
        ],
        Locale::PtBr => [
            "Aguardando saída",
            "Velocidade desconhecida",
            "Saída em pausa",
            "Executando ferramenta",
            "Tentando novamente",
            "Velocidade desconhecida",
        ],
    };
    let Some(pulse) = j.details.generation else {
        return Some((labels[5].into(), t.text_muted));
    };
    if age.is_none() {
        return Some((labels[5].into(), t.text_muted));
    }
    Some(match pulse.state {
        GenerationState::Waiting => (labels[0].into(), t.text_muted),
        GenerationState::Tool => (labels[3].into(), t.text_secondary),
        GenerationState::Retrying => (labels[4].into(), t.status_approval),
        GenerationState::Streaming if age.is_some_and(|age| age >= GENERATION_STALE_AFTER) => {
            (labels[2].into(), t.status_approval)
        }
        GenerationState::Streaming => match pulse.estimated_milli_tokens_per_sec {
            Some(rate) => (format!("≈ {:.1} tok/s", rate as f64 / 1000.), t.accent),
            None => (labels[1].into(), t.text_muted),
        },
    })
}

fn generation_note(locale: Locale) -> &'static str {
    match locale {
        Locale::En => {
            "Estimated from this run's streamed text and reasoning, not provider billing tokens."
        }
        Locale::ZhCn => "根据本智能体实时文本与推理估算，不是服务商结算 Token。",
        Locale::ZhTw => "根據本智能體即時文字與推理估算，非供應商計費 Token。",
        Locale::Ja => {
            "この実行の本文と推論のストリームから推定した速度です。課金トークン数ではありません。"
        }
        Locale::Ko => "이 실행의 텍스트와 추론 스트림에서 계산한 추정치이며 청구 토큰이 아닙니다.",
        Locale::De => "Aus dem Text- und Denkstrom dieses Laufs geschätzt, keine Abrechnungstoken.",
        Locale::Es => {
            "Estimado a partir del texto y razonamiento de esta ejecución, no tokens de facturación."
        }
        Locale::Fr => {
            "Estimé à partir du texte et du raisonnement de cette exécution, hors jetons facturés."
        }
        Locale::PtBr => {
            "Estimado a partir do texto e raciocínio desta execução, não tokens de cobrança."
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    locale: Locale,
    w: &Words,
    turn: u64,
    j: &WorkSnapshot,
    now: u64,
    generation_age: Option<Duration>,
    select: Option<Select>,
    t: &ThemeTokens,
) -> AnyElement {
    let (p, color) = phase(j.phase, locale, t);
    let id = j.id.clone();
    let key = id.as_str().to_owned();
    let sel = key.clone();
    let model_key = key.clone();
    let ph = format!("agent-phase-{key}-{:?}", j.phase);
    let trail = duration(j, now).map_or_else(|| p.to_owned(), |d| format!("{p} · {d}"));
    let subtitle = meta(j);
    let speed = generation_label(locale, j, generation_age, t);
    let speed_key = key.clone();
    let brief = run_index::preview(j, w);
    let badge = {
        let icon = match j.phase {
            WorkPhase::Running => Icons::play(11., color),
            WorkPhase::Queued => Icons::clock(11., color),
            WorkPhase::Blocked => Icons::shield(11., color),
            WorkPhase::Returned => Icons::check(11., color),
            WorkPhase::Failed | WorkPhase::Limited => Icons::alert(11., color),
            WorkPhase::Cancelled => Icons::stop(11., color),
            WorkPhase::Unconfirmed => Icons::clock(11., color),
        };
        if active(j.phase) {
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon)
                .with_animation(
                    gpui_kit::ElementId::Name(format!("agent-badge-pulse:{key}").into()),
                    crate::motion::pulse(),
                    |el, p| el.opacity(p),
                )
                .into_any_element()
        } else {
            icon.into_any_element()
        }
    };
    let has_preview = brief.is_some();
    let metadata = if subtitle.is_empty() {
        format!("{} {turn}", w[21])
    } else {
        subtitle.clone()
    };
    let mut lines = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    clipped(j.title.clone(), t.text_primary, TEXT_SMALL_PX)
                        .flex_1()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded_full()
                        .bg(color.opacity(0.12))
                        .child(
                            clipped(trail.clone(), color, TEXT_MICRO_PX)
                                .debug_selector(move || ph.clone()),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    clipped(metadata, t.text_secondary, TEXT_MICRO_PX)
                        .flex_1()
                        .debug_selector(move || format!("agent-model-{model_key}")),
                )
                .children(speed.as_ref().map(|(label, color)| {
                    let label = label.clone();
                    div()
                        .flex_none()
                        .max_w(px(118.))
                        .min_w_0()
                        .rounded(px(4.))
                        .px(px(4.))
                        .bg(color.opacity(0.08))
                        .child(
                            clipped(label.clone(), *color, TEXT_MICRO_PX)
                                .debug_selector(move || format!("agent-speed-{speed_key}")),
                        )
                })),
        );
    if let Some(preview) = brief {
        let preview_id = j.id.clone();
        lines = lines.child(
            clipped(preview, t.text_muted, TEXT_MICRO_PX)
                .debug_selector(move || format!("agent-preview-{}", preview_id.as_str())),
        );
    }
    let body = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .size(px(24.))
                .flex_none()
                .rounded(px(8.))
                .border_1()
                .border_color(color.opacity(0.18))
                .bg(color.opacity(0.08))
                .flex()
                .items_center()
                .justify_center()
                .child(badge),
        )
        .child(lines)
        .child(Icons::chevron_right(11., t.text_muted));
    Button::new(SharedString::from(format!("agent-run:{key}")))
        .debug_selector(move || format!("agent-run-{sel}"))
        .ghost()
        .tab_stop(true)
        .w_full()
        .h(px(if has_preview { 66. } else { 48. }))
        .px(px(8.))
        .rounded(px(6.))
        .accessibility_label(format!(
            "{} · {} · {}{}",
            j.title,
            subtitle,
            trail,
            speed
                .as_ref()
                .map_or_else(String::new, |(label, _)| format!(" · {label}"))
        ))
        .tooltip(speed.as_ref().map_or_else(
            || j.title.clone(),
            |(label, _)| format!("{} · {label}\n{}", j.title, generation_note(locale)),
        ))
        .child(body)
        .on_click(move |_, w, c| {
            if let Some(f) = &select {
                f(Some(id.clone()), w, c)
            }
        })
        .keyboard_focus_ring()
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn detail(
    locale: Locale,
    w: &Words,
    (turn, j): (u64, &WorkSnapshot),
    related: Related<'_>,
    now: u64,
    generation_age: Option<Duration>,
    actions: &AgentRunActions,
    t: &ThemeTokens,
) -> AnyElement {
    let key = j.id.as_str().to_owned();
    let sel = key.clone();
    let (label, color) = phase(j.phase, locale, t);
    let d = &j.details;
    let select = actions.select.clone();
    let mut body = div()
        .id(SharedString::from(format!("agent-detail-scroll:{key}")))
        .min_h(px(0.))
        .w_full()
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(12.));
    let mut summary = div()
        .w_full()
        .flex_none()
        .px(px(12.))
        .py(px(crate::theme::FORM_ROW_GAP))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(if t.is_steel() {
            t.border
        } else {
            t.border_subtle
        })
        .bg(if t.is_steel() {
            t.surface_deep
        } else {
            t.surface
        })
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(Icons::bot(15., t.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(t.ui_text(15.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(j.title.clone()),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .rounded_full()
                        .px(px(7.))
                        .py(px(1.))
                        .bg(color.opacity(0.12))
                        .text_color(color)
                        .text_size(t.ui_text(TEXT_MICRO_PX))
                        .child(label),
                )
                .child(clipped(
                    format!("{} {turn}", w[21]),
                    t.text_secondary,
                    TEXT_SMALL_PX,
                ))
                .children(duration(j, now).map(|elapsed| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(Icons::clock(11., t.text_muted))
                        .child(clipped(elapsed, t.text_secondary, TEXT_MICRO_PX))
                })),
        );
    let metadata = meta(j);
    if !metadata.is_empty() {
        summary = summary.child(heading(metadata, t.text_secondary));
    }
    if let Some((label, color)) = generation_label(locale, j, generation_age, t) {
        let speed_key = key.clone();
        summary = summary.child(
            div()
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(Icons::clock(13., color))
                .child(
                    heading(label, color)
                        .debug_selector(move || format!("agent-detail-speed-{speed_key}")),
                ),
        );
    }
    if d.started_at_ms.is_some() || !d.trace.is_empty() {
        let metric = |v: u32, name: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .text_color(t.text_primary)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(v.to_string()),
                )
                .child(div().text_color(t.text_secondary).child(name.to_owned()))
        };
        summary = summary.child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .pt(px(4.))
                .border_t_1()
                .border_color(if t.is_steel() {
                    t.border
                } else {
                    t.border_subtle
                })
                .text_size(t.ui_text(TEXT_SMALL_PX))
                .child(metric(d.steps, w[9]))
                .child(metric(d.tool_calls, w[10])),
        );
    }
    let rel_labels = run_index::labels(locale);
    body = body.child(summary);
    // Keep the report above the trace; no whole-child transcript or other follow-up's result.
    if let Some(result) = d.report.as_deref().filter(|s| !s.is_empty()) {
        body = body.child(heading(w[8].into(), t.text_primary)).child(
            div()
                .debug_selector(|| "agent-result".into())
                .flex_none()
                .w_full()
                .min_w(px(0.))
                .p(px(12.))
                .rounded(px(ITEM_RADIUS))
                .bg(if t.is_steel() {
                    t.surface_deep
                } else {
                    t.surface
                })
                .when(t.is_steel(), |el| el.border_1().border_color(t.border))
                .text_size(px(TEXT_SMALL_PX))
                .text_color(t.text_primary)
                .child(SharedString::from(result.to_owned())),
        );
    } else if !active(j.phase) {
        body = body.child(heading(format!("{} · {}", w[8], w[12]), t.text_muted));
    }
    for (title, tag, entries) in [
        (
            rel_labels[1],
            "parent",
            related.parent.into_iter().collect::<Vec<_>>(),
        ),
        (rel_labels[2], "child", related.children),
        (rel_labels[3], "worker", related.other_runs),
    ] {
        if entries.is_empty() {
            continue;
        }
        body = body.child(heading(
            format!("{title} · {}", entries.len()),
            t.text_secondary,
        ));
        for (other_turn, other) in entries {
            let id = other.id.clone();
            let selector = format!("agent-link-{tag}-{}", id.as_str());
            let (status, tone) = phase(other.phase, locale, t);
            let caption = format!("{} {} · {status}", w[21], other_turn);
            let jump = actions.select.clone();
            body = body.child(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .w_full()
                    .h(px(40.))
                    .flex_none()
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .accessibility_label(format!("{title}: {} · {caption}", other.title))
                    .tooltip(other.title.clone())
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(Icons::branch(12., t.text_muted))
                            .child(
                                clipped(other.title.clone(), t.text_primary, TEXT_SMALL_PX)
                                    .flex_1(),
                            )
                            .child(clipped(caption, tone, TEXT_MICRO_PX)),
                    )
                    .on_click(move |_, window, cx| {
                        if let Some(f) = &jump {
                            f(Some(id.clone()), window, cx)
                        }
                    })
                    .keyboard_focus_ring(),
            );
        }
    }
    body = body
        .child(heading(w[7].into(), t.text_primary).font_weight(gpui_kit::FontWeight::SEMIBOLD));
    if d.dropped > 0 {
        body = body.child(heading(format!("{}: {}", w[20], d.dropped), t.text_muted));
    }
    if d.trace.is_empty() {
        body = body.child(heading(w[11].into(), t.text_muted));
    }
    for (i, event) in d.trace.iter().enumerate() {
        let selector = format!("agent-trace-{key}-{i}");
        let (name, tone) = (
            trace_label(&event.kind, w),
            match event.kind {
                WorkTraceKind::ToolError => t.status_error,
                WorkTraceKind::Blocked => t.status_approval,
                _ => t.text_secondary,
            },
        );
        let line = event
            .label
            .as_deref()
            .filter(|s| !s.is_empty())
            .map_or_else(|| name.to_owned(), |s| format!("{name} · {s}"));
        let line = if let Some(call) = event.call {
            format!("#{call}  {line}")
        } else {
            line
        };
        let offset = d
            .started_at_ms
            .filter(|&start| event.at_ms >= start)
            .map(|start| format!("+{}", time(event.at_ms - start)));
        body = body.child(
            div()
                .debug_selector(move || selector.clone())
                .flex_none()
                .min_w(px(0.))
                .w_full()
                .flex()
                .gap(px(7.))
                .py(px(3.))
                .border_b_1()
                .border_color(if t.is_steel() {
                    t.border
                } else {
                    t.border_subtle
                })
                .children(offset.map(|s| clipped(s, t.text_muted, TEXT_MICRO_PX).flex_none()))
                .child(heading(line, tone).flex_1()),
        );
    }
    div()
        .id(SharedString::from(format!("agent-detail:{key}")))
        .debug_selector(move || format!("agent-detail-{sel}"))
        .size_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div().flex_none().child(
                Button::new("agent-back")
                    .debug_selector(|| "agent-back".into())
                    .small()
                    .ghost()
                    .tab_stop(true)
                    .icon(Icons::chevron_left(13., t.text_secondary))
                    .label(w[6])
                    .on_click(move |_, w, c| {
                        if let Some(f) = &select {
                            f(None, w, c)
                        }
                    })
                    .keyboard_focus_ring(),
            ),
        )
        .child(body)
        .relative()
        .with_animation(
            gpui_kit::ElementId::Name(format!("agent-detail-in:{key}").into()),
            crate::motion::pop_in(),
            |el, p| {
                el.top(px(crate::motion::slide_up(p, 5.0)))
                    .opacity(crate::motion::settle_opacity(p))
            },
        )
        .into_any_element()
}

#[cfg(all(test, feature = "ui-test-support"))]
pub(crate) fn render(
    locale: Locale,
    state: Option<&AppState>,
    actions: AgentRunActions,
    t: &ThemeTokens,
) -> AnyElement {
    render_with_legacy(locale, state, actions, t, None)
}
pub(crate) fn render_with_legacy(
    locale: Locale,
    state: Option<&AppState>,
    actions: AgentRunActions,
    t: &ThemeTokens,
    legacy: Option<AnyElement>,
) -> AnyElement {
    let w = words(locale);
    let now = now_ms();
    let monotonic_now = Instant::now();
    let generation_age = |turn, job: &WorkSnapshot| {
        state.and_then(|s| s.work_generation_age(turn, job, monotonic_now))
    };
    let all: Vec<_> = state
        .into_iter()
        .flat_map(|s| s.work_runs.iter().rev())
        .flat_map(|(turn, jobs)| jobs.iter().map(move |job| (*turn, job)))
        .collect();
    if let Some(id) = state.and_then(|s| s.selected_work_run.as_ref())
        && let Some(&(turn, j)) = all.iter().find(|(_, j)| &j.id == id)
    {
        return detail(
            locale,
            &w,
            (turn, j),
            Related::find(j, &all),
            now,
            generation_age(turn, j),
            &actions,
            t,
        );
    }
    let buckets = [
        (
            Section::Attention,
            run_index::labels(locale)[0],
            "agent-group-attention",
        ),
        (Section::Active, w[1], "agent-group-live"),
        (Section::History, w[2], "agent-group-history"),
    ]
    .map(|(section, title, selector)| {
        let jobs = all
            .iter()
            .copied()
            .filter(|(_, j)| Section::from(j.phase) == section)
            .collect::<Vec<_>>();
        (title, selector, jobs)
    });
    let mut list = div()
        .id("agent-runs-scroll")
        .size_full()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .gap(px(4.));
    if all.is_empty() && legacy.is_none() {
        list = list.child(
            div()
                .debug_selector(|| "agent-runs-empty".into())
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(22.))
                .rounded(px(CARD_RADIUS))
                .bg(if t.is_steel() {
                    t.surface_deep
                } else {
                    t.surface
                })
                .border_1()
                .border_color(if t.is_steel() {
                    t.border
                } else {
                    t.border_subtle
                })
                .child(
                    div()
                        .size(px(40.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(if t.is_steel() {
                            t.surface
                        } else {
                            t.accent_tint
                        })
                        .when(t.is_steel(), |el| el.border_1().border_color(t.border))
                        .child(Icons::bot(
                            18.,
                            if t.is_steel() { t.text_muted } else { t.accent },
                        )),
                )
                .child(
                    heading(w[4].into(), t.text_primary).when(t.is_steel(), |el| el.text_center()),
                ),
        );
    }
    for (title, selector, group) in buckets {
        if group.is_empty() {
            continue;
        }
        list = list.child(
            div()
                .w_full()
                .min_w_0()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(7.))
                .pt(px(5.))
                .debug_selector(move || selector.into())
                .child(
                    clipped(title.to_owned(), t.text_secondary, TEXT_SMALL_PX)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                )
                .child(
                    div()
                        .flex_none()
                        .rounded(px(5.))
                        .px(px(5.))
                        .bg(t.tile_deep)
                        .when(t.is_steel(), |el| el.border_1().border_color(t.border))
                        .child(clipped(
                            group.len().to_string(),
                            t.text_secondary,
                            TEXT_MICRO_PX,
                        )),
                )
                .child(div().flex_1().h(px(1.)).bg(if t.is_steel() {
                    t.border
                } else {
                    t.border_subtle
                })),
        );
        for (turn, j) in group {
            list = list.child(row(
                locale,
                &w,
                turn,
                j,
                now,
                generation_age(turn, j),
                actions.select.clone(),
                t,
            ));
        }
    }
    if let Some(legacy) = legacy {
        list = list
            .child(heading(w[3].into(), t.text_secondary))
            .child(legacy);
    }
    let manage = actions.manage;
    div()
        .size_full()
        .min_h(px(0.))
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex_none()
                .w_full()
                .h(px(36.))
                .flex()
                .items_center()
                .gap(px(6.))
                .border_b_1()
                .border_color(if t.is_steel() {
                    t.border
                } else {
                    t.border_subtle
                })
                .child(Icons::bot(15., t.text_secondary))
                .child(
                    clipped(w[0].into(), t.text_primary, TEXT_SMALL_PX)
                        .flex_1()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD),
                )
                .child(
                    Button::new("agent-roles-settings")
                        .small()
                        .ghost()
                        .tab_stop(true)
                        .h(px(26.))
                        .w(px(26.))
                        .icon(Icons::settings(13., t.text_secondary))
                        .tooltip(w[5])
                        .accessibility_label(w[5])
                        .on_click(move |_, window, cx| {
                            if let Some(f) = &manage {
                                f(window, cx);
                            }
                        })
                        .keyboard_focus_ring(),
                ),
        )
        .child(list.flex_1())
        .relative()
        .with_animation("agent-list-in", crate::motion::pop_in(), |el, p| {
            el.top(px(crate::motion::slide_up(p, 5.0)))
                .opacity(crate::motion::settle_opacity(p))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elapsed_time_advances_only_for_live_runs_and_never_uses_wall_time_on_replay() {
        let mut j = WorkSnapshot {
            id: SessionId::generate(),
            worker: None,
            title: "sample".into(),
            phase: WorkPhase::Running,
            details: quench_core::WorkDetails {
                started_at_ms: Some(5_000),
                ..Default::default()
            },
        };
        assert_eq!(duration(&j, 12_000).as_deref(), Some("7s"));
        j.phase = WorkPhase::Unconfirmed;
        assert!(duration(&j, 100_000).is_none());
        j.phase = WorkPhase::Returned;
        j.details.ended_at_ms = Some(10_000);
        assert_eq!(duration(&j, 500_000).as_deref(), Some("5s"));
        j.details.started_at_ms = None;
        j.details.ended_at_ms = None;
        assert!(duration(&j, 999_999).is_none());
    }
}
#[cfg(all(test, feature = "ui-test-support"))]
#[path = "agent_runs_window_tests.rs"]
mod window_tests;
