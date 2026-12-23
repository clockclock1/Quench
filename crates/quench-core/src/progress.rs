//! Runtime-authored lifecycle of delegated work. A returned report is not verification of a plan item.
use crate::{AgentEvent, SessionId, SessionPersistence, SessionRecord, TurnId};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkPhase {
    Queued,
    Running,
    Blocked,
    Returned,
    Limited,
    Failed,
    Cancelled,
    Unconfirmed,
}
impl WorkPhase {
    /// An actual terminal event, irrespective of success.
    pub fn settled(self) -> bool {
        matches!(
            self,
            Self::Returned | Self::Limited | Self::Failed | Self::Cancelled
        )
    }
}
/// Streaming is represented by a phase edge, never the contents of model reasoning,
/// private tool arguments/results, command output, or arbitrary provider frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkTraceKind {
    ModelRequest,
    Responding,
    ToolStarted,
    ToolFinished,
    ToolError,
    Retrying,
    Blocked,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkTrace {
    pub at_ms: u64,
    pub kind: WorkTraceKind,
    /// Run-local invocation number; provider ids and tool payloads are never persisted here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<u32>,
    pub label: Option<String>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkDetails {
    pub revision: u64,
    pub role: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<crate::ThinkingLevel>,
    pub queued_at_ms: Option<u64>,
    pub started_at_ms: Option<u64>,
    pub ended_at_ms: Option<u64>,
    pub parent_job: Option<SessionId>,
    /// Number of observed model requests (not token count), including fallback attempts.
    pub steps: u32,
    pub tool_calls: u32,
    pub trace: Vec<WorkTrace>,
    pub dropped: u32,
    pub report: Option<String>,
}
const TRACE_LIMIT: usize = 32;
fn clipped(text: &str, cap: usize) -> String {
    let mut it = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    let mut out: String = it.by_ref().take(cap).collect();
    if it.next().is_some() {
        out.push('…');
    }
    out
}
tokio::task_local! { pub(crate) static CURRENT_JOB:SessionId; }
/// One identity per delegated job or worker follow-up, scoped to its originating parent turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkSnapshot {
    pub id: SessionId,
    pub title: String,
    /// Durable child conversation, if created. A follow-up gets a new job id but keeps its child link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<SessionId>,
    pub phase: WorkPhase,
    #[serde(default)]
    pub details: WorkDetails,
}
#[derive(Clone)]
pub(crate) struct ProgressTarget {
    pub turn_id: TurnId,
    pub events: mpsc::UnboundedSender<AgentEvent>,
    pub persistence: Option<SessionPersistence>,
}
tokio::task_local! {pub(crate) static TARGET:ProgressTarget;}
pub(crate) struct WorkLease {
    target: ProgressTarget,
    snapshot: WorkSnapshot,
    active_calls: std::collections::BTreeMap<String, u32>,
}
impl WorkLease {
    #[cfg(test)]
    pub fn start(title: &str, phase: WorkPhase) -> Option<Self> {
        Self::configured(title, phase, None, None, None, None)
    }
    pub fn configured(
        title: &str,
        phase: WorkPhase,
        worker: Option<SessionId>,
        role: Option<&str>,
        model: Option<&str>,
        thinking: Option<crate::ThinkingLevel>,
    ) -> Option<Self> {
        let target = TARGET.try_with(Clone::clone).ok()?;
        let now = crate::session::now_ms();
        let mut this = Self {
            target,
            active_calls: Default::default(),
            snapshot: WorkSnapshot {
                id: SessionId::generate(),
                worker,
                title: clipped(title.lines().next().unwrap_or("").trim(), 100),
                phase,
                details: WorkDetails {
                    role: role.map(|s| clipped(s, 100)),
                    model: model.map(|s| clipped(s, 128)),
                    thinking,
                    parent_job: CURRENT_JOB.try_with(Clone::clone).ok(),
                    queued_at_ms: Some(now),
                    started_at_ms: (phase == WorkPhase::Running).then_some(now),
                    ..Default::default()
                },
            },
        };
        this.publish(true);
        Some(this)
    }
    pub fn id(&self) -> SessionId {
        self.snapshot.id.clone()
    }
    pub fn began(&mut self, worker: Option<SessionId>) {
        self.snapshot.worker = worker;
        self.update(WorkPhase::Running);
    }
    fn publish(&mut self, durable: bool) {
        self.snapshot.details.revision = self.snapshot.details.revision.saturating_add(1);
        let t = &self.target;
        if durable
            && let Some(p) = &t.persistence
            && let Err(err) = p.store.append_record(
                &p.session_id,
                &SessionRecord::WorkUpdated {
                    timestamp_ms: crate::session::now_ms(),
                    turn_id: t.turn_id,
                    job: self.snapshot.clone(),
                },
            )
        {
            tracing::warn!(%err,"could not journal delegation progress");
        }
        let _ = t.events.send(AgentEvent::WorkUpdated {
            turn_id: t.turn_id,
            job: self.snapshot.clone(),
        });
    }
    pub fn request_if_new(&mut self, number: u64, model: &str, thinking: crate::ThinkingLevel) {
        if number > u64::from(self.snapshot.details.steps) {
            self.request(model, thinking);
        }
    }
    pub fn request(&mut self, model: &str, thinking: crate::ThinkingLevel) {
        if self.snapshot.phase.settled() {
            return;
        }
        self.snapshot.details.model = Some(clipped(model, 128));
        self.snapshot.details.thinking = Some(thinking);
        self.trace(WorkTraceKind::ModelRequest, Some(model));
    }
    pub fn tool_edge(&mut self, kind: WorkTraceKind, id: &str, name: Option<&str>) {
        let call = match kind {
            WorkTraceKind::ToolStarted => {
                let n = self.snapshot.details.tool_calls.saturating_add(1);
                if !id.is_empty() && id.len() <= 128 && self.active_calls.len() < 64 {
                    self.active_calls.insert(id.to_owned(), n);
                }
                Some(n)
            }
            WorkTraceKind::ToolFinished | WorkTraceKind::ToolError => self.active_calls.remove(id),
            _ => self.active_calls.get(id).copied(),
        };
        self.record(kind, name, call);
    }
    pub fn trace(&mut self, kind: WorkTraceKind, label: Option<&str>) {
        self.record(kind, label, None);
    }
    fn record(&mut self, kind: WorkTraceKind, label: Option<&str>, call: Option<u32>) {
        if self.snapshot.phase.settled() {
            return;
        }
        let d = &mut self.snapshot.details;
        if kind == WorkTraceKind::Responding && d.trace.last().is_some_and(|e| e.kind == kind) {
            return;
        }
        if kind == WorkTraceKind::ModelRequest {
            d.steps = d.steps.saturating_add(1);
        }
        if kind == WorkTraceKind::ToolStarted {
            d.tool_calls = d.tool_calls.saturating_add(1);
        }
        if d.trace.len() >= TRACE_LIMIT {
            d.trace.remove(0);
            d.dropped = d.dropped.saturating_add(1);
        }
        d.trace.push(WorkTrace {
            at_ms: crate::session::now_ms(),
            kind,
            call,
            label: label.map(|s| clipped(s, 96)),
        });
        let total = d.dropped.saturating_add(d.trace.len() as u32);
        // Compact checkpoints for crash recovery; every terminal/phase transition
        // always journals the latest tail. Never write one record per output token.
        self.publish(total <= 8 || total.is_power_of_two());
    }
    pub fn finish(&mut self, phase: WorkPhase, report: Option<&str>) {
        if self.snapshot.phase.settled() {
            return;
        }
        self.snapshot.details.report = report
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clipped(s, 1024));
        self.update(phase);
    }
    pub fn update(&mut self, phase: WorkPhase) {
        if !self.snapshot.phase.settled() && self.snapshot.phase != phase {
            let d = &mut self.snapshot.details;
            let now = crate::session::now_ms();
            if phase == WorkPhase::Running && d.started_at_ms.is_none() {
                d.started_at_ms = Some(now);
            }
            if phase.settled() {
                d.ended_at_ms = Some(now.max(d.started_at_ms.unwrap_or(0)));
            }
            self.snapshot.phase = phase;
            self.publish(true);
        }
    }
}

