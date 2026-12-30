//! Direct conversation-model and tool metrics. Turn checkpoints replace older revisions.
use crate::llm::ProviderUsage;
use crate::{AgentEvent, SessionRecord, TurnId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::num::NonZeroU64;

/// Approximate input composition of one actual model request, after compaction and tool selection.
/// Numbers only: we never save the prompt, schema, attachment or hidden reasoning in this snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestContext {
    pub request: u64,
    pub system: u64,
    pub conversation: u64,
    pub tool_schemas: u64,
    pub tool_calls: u64,
    pub tool_results: u64,
    pub reasoning: u64,
    pub images: u32,
    pub reported_prompt: Option<u32>,
}

impl RequestContext {
    pub fn estimated_tokens(self) -> u64 {
        [
            self.system,
            self.conversation,
            self.tool_schemas,
            self.tool_calls,
            self.tool_results,
            self.reasoning,
        ]
        .into_iter()
        .fold(0u64, u64::saturating_add)
    }

    /// Returns the prompt token count suitable for UI/TUI context occupancy gauges.
    ///
    /// Normally prefers the provider-reported `prompt_tokens`. If the provider reports an
    /// implausibly tiny value (`< 25%` of a substantial local estimate `>= 16_000`, e.g. an
    /// upstream proxy returning uncached-only input during a cache glitch), falls back to
    /// [`Self::estimated_tokens`] so the context meter never collapses to `<1%`.
    pub fn display_tokens(self) -> u64 {
        let est = self.estimated_tokens();
        match self.reported_prompt.map(u64::from) {
            Some(rep) if est >= 16_000 && rep < est / 4 => est,
            Some(rep) => rep,
            None => est,
        }
    }

    pub(crate) fn measure(request: &crate::llm::LlmRequest) -> Self {
        use crate::conversation::Role;
        let mut result = Self::default();
        for m in &request.messages {
            let bytes = m.content.len() as u64;
            match m.role {
                Role::System => result.system += bytes,
                Role::User | Role::Assistant => result.conversation += bytes,
                Role::Tool => result.tool_results += bytes,
            }
            for call in &m.tool_calls {
                result.tool_calls +=
                    (call.id.len() + call.name.len() + call.arguments.len()) as u64;
            }
            if !m.tool_calls.is_empty() {
                result.reasoning += m.reasoning_content.as_deref().map_or(0, str::len) as u64;
            }
            result.images = result.images.saturating_add(m.images.len() as u32);
        }
        // Count schema bytes without allocating or retaining a serialized copy.
        #[derive(Default)]
        struct ByteCount(u64);
        impl std::io::Write for ByteCount {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += bytes.len() as u64;
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut size = ByteCount::default();
        for tool in &request.tools {
            let _ = serde_json::to_writer(&mut size, tool);
        }
        result.tool_schemas = size.0;
        for bytes in [
            &mut result.system,
            &mut result.conversation,
            &mut result.tool_schemas,
            &mut result.tool_calls,
            &mut result.tool_results,
            &mut result.reasoning,
        ] {
            *bytes = bytes.div_ceil(4);
        }
        result
    }
}

/// Counters for one turn. Missing token measurements are distinct from a measured zero.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnMetrics {
    /// Last provider input for this turn; absent in older transcripts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<RequestContext>,
    revision: u64,
    steps: u64,
    model_us: u64,
    request_pending: bool,
    has_model_sample: bool,
    tool_us: u64,
    prompt: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
    read: Option<u64>,
    uncached: Option<u64>,
    cache_denominator: u64,
    cache_numerator: u64,
    first_token_us: u64,
    first_token_samples: u64,
    generation_us: u64,
    generation_tokens: u64,
    partial: bool,
}

fn add(dst: &mut Option<u64>, value: Option<u64>) {
    if let Some(n) = value {
        *dst = Some(dst.unwrap_or(0).saturating_add(n));
    }
}

