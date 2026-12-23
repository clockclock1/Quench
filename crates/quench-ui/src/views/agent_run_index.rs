//! Read-only projection of one parent conversation's recorded delegations.
//! A job ID identifies an execution; its worker ID may be reused by later turns.
use super::*;

pub(super) type Entry<'a> = (u64, &'a WorkSnapshot);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Attention,
    Active,
    History,
}
impl From<WorkPhase> for Section {
    fn from(phase: WorkPhase) -> Self {
        match phase {
            WorkPhase::Blocked
            | WorkPhase::Failed
            | WorkPhase::Limited
            | WorkPhase::Unconfirmed => Self::Attention,
            WorkPhase::Queued | WorkPhase::Running => Self::Active,
            WorkPhase::Returned | WorkPhase::Cancelled => Self::History,
        }
    }
}

#[derive(Default)]
pub(super) struct Related<'a> {
    pub parent: Option<Entry<'a>>,
    pub children: Vec<Entry<'a>>,
    pub other_runs: Vec<Entry<'a>>,
}
impl<'a> Related<'a> {
    pub fn find(job: &WorkSnapshot, all: &[Entry<'a>]) -> Self {
        let mut r = Self::default();
        for &(turn, other) in all {
            if other.id == job.id {
                continue;
            }
            if job.details.parent_job.as_ref() == Some(&other.id) {
                r.parent = Some((turn, other));
            } else if other.details.parent_job.as_ref() == Some(&job.id) {
                r.children.push((turn, other));
            } else if job.worker.is_some() && other.worker == job.worker {
                r.other_runs.push((turn, other));
            }
        }
        r
    }
}

/// No synthetic activity from an old transcript. Show only the recorded trace or final report.
pub(super) fn preview(job: &WorkSnapshot, words: &Words) -> Option<String> {
    if active(job.phase) {
        let event = job.details.trace.last()?;
        let kind = trace_label(&event.kind, words);
        Some(match event.label.as_deref().filter(|s| !s.is_empty()) {
            Some(label) => format!("{kind} · {label}"),
            None => kind.into(),
        })
    } else {
        let report = job
            .details
            .report
            .as_deref()?
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())?;
        let mut chars = report.chars();
        let mut line: String = chars.by_ref().take(110).collect();
        if chars.next().is_some() {
            line.push('…');
        }
        Some(line)
    }
}

// Attention, parent delegation, directly delegated runs, other executions of the same worker.
pub(super) fn labels(l: Locale) -> [&'static str; 4] {
    match l {
        Locale::En => [
            "Needs attention",
            "Parent run",
            "Direct child runs",
            "Other runs by this worker",
        ],
        Locale::ZhCn => ["需关注", "上级任务", "直接子任务", "该代理的其他运行"],
        Locale::ZhTw => ["待關注", "上層工作", "直接子工作", "此代理的其他執行"],
        Locale::Ja => [
            "要確認",
            "親の実行",
            "直接の子タスク",
            "同じエージェントの他の実行",
        ],
        Locale::Ko => [
            "확인 필요",
            "상위 실행",
            "직접 하위 작업",
            "같은 에이전트의 다른 실행",
        ],
        Locale::De => [
            "Zu prüfen",
            "Übergeordneter Lauf",
            "Direkte Unteraufträge",
            "Weitere Läufe dieses Agenten",
        ],
        Locale::Fr => [
            "À examiner",
            "Exécution parente",
            "Tâches directement déléguées",
            "Autres exécutions de cet agent",
        ],
        Locale::Es => [
            "Requiere atención",
            "Ejecución superior",
            "Tareas delegadas directamente",
            "Otras ejecuciones de este agente",
        ],
        Locale::PtBr => [
            "Precisa de atenção",
            "Execução superior",
            "Tarefas delegadas diretamente",
            "Outras execuções deste agente",
        ],
    }
}