impl Drop for WorkLease {
    fn drop(&mut self) {
        self.update(WorkPhase::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn snapshots_bound_trace_size_and_preserve_terminal_identity_report_and_revision() {
        let (events, mut rx) = mpsc::unbounded_channel();
        let parent = SessionId::generate();
        let final_job = TARGET
            .scope(
                ProgressTarget {
                    turn_id: 7,
                    events,
                    persistence: None,
                },
                CURRENT_JOB.scope(parent.clone(), async {
                    let mut l = WorkLease::configured(
                        "read",
                        WorkPhase::Queued,
                        None,
                        Some("builtin:reviewer"),
                        Some("actual"),
                        Some(crate::ThinkingLevel::Low),
                    )
                    .unwrap();
                    l.began(None);
                    l.request("actual", crate::ThinkingLevel::Low);
                    for _ in 0..640 {
                        l.trace(WorkTraceKind::Responding, None);
                    }
                    for name in 0..80 {
                        l.trace(WorkTraceKind::ToolStarted, Some(&format!("file_{name}")));
                        l.trace(WorkTraceKind::ToolFinished, Some("read_file"));
                    }
                    l.finish(WorkPhase::Returned, Some(&"界".repeat(1500)));
                    let frozen = l.snapshot.clone();
                    l.update(WorkPhase::Running);
                    l.request("not-used", crate::ThinkingLevel::High);
                    assert_eq!(l.snapshot, frozen);
                    frozen
                }),
            )
            .await;
        let d = &final_job.details;
        assert_eq!(d.parent_job.as_ref(), Some(&parent));
        assert_eq!(d.tool_calls, 80);
        assert_eq!(d.steps, 1);
        assert_eq!(d.trace.len(), TRACE_LIMIT);
        assert_eq!(d.dropped, 162 - TRACE_LIMIT as u32);
        assert_eq!(d.report.as_ref().unwrap().chars().count(), 1025);
        assert!(d.ended_at_ms >= d.started_at_ms && d.started_at_ms >= d.queued_at_ms);
        let mut last = 0;
        let mut terminal = 0;
        while let Ok(AgentEvent::WorkUpdated { turn_id: 7, job }) = rx.try_recv() {
            assert_eq!(job.id, final_job.id);
            assert!(job.details.revision > last);
            last = job.details.revision;
            if job.phase.settled() {
                terminal += 1;
                assert_eq!(job, final_job);
            }
        }
        assert_eq!(terminal, 1);
        assert!(last < 180, "stream chunks must coalesce");
        let legacy: WorkSnapshot = serde_json::from_value(
            serde_json::json!({"id":"old","title":"legacy","phase":"returned"}),
        )
        .unwrap();
        assert_eq!(legacy.details, WorkDetails::default());
    }

    #[tokio::test]
    async fn parallel_same_name_calls_keep_distinct_local_ids_without_serializing_provider_ids() {
        let (events, _) = mpsc::unbounded_channel();
        TARGET
            .scope(
                ProgressTarget {
                    turn_id: 2,
                    events,
                    persistence: None,
                },
                async {
                    let mut l = WorkLease::start("inspect", WorkPhase::Running).unwrap();
                    for id in ["provider_private_abc", "provider_private_xyz"] {
                        l.tool_edge(WorkTraceKind::ToolStarted, id, Some("read_file"));
                    }
                    l.tool_edge(
                        WorkTraceKind::ToolFinished,
                        "provider_private_xyz",
                        Some("read_file"),
                    );
                    l.tool_edge(
                        WorkTraceKind::ToolError,
                        "provider_private_abc",
                        Some("read_file"),
                    );
                    assert_eq!(
                        l.snapshot
                            .details
                            .trace
                            .iter()
                            .map(|r| r.call)
                            .collect::<Vec<_>>(),
                        [Some(1), Some(2), Some(2), Some(1)]
                    );
                    assert!(
                        !serde_json::to_string(&l.snapshot)
                            .unwrap()
                            .contains("provider_private")
                    );
                },
            )
            .await;
    }

    #[tokio::test]
    async fn abandoned_queued_work_is_cancelled_and_recovery_cannot_overwrite_a_terminal_phase() {
        let (events, mut rx) = mpsc::unbounded_channel();
        TARGET
            .scope(
                ProgressTarget {
                    turn_id: 4,
                    events,
                    persistence: None,
                },
                async {
                    let _abandoned = WorkLease::start("not started", WorkPhase::Queued).unwrap();
                    let mut active = WorkLease::start("review", WorkPhase::Queued).unwrap();
                    let child = SessionId::generate();
                    active.began(Some(child.clone()));
                    active.update(WorkPhase::Blocked);
                    active.update(WorkPhase::Running);
                    active.update(WorkPhase::Failed);
                    active.update(WorkPhase::Returned);
                    assert_eq!(active.snapshot.worker, Some(child));
                },
            )
            .await;
        let mut phases = std::collections::BTreeMap::<String, Vec<WorkPhase>>::new();
        while let Ok(AgentEvent::WorkUpdated { turn_id, job }) = rx.try_recv() {
            assert_eq!(turn_id, 4);
            phases.entry(job.title).or_default().push(job.phase);
        }
        use WorkPhase::*;
        assert_eq!(phases["not started"], [Queued, Cancelled]);
        assert_eq!(
            phases["review"],
            [Queued, Running, Blocked, Running, Failed]
        );
    }
}