impl TurnMetrics {
    pub(crate) fn request_pending(&self) -> bool {
        self.request_pending
    }
    pub(crate) fn advance(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
    pub(crate) fn step(&mut self) {
        self.steps = self.steps.saturating_add(1);
    }
    pub(crate) fn begin_request(&mut self, mut context: RequestContext) {
        context.request = self.context.map_or(1, |old| old.request.saturating_add(1));
        self.context = Some(context);
        self.request_pending = true;
    }
    pub(crate) fn tool(&mut self, us: u64) {
        self.tool_us = self.tool_us.saturating_add(us);
    }
    fn usage(&mut self, u: ProviderUsage) {
        let p = u.prompt_tokens.map(u64::from);
        let c = u.completion_tokens.map(u64::from);
        let r = u
            .cache_read_tokens
            .map(u64::from)
            .filter(|&read| p.is_none_or(|prompt| read <= prompt));
        add(&mut self.prompt, p);
        add(&mut self.output, c);
        add(&mut self.total, p.zip(c).map(|(p, c)| p + c));
        add(&mut self.read, r);
        if let Some((p, r)) = p.zip(r) {
            add(&mut self.uncached, Some(p - r));
            self.cache_denominator = self.cache_denominator.saturating_add(p);
            self.cache_numerator = self.cache_numerator.saturating_add(r);
        }
        self.partial |= p.is_none() || c.is_none() || r.is_none();
    }
    pub(crate) fn request(
        &mut self,
        usage: ProviderUsage,
        elapsed_us: u64,
        first_us: Option<u64>,
        streamed_interval: bool,
    ) {
        self.request_pending = false;
        self.has_model_sample = true;
        self.model_us = self.model_us.saturating_add(elapsed_us);
        self.usage(usage);
        if let Some(context) = &mut self.context {
            context.reported_prompt = usage.prompt_tokens;
        }
        if let Some(ttft) = first_us {
            self.first_token_us = self.first_token_us.saturating_add(ttft);
            self.first_token_samples = self.first_token_samples.saturating_add(1);
        } else {
            self.partial = true;
        }
        let span = first_us.and_then(|first| elapsed_us.checked_sub(first));
        if let (true, Some(span), Some(output)) = (streamed_interval, span, usage.completion_tokens)
            && span > 0
            && output > 0
        {
            self.generation_us = self.generation_us.saturating_add(span);
            self.generation_tokens = self.generation_tokens.saturating_add(u64::from(output));
        } else {
            self.partial = true;
        }
    }
}

/// Popup summary. Ratios and averages use matched samples, not an average of averages.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SessionStats {
    pub turns: u64,
    pub steps: u64,
    pub total_tokens: Option<u64>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub uncached_input_tokens: Option<u64>,
    pub model_ms: Option<u64>,
    pub tool_ms: Option<u64>,
    pub cache_hit_percent: Option<f64>,
    pub mean_ttft_ms: Option<f64>,
    pub output_tps: Option<f64>,
    pub partial: bool,
}

