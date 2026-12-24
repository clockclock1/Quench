//! Runtime-authored lifecycle of delegated work. A returned report is not verification of a plan item.
use crate::{AgentEvent, SessionId, SessionPersistence, SessionRecord, TurnId};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Process-local generation telemetry. Providers currently report token counters at
/// completion, not as timed increments. Only genuine streamed text/reasoning is
/// measured; the rate is explicitly an estimated UTF-8 bytes/4 tokens per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationState {
    Waiting,
    Streaming,
    Tool,
    Retrying,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationPulse {
    pub sequence: u64,
    pub state: GenerationState,
    /// None: generation is starting or no timed textual output was observed.
    /// Never substitute the parent's speed, prompt tokens, or buffered final text.
    pub estimated_milli_tokens_per_sec: Option<u64>,
}

pub const GENERATION_STALE_AFTER: Duration = Duration::from_secs(3);
const GENERATION_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// One bounded meter per actual model request, using monotonic elapsed time.
/// The first fragment has no interval, so its bytes are not divided by an
/// arbitrarily small duration. Subsequent fragments accumulate without per-chunk
/// integer rounding; short bursts report unknown until enough time has passed.
#[derive(Default)]
pub(crate) struct GenerationMeter {
    started: bool,
    sample_start: Option<Instant>,
    last_delta: Option<Instant>,
    bytes: u64,
    sequence: u64,
}
impl GenerationMeter {
    pub(crate) fn new() -> Self {
        Self::default()
    }
    fn pulse(&mut self, estimate: Option<u64>) -> GenerationPulse {
        self.sequence = self.sequence.saturating_add(1);
        GenerationPulse {
            sequence: self.sequence,
            state: GenerationState::Streaming,
            estimated_milli_tokens_per_sec: estimate,
        }
    }
    pub(crate) fn started(&mut self, _now: Instant) -> Option<GenerationPulse> {
        if self.started {
            return None;
        }
        self.started = true;
        Some(self.pulse(None))
    }
    pub(crate) fn observe(&mut self, delta: &str, now: Instant) -> Option<GenerationPulse> {
        if delta.is_empty() {
            return None;
        }
        let stale = self
            .last_delta
            .is_some_and(|last| now.saturating_duration_since(last) >= GENERATION_STALE_AFTER);
        self.last_delta = Some(now);
        if self.sample_start.is_none() || stale {
            self.started = true;
            self.sample_start = Some(now);
            self.bytes = 0;
            return Some(self.pulse(None));
        }
        self.bytes = self.bytes.saturating_add(delta.len() as u64);
        let elapsed = now.saturating_duration_since(self.sample_start.unwrap());
        if elapsed < GENERATION_SAMPLE_INTERVAL {
            return None;
        }
        let rate = (u128::from(self.bytes) * 250_000_000_000u128 / elapsed.as_nanos().max(1))
            .min(u128::from(u64::MAX)) as u64;
        self.bytes = 0;
        self.sample_start = Some(now);
        Some(self.pulse(Some(rate)))
    }
}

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
    /// A live-only process-local pulse, stripped before writing session history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<GenerationPulse>,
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
    generation_meter: GenerationMeter,
    generation_sequence: u64,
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
            generation_meter: Default::default(),
            generation_sequence: 0,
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
                    job: {
                        let mut checkpoint = self.snapshot.clone();
                        checkpoint.details.generation = None;
                        checkpoint
                    },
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
        self.reset_generation(GenerationState::Waiting);
        self.trace(WorkTraceKind::ModelRequest, Some(model));
    }

    fn set_generation(&mut self, state: GenerationState, estimate: Option<u64>) {
        self.generation_sequence = self.generation_sequence.saturating_add(1);
        self.snapshot.details.generation = Some(GenerationPulse {
            sequence: self.generation_sequence,
            state,
            estimated_milli_tokens_per_sec: estimate,
        });
    }
    fn reset_generation(&mut self, state: GenerationState) {
        self.generation_meter = GenerationMeter::new();
        self.set_generation(state, None);
    }
    pub fn stream_started(&mut self) {
        if let Some(pulse) = self.generation_meter.started(Instant::now()) {
            self.forward_pulse(pulse);
        }
    }
    pub fn stream_delta(&mut self, delta: &str) {
        if let Some(pulse) = self.generation_meter.observe(delta, Instant::now()) {
            self.forward_pulse(pulse);
        }
    }
    /// A durable worker relays only its own raw provider stream telemetry.
    pub fn forward_pulse(&mut self, pulse: GenerationPulse) {
        if self.snapshot.phase != WorkPhase::Running {
            return;
        }
        let state = pulse.state;
        self.set_generation(state, pulse.estimated_milli_tokens_per_sec);
        self.publish(false);
    }
    pub fn stream_waiting(&mut self) {
        if self.snapshot.phase == WorkPhase::Running
            && self
                .snapshot
                .details
                .generation
                .is_some_and(|p| p.state == GenerationState::Streaming)
        {
            self.reset_generation(GenerationState::Waiting);
            self.publish(false);
        }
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
        match kind {
            WorkTraceKind::ToolStarted => self.reset_generation(GenerationState::Tool),
            WorkTraceKind::ToolFinished | WorkTraceKind::ToolError
                if self.active_calls.is_empty() =>
            {
                self.reset_generation(GenerationState::Waiting)
            }
            WorkTraceKind::Retrying => self.reset_generation(GenerationState::Retrying),
            WorkTraceKind::Blocked => self.reset_generation(GenerationState::Waiting),
            _ => {}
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
                d.generation = None;
            } else if phase != WorkPhase::Running {
                d.generation = None;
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

    #[test]
    fn timed_generation_meters_do_not_mix_runs_or_count_a_buffered_first_fragment() {
        let start = Instant::now();
        let mut a = GenerationMeter::new();
        let mut b = GenerationMeter::new();
        assert_eq!(
            a.observe("first", start)
                .unwrap()
                .estimated_milli_tokens_per_sec,
            None
        );
        assert_eq!(
            b.started(start).unwrap().estimated_milli_tokens_per_sec,
            None
        );
        assert!(b.started(start).is_none());
        assert_eq!(
            b.observe("first", start)
                .unwrap()
                .estimated_milli_tokens_per_sec,
            None
        );
        assert!(
            a.observe("xxxx", start + Duration::from_millis(100))
                .is_none()
        );
        assert!(b.observe("", start + Duration::from_millis(150)).is_none());
        let a_rate = a
            .observe(&"a".repeat(36), start + Duration::from_millis(500))
            .unwrap();
        let b_rate = b
            .observe(&"b".repeat(120), start + Duration::from_millis(500))
            .unwrap();
        assert_eq!(a_rate.estimated_milli_tokens_per_sec, Some(20_000));
        assert_eq!(b_rate.estimated_milli_tokens_per_sec, Some(60_000));
        // Multi-second silence is not accounted as live throughput when output resumes.
        assert_eq!(
            a.observe("new", start + Duration::from_secs(4))
                .unwrap()
                .estimated_milli_tokens_per_sec,
            None
        );
        assert_eq!(
            a.observe(&"a".repeat(40), start + Duration::from_millis(4500))
                .unwrap()
                .estimated_milli_tokens_per_sec,
            Some(20_000)
        );
    }

    #[tokio::test]
    async fn nested_rate_receipts_are_identity_bound_reset_on_retry_tool_and_stop() {
        let (events, mut rx) = mpsc::unbounded_channel();
        TARGET
            .scope(
                ProgressTarget {
                    turn_id: 42,
                    events,
                    persistence: None,
                },
                async {
                    let mut parent = WorkLease::start("outer", WorkPhase::Running).unwrap();
                    let id = parent.id();
                    let mut nested = CURRENT_JOB
                        .scope(id.clone(), async {
                            WorkLease::start("nested", WorkPhase::Running).unwrap()
                        })
                        .await;
                    let child = nested.id();
                    let pulse = |rate| GenerationPulse {
                        sequence: 99,
                        state: GenerationState::Streaming,
                        estimated_milli_tokens_per_sec: Some(rate),
                    };
                    parent.request("fixture", crate::ThinkingLevel::Off);
                    nested.request("fixture", crate::ThinkingLevel::Off);
                    parent.forward_pulse(pulse(3500));
                    nested.forward_pulse(pulse(9000));
                    parent.trace(WorkTraceKind::Retrying, None);
                    nested.tool_edge(WorkTraceKind::ToolStarted, "call", Some("read_file"));
                    assert_eq!(
                        parent.snapshot.details.generation.unwrap().state,
                        GenerationState::Retrying
                    );
                    assert_eq!(
                        nested.snapshot.details.generation.unwrap().state,
                        GenerationState::Tool
                    );
                    assert_eq!(
                        parent
                            .snapshot
                            .details
                            .generation
                            .unwrap()
                            .estimated_milli_tokens_per_sec,
                        None
                    );
                    nested.tool_edge(WorkTraceKind::ToolFinished, "call", Some("read_file"));
                    parent.request("fallback", crate::ThinkingLevel::Off);
                    parent.forward_pulse(pulse(1200));
                    nested.update(WorkPhase::Cancelled);
                    parent.finish(WorkPhase::Returned, Some("synthetic"));
                    assert!(
                        parent.snapshot.details.generation.is_none()
                            && nested.snapshot.details.generation.is_none()
                    );
                    assert!(nested.snapshot.details.parent_job.as_ref() == Some(&id));
                    let mut observed = std::collections::HashMap::new();
                    while let Ok(AgentEvent::WorkUpdated { turn_id: 42, job }) = rx.try_recv() {
                        if let Some(rate) = job
                            .details
                            .generation
                            .and_then(|p| p.estimated_milli_tokens_per_sec)
                        {
                            observed.entry(job.id).or_insert_with(Vec::new).push(rate);
                        }
                    }
                    assert_eq!(observed[&id], vec![3500, 1200]);
                    assert_eq!(observed[&child], vec![9000]);
                },
            )
            .await;
    }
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