#[derive(Clone, Debug, Default)]
struct Entry {
    counters: TurnMetrics,
    measured: bool,
    pending_legacy: Option<(u32, u32)>,
}
impl Entry {
    fn flush_legacy(&mut self) {
        if let Some((p, c)) = self.pending_legacy.take() {
            self.counters.usage(ProviderUsage {
                prompt_tokens: Some(p),
                completion_tokens: Some(c),
                cache_read_tokens: None,
            });
        }
    }
}
/// One accumulator per session. Rebuild from the retained log after a rewind/fork.
#[derive(Default, Clone, Debug)]
pub struct SessionMetrics {
    turns: BTreeMap<TurnId, Entry>,
}
impl SessionMetrics {
    fn checkpoint(&mut self, id: TurnId, counters: &TurnMetrics) {
        let e = self.turns.entry(id).or_default();
        if !e.measured || counters.revision >= e.counters.revision {
            *e = Entry {
                counters: counters.clone(),
                measured: true,
                pending_legacy: None,
            };
        }
    }
    /// Observe live cumulative checkpoints, ignoring unrelated events.
    pub fn observe_event(&mut self, event: &AgentEvent) {
        if let AgentEvent::TurnMetrics { turn_id, metrics } = event {
            self.checkpoint(*turn_id, metrics);
        }
    }
    /// Observe the next record in chronological order. Legacy logs never supply timing/cache estimates.
    pub fn observe_record(&mut self, record: &SessionRecord) {
        match record {
            SessionRecord::TurnMetrics {
                turn_id, metrics, ..
            } => self.checkpoint(*turn_id, metrics),
            SessionRecord::UserMessage { turn_id, .. } => {
                self.turns.entry(*turn_id).or_default();
            }
            SessionRecord::UsageUpdated {
                turn_id,
                prompt_tokens,
                completion_tokens,
                ..
            } => {
                let e = self.turns.entry(*turn_id).or_default();
                if !e.measured {
                    e.pending_legacy = Some((*prompt_tokens, *completion_tokens));
                }
            }
            SessionRecord::AssistantMessage { turn_id, .. } => {
                let e = self.turns.entry(*turn_id).or_default();
                if !e.measured {
                    e.counters.step();
                    e.flush_legacy();
                }
            }
            _ => {}
        }
    }
    pub fn from_records(records: &[SessionRecord]) -> Self {
        let mut result = Self::default();
        for record in records {
            result.observe_record(record);
        }
        result
    }
    pub fn stats(&self) -> SessionStats {
        let mut s = SessionStats {
            turns: self.turns.len() as u64,
            ..Default::default()
        };
        let (mut model, mut tools) = (None, None);
        let (mut read, mut denom, mut first, mut samples, mut output, mut span) =
            (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
        for e in self.turns.values() {
            let mut e = e.clone();
            e.flush_legacy();
            let t = &e.counters;
            s.steps = s.steps.saturating_add(t.steps);
            add(&mut s.prompt_tokens, t.prompt);
            add(&mut s.completion_tokens, t.output);
            add(&mut s.total_tokens, t.total);
            add(&mut s.uncached_input_tokens, t.uncached);
            add(&mut s.cache_read_tokens, t.read);
            if e.measured {
                if t.has_model_sample || !t.request_pending {
                    add(&mut model, Some(t.model_us));
                }
                add(&mut tools, Some(t.tool_us));
            }
            read = read.saturating_add(t.cache_numerator);
            denom = denom.saturating_add(t.cache_denominator);
            first = first.saturating_add(t.first_token_us);
            samples = samples.saturating_add(t.first_token_samples);
            output = output.saturating_add(t.generation_tokens);
            span = span.saturating_add(t.generation_us);
            s.partial |= !e.measured || t.partial || t.request_pending;
        }
        s.model_ms = model.map(|us| us / 1000);
        s.tool_ms = tools.map(|us| us / 1000);
        s.cache_hit_percent =
            NonZeroU64::new(denom).map(|denom| read as f64 * 100.0 / denom.get() as f64);
        s.mean_ttft_ms =
            NonZeroU64::new(samples).map(|samples| first as f64 / (samples.get() as f64 * 1000.0));
        s.output_tps =
            NonZeroU64::new(span).map(|span| output as f64 * 1_000_000.0 / span.get() as f64);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_context_categorizes_only_numbers_and_keeps_the_provider_total_distinct() {
        use crate::conversation::{Message, ToolCall};
        let call = ToolCall::new("id", "read", "{}");
        let request = crate::llm::LlmRequest::new(
            "m",
            vec![
                Message::system("1234"),
                Message::user_with_images("你好", vec!["private-image".into()]),
                Message::assistant_with_reasoning("ok", Some("thought".into()), vec![call.clone()]),
                Message::tool(&call, "result"),
            ],
            vec![quench_tools::ToolSpec {
                name: "read".into(),
                description: "private spec".into(),
                parameters_schema: serde_json::json!({}),
            }],
        );
        let c = RequestContext::measure(&request);
        assert_eq!(
            (
                c.system,
                c.conversation,
                c.tool_calls,
                c.tool_results,
                c.reasoning,
                c.images
            ),
            (1, 2, 2, 2, 2, 1)
        );
        assert!(c.tool_schemas > 0);
        let mut m = TurnMetrics::default();
        m.begin_request(c);
        m.request(usage(99, 3, None), 12, None, false);
        assert_eq!(m.context.unwrap().reported_prompt, Some(99));
        assert_ne!(m.context.unwrap().estimated_tokens(), 99);
        let disk = serde_json::to_string(&m).unwrap();
        assert!(!disk.contains("private") && !disk.contains("thought"));
        assert_eq!(serde_json::from_str::<TurnMetrics>(&disk).unwrap(), m);
        m.begin_request(c);
        assert_eq!(
            (
                m.context.unwrap().request,
                m.context.unwrap().reported_prompt
            ),
            (2, None)
        );
        assert!(
            serde_json::from_str::<TurnMetrics>(r#"{"revision":1}"#)
                .unwrap()
                .context
                .is_none()
        );
    }
    fn usage(p: u32, c: u32, r: Option<u32>) -> ProviderUsage {
        ProviderUsage {
            prompt_tokens: Some(p),
            completion_tokens: Some(c),
            cache_read_tokens: r,
        }
    }
    fn record(turn_id: TurnId, t: &TurnMetrics) -> SessionRecord {
        SessionRecord::TurnMetrics {
            timestamp_ms: 100,
            turn_id,
            metrics: t.clone(),
        }
    }

    #[test]
    fn telemetry_weights_requests_and_replay_is_idempotent() {
        let mut t = TurnMetrics::default();
        t.step();
        t.advance();
        let initial = record(1, &t);
        t.request(usage(100, 30, Some(90)), 4_000_000, Some(1_000_000), true);
        t.tool(500_000);
        t.advance();
        let first = record(1, &t);
        t.step();
        t.request(usage(300, 20, Some(30)), 3_000_000, Some(2_000_000), true);
        t.advance();
        let final_record = record(1, &t);
        let json = serde_json::to_string(&final_record).unwrap();
        let decoded = serde_json::from_str(&json).unwrap();
        let mut session =
            SessionMetrics::from_records(&[initial, first.clone(), final_record, first, decoded]);
        session.observe_event(&AgentEvent::TurnMetrics {
            turn_id: 1,
            metrics: t,
        });
        let s = session.stats();
        assert_eq!((s.turns, s.steps), (1, 2));
        assert_eq!(
            (s.total_tokens, s.prompt_tokens, s.completion_tokens),
            (Some(450), Some(400), Some(50))
        );
        assert_eq!(
            (
                s.cache_read_tokens,
                s.uncached_input_tokens,
                s.cache_hit_percent
            ),
            (Some(120), Some(280), Some(30.0))
        );
        assert_eq!(
            (s.model_ms, s.tool_ms, s.mean_ttft_ms, s.output_tps),
            (Some(7000), Some(500), Some(1500.0), Some(12.5))
        );
        assert!(!s.partial);
    }

    #[test]
    fn unavailable_is_not_zero_or_a_fabricated_rate() {
        let mut t = TurnMetrics::default();
        t.step();
        t.request(usage(7, 0, None), 9000, None, false);
        let record = record(1, &t);
        let s = SessionMetrics::from_records(&[record]).stats();
        assert_eq!(
            (s.total_tokens, s.completion_tokens, s.model_ms, s.tool_ms),
            (Some(7), Some(0), Some(9), Some(0))
        );
        assert_eq!(
            (
                s.cache_read_tokens,
                s.uncached_input_tokens,
                s.mean_ttft_ms,
                s.output_tps
            ),
            (None, None, None, None)
        );
        assert!(s.partial);
        assert_eq!(SessionMetrics::default().stats(), SessionStats::default());
    }

    #[test]
    fn legacy_cumulative_snapshots_cancel_and_rewind() {
        let user = |turn_id| SessionRecord::UserMessage {
            timestamp_ms: 0,
            turn_id,
            content: String::new(),
            images: vec![],
        };
        let usage = |p, c| SessionRecord::UsageUpdated {
            timestamp_ms: 0,
            turn_id: 1,
            prompt_tokens: p,
            completion_tokens: c,
        };
        let records = vec![
            user(1),
            usage(10, 1),
            usage(10, 2),
            SessionRecord::TurnCancelled {
                timestamp_ms: 7,
                turn_id: 1,
            },
            user(2),
        ];
        let s = SessionMetrics::from_records(&records).stats();
        assert_eq!(
            (s.turns, s.total_tokens, s.model_ms, s.tool_ms),
            (2, Some(12), None, None)
        );
        assert!(s.partial);
        assert_eq!(SessionMetrics::from_records(&records[..4]).stats().turns, 1);
    }
}
