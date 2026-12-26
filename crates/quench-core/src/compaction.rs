//! Context budgeting and history compaction.
//!
//! Long sessions eventually exceed the model's context window. Instead of failing the turn, the
//! runtime replaces the oldest complete turns with a structured summary produced by the model
//! itself, keeping the system prompt and the most recent turns verbatim.
//!
//! Splitting is only ever allowed on a `user` message boundary, so a tool call batch and its
//! results are never separated. Repeated compactions roll the previous summary forward instead of
//! summarizing it again, and the hidden reasoning of the kept assistant messages is cloned through
//! untouched.

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::conversation::{Conversation, Message, Role};
use crate::error::LlmError;
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent};

/// Number of most recent user turns kept verbatim by default.
pub const DEFAULT_KEEP_RECENT_TURNS: usize = 2;

/// Number of most recent assistant/tool steps kept verbatim when compacting inside a single turn.
pub const DEFAULT_KEEP_RECENT_STEPS: usize = 6;

/// Conservative ratio of available input budget at which pre-flight compaction runs mid-turn.
pub const PREFLIGHT_COMPACT_TRIGGER_RATIO: f32 = 0.88;

/// Multiplicative safety margin added for provider message framing and tokenization skew.
pub const REQUEST_OVERHEAD_MARGIN_PCT: f64 = 0.08;

/// Fixed per-request framing overhead added to the pre-flight estimate.
pub const REQUEST_OVERHEAD_FIXED_TOKENS: u64 = 256;

/// Conservative token allowance per inline image attachment.
pub const IMAGE_ESTIMATE_TOKENS: u64 = 1_024;

/// Fallback output token reservation when no explicit `max_output_tokens` cap is configured.
pub const DEFAULT_OUTPUT_RESERVE_TOKENS: u64 = 4_096;

/// Per-message overhead (role markers, separators) added to the character estimate.
const MESSAGE_OVERHEAD_TOKENS: u64 = 6;

/// Per-tool-call overhead added to the character estimate.
const TOOL_CALL_OVERHEAD_TOKENS: u64 = 10;

/// Marker injected when an oversized tool output is clipped to fit the pre-flight context budget.
pub const TOOL_OUTPUT_TRIM_MARKER: &str = "[trimmed for context budget";

/// Number of characters of the summary exposed in [`CompactionOutcome::summary_preview`].
const PREVIEW_CHARS: usize = 160;

/// Prefix used for the synthetic summary message that replaces the dropped history.
pub const SUMMARY_PREFIX: &str = "[Conversation Summary]";

/// Assistant acknowledgement that follows the synthetic summary message.
pub const SUMMARY_ACK: &str = "Understood. Continuing from the compacted conversation summary.";

/// Longest rolling summary kept across compactions, counted in characters.
///
/// The limit applies to everything rendered under the [`SUMMARY_PREFIX`] line, so a rendered
/// summary is at most this many characters plus the length of the prefix.
pub const MAX_ROLLING_SUMMARY_CHARS: usize = 6_000;

/// Character budget for the summary body rendered under [`SUMMARY_PREFIX`].
///
/// One character is reserved for the newline that ends the prefix line, which keeps a rendered
/// summary within `SUMMARY_PREFIX` plus [`MAX_ROLLING_SUMMARY_CHARS`] characters.
const SUMMARY_BODY_BUDGET: usize = MAX_ROLLING_SUMMARY_CHARS - 1;

/// Effective automatic context compression strategy, shared by the runtime and desktop gauge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContextCompactionPolicy {
    /// Classic whole-transcript compaction at one configured threshold.
    Fixed {
        /// Fraction at which conventional automatic compaction runs.
        threshold: f32,
    },
    /// Model-driven tiered compression; classic compaction is only a fallback.
    Adaptive {
        /// Usage fraction at which ACP enters its high-pressure nudge band.
        high_pressure: f32,
        /// Usage fraction at which conventional fallback compaction becomes eligible.
        fallback: f32,
        /// Usage fraction at which ACP's emergency nudge overrides its normal cadence.
        emergency: f32,
    },
}

impl ContextCompactionPolicy {
    /// Computes the effective strategy from the same ACP config the runtime uses.
    pub fn from_acp(acp: &crate::acp::AcpConfig, configured_ratio: f32) -> Self {
        if acp.enabled {
            Self::Adaptive {
                high_pressure: acp.nudge.max_context_limit_pct as f32,
                fallback: configured_ratio.max(0.92),
                emergency: acp.nudge.emergency_threshold_pct as f32,
            }
        } else {
            Self::Fixed {
                threshold: configured_ratio,
            }
        }
    }

    /// Fraction at which the runtime uses conventional whole-transcript compaction.
    pub fn fallback_threshold(self) -> f32 {
        match self {
            Self::Fixed { threshold } => threshold,
            Self::Adaptive { fallback, .. } => fallback,
        }
    }
}

#[cfg(test)]
mod context_policy_tests {
    use super::*;

    #[test]
    fn context_policy_uses_configured_pressure_bands_and_runtime_fallback_floor() {
        let mut config = crate::AgentConfig::new("test").with_auto_compact_ratio(0.80);
        let mut acp = crate::acp::AcpConfig::default_for_window(32_768);
        acp.nudge.max_context_limit_pct = 0.72;
        acp.nudge.emergency_threshold_pct = 0.94;
        config = config.with_acp(acp);
        assert_eq!(
            config.context_compaction_policy(),
            ContextCompactionPolicy::Adaptive {
                high_pressure: 0.72,
                fallback: 0.92,
                emergency: 0.94,
            }
        );
        config = config.with_auto_compact_ratio(0.98);
        assert_eq!(
            config.context_compaction_policy().fallback_threshold(),
            0.98
        );
        config.acp.enabled = false;
        assert_eq!(
            config.context_compaction_policy(),
            ContextCompactionPolicy::Fixed { threshold: 0.98 }
        );
    }
}

/// Estimated context usage of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextBudget {
    /// Tokens the transcript is estimated to occupy.
    pub estimated_tokens: u64,
    /// Configured context window of the model.
    pub context_window_tokens: u32,
    /// Fraction of the window that is currently used (`estimated_tokens / context_window_tokens`).
    pub ratio: f32,
}

/// Rough token estimate of one message (`chars / 4` plus structural overhead).
pub fn estimate_message_tokens(message: &Message) -> u64 {
    let mut total = message.content.chars().count() as u64 / 4 + MESSAGE_OVERHEAD_TOKENS;
    if let Some(reasoning) = &message.reasoning_content {
        total += reasoning.chars().count() as u64 / 4;
    }
    for call in &message.tool_calls {
        total += call.name.chars().count() as u64 / 4
            + call.arguments.chars().count() as u64 / 4
            + TOOL_CALL_OVERHEAD_TOKENS;
    }
    total
}

/// Conservative CJK-aware token estimate for one message, counting prose, reasoning,
/// tool-call arguments, message framing overhead, and inline images.
pub fn estimate_message_tokens_cjk(message: &Message) -> u64 {
    use crate::acp::tokenize::default_count_tokens;
    let mut total = (default_count_tokens(&message.content) as u64) + MESSAGE_OVERHEAD_TOKENS;
    if let Some(reasoning) = &message.reasoning_content {
        total = total.saturating_add(default_count_tokens(reasoning) as u64);
    }
    if let Some(name) = &message.name {
        total = total.saturating_add(default_count_tokens(name) as u64);
    }
    if let Some(id) = &message.tool_call_id {
        total = total.saturating_add((id.len() as u64).div_ceil(4));
    }
    for call in &message.tool_calls {
        total = total
            .saturating_add(default_count_tokens(&call.name) as u64)
            .saturating_add(default_count_tokens(&call.arguments) as u64)
            .saturating_add(TOOL_CALL_OVERHEAD_TOKENS);
    }
    total =
        total.saturating_add((message.images.len() as u64).saturating_mul(IMAGE_ESTIMATE_TOKENS));
    total
}

/// Conservative token estimate for serialized tool JSON schemas without retaining a copy.
pub fn estimate_tool_schemas_tokens(tools: &[quench_tools::ToolSpec]) -> u64 {
    #[derive(Default)]
    struct ByteCounter(u64);
    impl std::io::Write for ByteCounter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len() as u64);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = ByteCounter::default();
    for tool in tools {
        let _ = serde_json::to_writer(&mut counter, tool);
    }
    // JSON keys/punctuation tokenize denser than English prose (~3 bytes/token).
    counter.0.div_ceil(3)
}

/// Complete pre-flight budget assessment for one outbound [`LlmRequest`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RequestBudgetAssessment {
    /// Estimated tokens in `request.messages` (CJK-aware, incl. reasoning, tool calls, images).
    pub estimated_messages_tokens: u64,
    /// Estimated tokens in serialized `request.tools` JSON schemas.
    pub estimated_tool_schemas_tokens: u64,
    /// Safety margin for provider message framing and tokenization skew.
    pub estimated_overhead_tokens: u64,
    /// Projected total input tokens (`max(anchored_provider_prompt + delta, local_estimate) + overhead`).
    pub estimated_input_tokens: u64,
    /// Output tokens reserved so generation cannot push the request over the window.
    pub reserved_output_tokens: u64,
    /// Configured model context window.
    pub context_window_tokens: u32,
    /// Input capacity remaining after output reservation.
    pub available_input_tokens: u64,
    /// Total projected tokens (`estimated_input_tokens + reserved_output_tokens`).
    pub projected_total_tokens: u64,
    /// Fraction of `available_input_tokens` projected to be used.
    pub input_ratio: f32,
    /// Whether the projected request + output reserve strictly exceeds `context_window_tokens`.
    pub exceeds_window: bool,
    /// Whether conservative compaction should run before dispatching this request.
    pub should_compact: bool,
}

/// Evaluates the full serialized budget of `request` (messages + tool schemas + images +
/// overhead margin + output token reserve) before calling the provider.
pub fn estimate_request_budget(
    request: &LlmRequest,
    last_prompt_tokens: Option<(u32, usize)>,
    context_window_tokens: u32,
    max_output_tokens: Option<u32>,
    trigger_ratio: f32,
) -> RequestBudgetAssessment {
    let local_messages: u64 = request
        .messages
        .iter()
        .map(estimate_message_tokens_cjk)
        .fold(0u64, u64::saturating_add);
    let schema_tokens = estimate_tool_schemas_tokens(&request.tools);
    let local_total = local_messages.saturating_add(schema_tokens);

    let anchored_input = match last_prompt_tokens {
        Some((tokens, reported_len)) if reported_len <= request.messages.len() => {
            let delta: u64 = request.messages[reported_len..]
                .iter()
                .map(estimate_message_tokens_cjk)
                .fold(0u64, u64::saturating_add);
            u64::from(tokens).saturating_add(delta)
        }
        _ => 0,
    };
    let raw_input = local_total.max(anchored_input);
    let overhead = REQUEST_OVERHEAD_FIXED_TOKENS
        .saturating_add((raw_input as f64 * REQUEST_OVERHEAD_MARGIN_PCT).ceil() as u64);
    let estimated_input_tokens = raw_input.saturating_add(overhead);

    let window = u64::from(context_window_tokens.max(1));
    let requested_reserve = max_output_tokens
        .map(u64::from)
        .unwrap_or(DEFAULT_OUTPUT_RESERVE_TOKENS);
    // Keep at least half the window available for input on very small synthetic windows.
    let reserved_output_tokens = requested_reserve.min(window / 2);
    let available_input_tokens = window.saturating_sub(reserved_output_tokens).max(1);
    let projected_total_tokens = estimated_input_tokens.saturating_add(reserved_output_tokens);
    let input_ratio = (estimated_input_tokens as f64 / available_input_tokens as f64) as f32;
    let exceeds_window = projected_total_tokens > window;
    let should_compact = input_ratio >= trigger_ratio || exceeds_window;

    RequestBudgetAssessment {
        estimated_messages_tokens: local_messages,
        estimated_tool_schemas_tokens: schema_tokens,
        estimated_overhead_tokens: overhead,
        estimated_input_tokens,
        reserved_output_tokens,
        context_window_tokens,
        available_input_tokens,
        projected_total_tokens,
        input_ratio,
        exceeds_window,
        should_compact,
    }
}

/// Root-cause category when provider-reported prompt usage exceeds budget or diverges sharply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrunAttribution {
    /// Usage stayed within budget and within expected estimation tolerance.
    WithinBudget,
    /// Local estimator materially undercounted tokens compared to the provider.
    LocalUnderestimate,
    /// Estimator was close, but provider counting/framing pushed the request over budget.
    ProviderCountingMismatch,
    /// Compaction ran before this call, yet the provider still reported an over-budget prompt.
    CompactionInsufficient,
}

impl OverrunAttribution {
    /// Stable lowercase identifier for structured diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WithinBudget => "within_budget",
            Self::LocalUnderestimate => "local_underestimate",
            Self::ProviderCountingMismatch => "provider_counting_mismatch",
            Self::CompactionInsufficient => "compaction_insufficient",
        }
    }
}

/// Post-response comparison of pre-flight estimate against actual provider-reported `prompt_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageBudgetCheck {
    /// Pre-flight estimated input tokens (including overhead margin).
    pub estimated_input_tokens: u64,
    /// Reserved output tokens at request time.
    pub reserved_output_tokens: u64,
    /// Configured model context window.
    pub context_window_tokens: u32,
    /// Actual `prompt_tokens` reported by the provider.
    pub actual_prompt_tokens: u64,
    /// Signed difference (`actual - estimated`).
    pub delta: i64,
    /// Whether `actual_prompt_tokens + reserved_output_tokens > context_window_tokens`.
    pub over_budget: bool,
    /// Whether actual exceeded estimate by a material margin (`> max(2000, 25%)`).
    pub significant_underestimate: bool,
    /// Diagnostic attribution category.
    pub attribution: OverrunAttribution,
}

/// Validates provider-reported `prompt_tokens` against the pre-flight budget assessment.
pub fn check_usage_budget(
    estimated_input_tokens: u64,
    reserved_output_tokens: u64,
    context_window_tokens: u32,
    actual_prompt_tokens: u32,
    compaction_ran: bool,
) -> UsageBudgetCheck {
    let actual = u64::from(actual_prompt_tokens);
    let window = u64::from(context_window_tokens.max(1));
    let delta = actual.saturating_sub(estimated_input_tokens) as i64
        - estimated_input_tokens.saturating_sub(actual) as i64;
    let over_budget = actual.saturating_add(reserved_output_tokens) > window;
    let tolerance = (estimated_input_tokens / 4).max(2_000);
    let significant_underestimate = actual > estimated_input_tokens.saturating_add(tolerance);
    let attribution = if compaction_ran && over_budget {
        OverrunAttribution::CompactionInsufficient
    } else if over_budget || significant_underestimate {
        if (actual as f64) > (estimated_input_tokens as f64 * 1.15) {
            OverrunAttribution::LocalUnderestimate
        } else {
            OverrunAttribution::ProviderCountingMismatch
        }
    } else {
        OverrunAttribution::WithinBudget
    };
    UsageBudgetCheck {
        estimated_input_tokens,
        reserved_output_tokens,
        context_window_tokens,
        actual_prompt_tokens: actual,
        delta,
        over_budget,
        significant_underestimate,
        attribution,
    }
}

/// Finds a safe split index inside a **single long turn** (for example one user prompt followed
/// by dozens of tool-calling steps) so older complete `assistant(tool_calls)` + `tool` batches
/// can be deterministically compacted without separating any tool call from its results.
///
/// Always keeps `messages[0]` (system prompt), the initial user task anchor, and at least
/// `keep_recent_steps` complete assistant steps verbatim.
pub fn find_step_boundary_split(messages: &[Message], keep_recent_steps: usize) -> Option<usize> {
    if messages.len() < 4 || messages[0].role != Role::System {
        return None;
    }
    let keep = keep_recent_steps.max(1);
    let step_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(idx, message)| {
            matches!(message.role, Role::Assistant | Role::User)
                && !(*idx == 2
                    && messages[1].role == Role::User
                    && messages[1].content.starts_with(SUMMARY_PREFIX)
                    && message.role == Role::Assistant
                    && message.content == SUMMARY_ACK)
        })
        .map(|(idx, _)| idx)
        .collect();

    let position = step_starts.len().checked_sub(keep)?;
    if position == 0 {
        return None;
    }
    step_starts[..=position]
        .iter()
        .rev()
        .copied()
        .find(|index| {
            *index > 2
                && *index < messages.len()
                && matches!(
                    messages[*index - 1].role,
                    Role::Assistant | Role::Tool | Role::User
                )
                && !splits_tool_pairs(messages, *index)
        })
}

/// Deterministically compacts older complete steps within a single long turn while preserving
/// every `assistant(tool_calls)` <-> `tool` pairing boundary and the original user request.
///
/// Keeps strict role alternation (`System -> User(summary+task) -> kept...`) so OpenAI,
/// Anthropic, and Gemini chat endpoints accept the compacted transcript cleanly.
pub fn hard_trim_within_turn(
    messages: &[Message],
    keep_recent_steps: usize,
) -> Option<CompactionOutcome> {
    let split = find_step_boundary_split(messages, keep_recent_steps)?;
    let (head, kept) = messages.split_at_checked(split)?;
    let raw_dropped = head.get(1..)?;
    if raw_dropped.is_empty() {
        return None;
    }
    let (previous, fresh_history) = split_previous_summary(raw_dropped);
    if fresh_history.is_empty() {
        return None;
    }

    let mut requests = Vec::new();
    let mut actions = Vec::new();
    let mut failures = Vec::new();
    for message in fresh_history {
        match message.role {
            Role::User => {
                let text = crate::acp::strip_echoed_acp_tags(&message.content);
                if !text.trim().is_empty() {
                    // Preserve the opening user request generously so the task goal is never lost.
                    requests.push(clamp_text(&text, 1_000));
                }
            }
            Role::Assistant => {
                for call in &message.tool_calls {
                    actions.push(clamp_line(&format!("{} {}", call.name, call.arguments)));
                }
            }
            Role::Tool => {
                let lower = message.content.to_lowercase();
                if lower.contains("error")
                    || lower.contains("failed")
                    || lower.contains("exit_code")
                {
                    failures.push(clamp_line(&message.content));
                }
            }
            Role::System => {}
        }
    }

    let mut body = String::from(HARD_TRIM_PREFIX);
    body.push_str(&format!(
        "\n{} older in-turn messages were compacted to stay inside the context budget.\n",
        fresh_history.len()
    ));
    if !requests.is_empty() {
        body.push_str("\n### Active task\n");
        for req in &requests {
            body.push_str(&format!("- {req}\n"));
        }
    }
    if !actions.is_empty() {
        body.push_str("\n### Completed tool calls\n");
        let start = actions.len().saturating_sub(24);
        if start > 0 {
            body.push_str(&format!("- (... {start} earlier tool calls omitted)\n"));
        }
        for action in &actions[start..] {
            body.push_str(&format!("- {action}\n"));
        }
    }
    if !failures.is_empty() {
        body.push_str("\n### Recent tool diagnostics\n");
        let start = failures.len().saturating_sub(10);
        for failure in &failures[start..] {
            body.push_str(&format!("- {failure}\n"));
        }
    }

    let summary = roll_body(previous.as_deref().unwrap_or_default(), &body);
    let kept_vec = kept.to_vec();
    let mut compacted = Conversation::new(messages[0].content.clone());
    compacted.push(Message::user(format!("{SUMMARY_PREFIX}\n{summary}")));
    if kept_vec.first().map(|m| m.role) == Some(Role::User) {
        compacted.push(Message::assistant(SUMMARY_ACK, Vec::new()));
    }
    for message in &kept_vec {
        compacted.push(message.clone());
    }
    let after_messages = compacted.len();
    let summary_preview: String = summary.chars().take(PREVIEW_CHARS).collect();
    Some(CompactionOutcome {
        summary,
        summary_preview,
        kept_messages: kept_vec,
        before_messages: messages.len(),
        after_messages,
        compacted_conversation: compacted,
    })
}

/// Clips oversized `Role::Tool` outputs on an **outbound request view** (never mutating the
/// durable transcript or breaking `tool_call_id` pairing) until estimated tokens fit within
/// `target_input_tokens` or no clippable tool outputs remain.
pub fn trim_oversized_tool_results_view(
    messages: &mut [Message],
    target_input_tokens: u64,
    protect_recent_messages: usize,
) -> usize {
    use crate::acp::tokenize::default_count_tokens;
    const MIN_CLIP_TOKENS: usize = 600;
    const KEEP_HEAD_CHARS: usize = 900;
    const KEEP_TAIL_CHARS: usize = 900;

    let mut current: u64 = messages
        .iter()
        .map(estimate_message_tokens_cjk)
        .fold(0u64, u64::saturating_add);
    if current <= target_input_tokens {
        return 0;
    }

    let protected_start = messages.len().saturating_sub(protect_recent_messages);
    let mut candidates: Vec<(usize, usize, bool)> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| {
            if message.role != Role::Tool || message.content.contains(TOOL_OUTPUT_TRIM_MARKER) {
                return None;
            }
            let tokens = default_count_tokens(&message.content);
            if tokens < MIN_CLIP_TOKENS {
                return None;
            }
            Some((idx, tokens, idx >= protected_start))
        })
        .collect();
    // Clip older tool results first, largest first; touch recent protected ones only if needed.
    candidates.sort_by_key(|&(_, tokens, is_recent)| (is_recent, std::cmp::Reverse(tokens)));

    let mut trimmed = 0usize;
    for (idx, tokens, _) in candidates {
        if current <= target_input_tokens {
            break;
        }
        let orig = &messages[idx].content;
        let orig_chars = orig.chars().count();
        if orig_chars <= KEEP_HEAD_CHARS + KEEP_TAIL_CHARS + 128 {
            continue;
        }
        let head: String = orig.chars().take(KEEP_HEAD_CHARS).collect();
        let tail: String = orig
            .chars()
            .skip(orig_chars.saturating_sub(KEEP_TAIL_CHARS))
            .collect();
        let replacement = format!(
            "{head}\n\n{TOOL_OUTPUT_TRIM_MARKER}; original ~{tokens} tokens / {orig_chars} chars]\n\n{tail}"
        );
        let new_tokens = default_count_tokens(&replacement);
        if new_tokens >= tokens {
            continue;
        }
        current = current.saturating_sub((tokens - new_tokens) as u64);
        messages[idx].content = replacement;
        trimmed += 1;
    }
    trimmed
}

/// Clamps `text` preserving line breaks up to `max_chars` characters on a UTF-8 boundary.
fn clamp_text(text: &str, max_chars: usize) -> String {
    let cleaned = crate::acp::strip_echoed_acp_tags(text);
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let cut: String = trimmed.chars().take(max_chars).collect();
    format!("{cut}…")
}

/// Sum of [`estimate_message_tokens`] over `messages`.
fn estimate_messages(messages: &[Message]) -> u64 {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Estimates how much of the context window the transcript already occupies.
///
/// When the provider reported usage for a prefix of `messages`, the reported prompt token count is
/// reused and only the messages appended after it are estimated. This keeps the estimate accurate
/// across turns without re-tokenizing the whole transcript.
pub fn estimate_context_budget(
    messages: &[Message],
    last_prompt_tokens: Option<(u32, usize)>,
    context_window_tokens: u32,
) -> ContextBudget {
    let estimated_tokens = match last_prompt_tokens {
        Some((tokens, reported_len)) if reported_len <= messages.len() => {
            let reported = u64::from(tokens);
            let appended = estimate_messages(&messages[reported_len..]);
            // Never report less than the messages we can actually see.
            reported.saturating_add(appended)
        }
        _ => estimate_messages(messages),
    };
    let window = u64::from(context_window_tokens.max(1));
    let ratio = (estimated_tokens as f64 / window as f64).min(1.0) as f32;
    ContextBudget {
        estimated_tokens,
        context_window_tokens,
        ratio,
    }
}

/// Finds the first index a transcript may be split at while keeping `keep_recent_turns` user turns
/// verbatim.
///
/// A split point is a `user` message that starts a new turn, meaning the message before it is an
/// `assistant` or `tool` message. A tool call batch therefore always ends up on the same side of
/// the split as the `tool` results that answer it. `messages[0]` is the system prompt and is never
/// dropped.
///
/// Resolution order: the turn boundary that keeps exactly `keep_recent_turns` turns is preferred.
/// When that boundary is not safe the nearest earlier turn boundary is used instead, which drops
/// less history and is always correct. `None` is returned when no safe boundary exists, when the
/// split would drop nothing, or when the transcript has no system prompt.
///
/// `keep_recent_turns` never drops the whole history: zero is treated like one, so the most recent
/// turn always stays verbatim.
pub fn find_turn_boundary_split(messages: &[Message], keep_recent_turns: usize) -> Option<usize> {
    let turn_starts = user_turn_starts(messages);
    let keep = keep_recent_turns.max(1);
    let position = turn_starts.len().checked_sub(keep)?;
    // Position zero would split at the very first turn, leaving nothing to summarize.
    if position == 0 {
        return None;
    }
    turn_starts[..=position]
        .iter()
        .rev()
        .copied()
        .find(|index| is_safe_turn_boundary(messages, *index))
}

/// Indices of the user messages that start a turn, oldest first.
///
/// `messages[0]` is the system prompt, so the system prompt itself is never returned.
fn user_turn_starts(messages: &[Message]) -> Vec<usize> {
    messages
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, message)| message.role == Role::User)
        .map(|(index, _)| index)
        .collect()
}

/// Whether `index` is a turn boundary that keeps every tool call next to its results.
fn is_safe_turn_boundary(messages: &[Message], index: usize) -> bool {
    if index < 2 || index >= messages.len() || messages[0].role != Role::System {
        return false;
    }
    if messages[index].role != Role::User {
        return false;
    }
    if !matches!(messages[index - 1].role, Role::Assistant | Role::Tool) {
        return false;
    }
    !splits_tool_pairs(messages, index)
}

/// Whether splitting at `index` would leave a `tool` result behind without its `assistant` call.
///
/// The wire format requires every `tool` message to be preceded by the assistant message that
/// requested it, so such a split is never taken even when the transcript is malformed.
fn splits_tool_pairs(messages: &[Message], index: usize) -> bool {
    let Some((dropped, kept)) = messages.split_at_checked(index) else {
        return true;
    };
    let dropped_calls: Vec<&str> = dropped
        .iter()
        .flat_map(|message| message.tool_calls.iter())
        .map(|call| call.id.as_str())
        .collect();
    kept.iter().any(|message| {
        message.role == Role::Tool
            && message
                .tool_call_id
                .as_deref()
                .is_some_and(|id| dropped_calls.contains(&id))
    })
}

/// Finds the index where the transcript may be split so that `keep_recent_turns` user turns stay
/// verbatim.
///
/// Split priority: a `user` turn boundary as returned by [`find_turn_boundary_split`] is preferred
/// because it is the only safe split point; when no such boundary exists there is no safe split
/// point left and the function returns `None`. Both entry points share one implementation, this one
/// exists for callers that only need the index.
///
/// Returns `None` when there is nothing worth compacting.
pub fn find_safe_compaction_split(messages: &[Message], keep_recent_turns: usize) -> Option<usize> {
    find_turn_boundary_split(messages, keep_recent_turns)
}

/// Splits `messages` into the history that should be summarized and the turns kept verbatim.
///
/// The result is `(to_summarize, kept)`. `to_summarize` starts after the system prompt, which is
/// never summarized away, and `kept` starts with a `user` message, so it never begins with an
/// orphaned `tool` result. Both halves are verbatim clones of the input, which is what keeps every
/// `reasoning_content` field of the kept assistant messages intact.
///
/// Returns `None` when [`find_turn_boundary_split`] finds no safe split point.
pub fn split_at_turn_boundary(
    messages: &[Message],
    keep_recent_turns: usize,
) -> Option<(Vec<Message>, Vec<Message>)> {
    let split = find_turn_boundary_split(messages, keep_recent_turns)?;
    let (head, kept) = messages.split_at_checked(split)?;
    let to_summarize = head.get(1..)?.to_vec();
    if to_summarize.is_empty() {
        return None;
    }
    debug_assert_eq!(
        kept.first().map(|message| message.role),
        Some(Role::User),
        "the kept segment always starts a new user turn"
    );
    Some((to_summarize, kept.to_vec()))
}

/// Separates a summary left behind by an earlier compaction from the rest of the dropped history.
///
/// Returns the previous summary body (without the [`SUMMARY_PREFIX`] header) plus the messages that
/// still have to be summarized. The synthetic [`SUMMARY_ACK`] that always follows a summary message
/// is skipped as well, because it carries no information.
fn split_previous_summary(dropped: &[Message]) -> (Option<String>, &[Message]) {
    let Some(first) = dropped.first() else {
        return (None, dropped);
    };
    if first.role != Role::User {
        return (None, dropped);
    }
    let Some(body) = first.content.strip_prefix(SUMMARY_PREFIX) else {
        return (None, dropped);
    };
    let previous = body.trim().to_string();
    let rest = &dropped[1..];
    let rest = match rest.first() {
        Some(message) if message.role == Role::Assistant && message.content == SUMMARY_ACK => {
            &rest[1..]
        }
        _ => rest,
    };
    (Some(previous), rest)
}

/// Truncates `text` from the head until `"…"` plus the remaining suffix fits in `budget`
/// characters.
///
/// The cut is taken on a `char_indices` boundary, so the result is always valid UTF-8.
fn truncate_head(text: &str, budget: usize) -> String {
    let room = budget.saturating_sub(1);
    let total = text.chars().count();
    if total <= room {
        return format!("…{text}");
    }
    let skip = total - room;
    let start = text
        .char_indices()
        .nth(skip)
        .map_or(text.len(), |(index, _)| index);
    format!("…{}", &text[start..])
}

/// Keeps at most `budget` characters of `text` and marks a cut with a trailing `…`.
///
/// Returns `text` unchanged when it already fits; the cut always lands on a character boundary.
fn truncate_tail(text: &str, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    if text.chars().count() <= budget {
        return text.to_string();
    }
    let kept: String = text.chars().take(budget - 1).collect();
    format!("{kept}…")
}

/// Rolls the previous summary and the newest one into a single body of at most
/// [`MAX_ROLLING_SUMMARY_CHARS`] characters.
///
/// The oldest characters are dropped first: the head of `previous` is trimmed and marked with a
/// leading `…`, while `fresh` is kept intact unless it alone overflows the budget.
fn roll_body(previous: &str, fresh: &str) -> String {
    let budget = SUMMARY_BODY_BUDGET;
    let previous = previous.trim();
    let fresh = fresh.trim();
    if previous.is_empty() {
        return truncate_tail(fresh, budget);
    }
    let body = format!("{previous}\n\n{fresh}");
    if body.chars().count() <= budget {
        return body;
    }
    let tail = format!("\n\n{fresh}");
    let tail_chars = tail.chars().count();
    if tail_chars + 1 > budget {
        // The newest summary alone fills the budget, so the older one cannot be kept at all.
        return truncate_tail(fresh, budget);
    }
    format!("{}{tail}", truncate_head(previous, budget - tail_chars))
}

/// Merges the previous rolling summary with `fresh` into one `[Conversation Summary]` message.
///
/// The rendered text is `[Conversation Summary]\n<previous>\n\n<fresh>`; with no previous summary
/// it is the single prefixed segment `[Conversation Summary]\n<fresh>`. When both parts together
/// exceed [`MAX_ROLLING_SUMMARY_CHARS`] characters, characters are dropped from the head of
/// `<previous>` and marked with `…`, so the oldest history is forgotten first. Truncation always
/// lands on a character boundary, so the result is valid UTF-8.
pub fn carry_summary_forward(previous: Option<&str>, fresh: &str) -> String {
    let body = roll_body(previous.unwrap_or_default(), fresh);
    format!("{SUMMARY_PREFIX}\n{body}")
}

/// Result of compacting a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionOutcome {
    /// Summary of the dropped messages.
    pub summary: String,
    /// Short preview of the summary, suitable for an event.
    pub summary_preview: String,
    /// Messages kept verbatim after the summary.
    pub kept_messages: Vec<Message>,
    /// Number of messages before compaction.
    pub before_messages: usize,
    /// Number of messages after compaction.
    pub after_messages: usize,
    /// The compacted transcript, ready to replace the live conversation.
    pub compacted_conversation: Conversation,
}

/// Builds the summarization prompt from the dropped messages.
fn summary_prompt(messages: &[Message]) -> String {
    let mut transcript = String::new();
    for message in messages {
        match message.role {
            Role::System => continue,
            Role::User => {
                transcript.push_str("### User\n");
                transcript.push_str(&crate::acp::strip_echoed_acp_tags(&message.content));
                transcript.push_str("\n\n");
            }
            Role::Assistant => {
                transcript.push_str("### Assistant\n");
                let clean = crate::acp::strip_echoed_acp_tags(&message.content);
                if !clean.trim().is_empty() {
                    transcript.push_str(&clean);
                    transcript.push('\n');
                }
                for call in &message.tool_calls {
                    transcript.push_str(&format!(
                        "[tool call] {} {} {}\n",
                        call.id, call.name, call.arguments
                    ));
                }
                transcript.push('\n');
            }
            Role::Tool => {
                transcript.push_str("### Tool result");
                if let Some(name) = &message.name {
                    transcript.push_str(&format!(" ({name})"));
                }
                transcript.push('\n');
                transcript.push_str(&crate::acp::strip_echoed_acp_tags(&message.content));
                transcript.push_str("\n\n");
            }
        }
    }

    format!(
        "Summarize the following coding-session transcript so the work can continue without it.\n\
         Preserve, in compact bullet points:\n\
         - every file created, modified or deleted (full paths),\n\
         - key decisions and their rationale,\n\
         - constraints and conventions discovered,\n\
         - verification commands already run and their outcome,\n\
         - open issues and the next concrete step.\n\
         Do not invent details and never output internal `<acp>` tags or message/block IDs (`mNNNNN`, `bN`). Reply with the summary only.\n\n\
         {transcript}"
    )
}

/// Most messages sent to the model in one summarization request.
///
/// Beyond this the dropped history is summarized chunk by chunk and the chunk
/// summaries are merged, so a very long session cannot overflow the window of the
/// summarizer itself.
pub const MAX_SUMMARY_CHUNK_MESSAGES: usize = 24;

/// Prefix of the deterministic summary used when the model cannot summarize.
pub const HARD_TRIM_PREFIX: &str = "[Conversation Summary — deterministic fallback]";

/// Longest single evidence line kept by [`hard_trim`].
const HARD_TRIM_LINE_CHARS: usize = 160;

/// Prompt that merges several chunk summaries into one.
fn merge_prompt(parts: &[String]) -> String {
    let mut body = String::new();
    for (index, part) in parts.iter().enumerate() {
        body.push_str(&format!("### Summary {}\n{}\n\n", index + 1, part.trim()));
    }
    format!(
        "Several partial summaries of one coding session are given below, in order.\n\
         Merge them into a single summary. Preserve, in compact bullet points:\n\
         - every file created, modified or deleted (full paths),\n\
         - key decisions and their rationale,\n\
         - constraints and conventions discovered,\n\
         - verification commands already run and their outcome,\n\
         - open issues and the next concrete step.\n\
         Drop repetition, keep chronology, never invent details. Reply with the summary only.\n\n\
         {body}"
    )
}

/// Splits `messages` into consecutive slices of at most `max` messages.
///
/// Returns one empty slice for an empty input so callers never special-case it.
pub fn chunk_messages(messages: &[Message], max: usize) -> Vec<&[Message]> {
    let size = max.max(1);
    if messages.is_empty() {
        return vec![messages];
    }
    messages.chunks(size).collect()
}

/// Runs one summarization request and returns the trimmed reply.
async fn summarize(
    llm: &dyn LlmProvider,
    model: &str,
    prompt: String,
    cancel: CancellationToken,
) -> Result<String, LlmError> {
    let request = LlmRequest::new(model, vec![Message::user(prompt)], Vec::new());
    let (tx, mut rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
    let stream = llm.stream(request, cancel.clone(), tx);
    tokio::pin!(stream);

    let mut summary = String::new();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = &mut stream => {
                result?;
                break;
            }
            event = rx.recv() => match event {
                None => break,
                Some(LlmStreamEvent::TextDelta(delta) | LlmStreamEvent::BufferedText(delta)) => summary.push_str(&delta),
                Some(LlmStreamEvent::Done) => break,
                Some(_) => {}
            },
        }
    }
    // Drain whatever the provider already pushed before the stream future resolved.
    while let Ok(event) = rx.try_recv() {
        if let LlmStreamEvent::TextDelta(delta) | LlmStreamEvent::BufferedText(delta) = event {
            summary.push_str(&delta);
        }
    }

    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err(LlmError::Api(
            "the provider returned an empty compaction summary".to_string(),
        ));
    }
    Ok(summary)
}

/// Summarizes the dropped history, chunking and merging when it is large.
async fn summarize_dropped(
    dropped: &[Message],
    llm: &dyn LlmProvider,
    model: &str,
    cancel: CancellationToken,
) -> Result<String, LlmError> {
    let chunks = chunk_messages(dropped, MAX_SUMMARY_CHUNK_MESSAGES);
    if chunks.len() <= 1 {
        return summarize(llm, model, summary_prompt(dropped), cancel).await;
    }

    let mut parts = Vec::new();
    for chunk in chunks {
        if chunk.is_empty() {
            continue;
        }
        let part = summarize(llm, model, summary_prompt(chunk), cancel.clone()).await?;
        if !part.trim().is_empty() {
            parts.push(part);
        }
    }
    match parts.len() {
        0 => Err(LlmError::Api(
            "every compaction chunk summarized to nothing".to_string(),
        )),
        1 => Ok(parts.remove(0)),
        _ => summarize(llm, model, merge_prompt(&parts), cancel).await,
    }
}

/// Rebuilds a conversation around `summary`, keeping `kept` verbatim.
///
/// The kept messages are cloned, never rebuilt, so the hidden reasoning of a thinking model —
/// including the first kept assistant message — survives compaction byte for byte.
fn assemble_outcome(
    system_prompt: &str,
    summary: String,
    kept_messages: Vec<Message>,
    before_messages: usize,
) -> CompactionOutcome {
    let mut compacted_conversation = Conversation::new(system_prompt.to_string());
    compacted_conversation.push(Message::user(format!("{SUMMARY_PREFIX}\n{summary}")));
    compacted_conversation.push(Message::assistant(SUMMARY_ACK, Vec::new()));
    for message in &kept_messages {
        compacted_conversation.push(message.clone());
    }
    debug_assert!(
        {
            // `Conversation::new` seeds the system prompt, then the summary pair is
            // pushed, so the first kept message lands at index 3 — not 2.
            const SUMMARY_PAIR: usize = 3;
            let stored = compacted_conversation.messages();
            stored.len() == kept_messages.len() + SUMMARY_PAIR
                && kept_messages
                    .iter()
                    .enumerate()
                    .all(|(index, message)| stored.get(index + SUMMARY_PAIR) == Some(message))
        },
        "compaction must keep every kept message verbatim, reasoning included"
    );
    let after_messages = compacted_conversation.len();
    let summary_preview: String = summary.chars().take(PREVIEW_CHARS).collect();
    CompactionOutcome {
        summary,
        summary_preview,
        kept_messages,
        before_messages,
        after_messages,
        compacted_conversation,
    }
}

/// Summarizes the turns that fall outside the kept window and returns the compacted transcript.
///
/// Splitting happens on a turn boundary (see [`split_at_turn_boundary`]) and long dropped histories
/// are summarized in chunks and merged. When the dropped history still starts with the summary left
/// by an earlier compaction, that summary is rolled forward with [`carry_summary_forward`] instead
/// of being summarized again.
///
/// Returns `Ok(None)` when the conversation is too short to compact, or when nothing but the
/// previous summary would be dropped.
pub async fn compact_conversation(
    conversation: &Conversation,
    llm: &dyn LlmProvider,
    model: &str,
    cancel: CancellationToken,
    keep_recent_turns: usize,
) -> Result<Option<CompactionOutcome>, LlmError> {
    let messages = conversation.messages();
    let Some((dropped, kept)) = split_at_turn_boundary(messages, keep_recent_turns) else {
        return Ok(None);
    };

    // A previous compaction already left its summary at the head of the dropped history.
    let (previous, fresh_history) = split_previous_summary(&dropped);
    if fresh_history.is_empty() {
        // Only the old summary would be dropped, so compacting again cannot shrink anything.
        return Ok(None);
    }
    let fresh = summarize_dropped(fresh_history, llm, model, cancel).await?;
    let summary = roll_body(previous.as_deref().unwrap_or_default(), &fresh);
    Ok(Some(assemble_outcome(
        &messages[0].content,
        summary,
        kept,
        messages.len(),
    )))
}

/// Builds a deterministic summary of the dropped history without calling the model.
///
/// The fallback exists so a failing summarizer never strands a turn at the context
/// limit: it records the user requests, the files touched and the failed tool
/// calls verbatim, which is enough for the model to keep working. A summary left by an
/// earlier compaction is rolled forward instead of being recorded as a user request.
pub fn hard_trim(messages: &[Message], keep_recent_turns: usize) -> Option<CompactionOutcome> {
    let (dropped, kept) = split_at_turn_boundary(messages, keep_recent_turns)?;
    let (previous, fresh_history) = split_previous_summary(&dropped);
    if fresh_history.is_empty() {
        return None;
    }

    let mut requests = Vec::new();
    let mut files = Vec::new();
    let mut failures = Vec::new();
    for message in fresh_history {
        match message.role {
            Role::User => requests.push(clamp_line(&message.content)),
            Role::Assistant => {
                for call in &message.tool_calls {
                    files.push(clamp_line(&format!("{} {}", call.name, call.arguments)));
                }
            }
            Role::Tool => {
                let lower = message.content.to_lowercase();
                if lower.contains("error") || lower.contains("failed") {
                    failures.push(clamp_line(&message.content));
                }
            }
            Role::System => {}
        }
    }

    let mut summary = String::from(HARD_TRIM_PREFIX);
    summary.push_str(&format!(
        "\n{} older messages were dropped.\n",
        fresh_history.len()
    ));
    summary.push_str("\n### User requests\n");
    if requests.is_empty() {
        summary.push_str("- (none)\n");
    }
    for request in &requests {
        summary.push_str(&format!("- {request}\n"));
    }
    summary.push_str("\n### Tool calls\n");
    if files.is_empty() {
        summary.push_str("- (none)\n");
    }
    for file in &files {
        summary.push_str(&format!("- {file}\n"));
    }
    if !failures.is_empty() {
        summary.push_str("\n### Failed tool results\n");
        for failure in &failures {
            summary.push_str(&format!("- {failure}\n"));
        }
    }

    Some(assemble_outcome(
        &messages[0].content,
        roll_body(previous.as_deref().unwrap_or_default(), &summary),
        kept,
        messages.len(),
    ))
}

/// Collapses `text` to a single trimmed line of at most [`HARD_TRIM_LINE_CHARS`].
fn clamp_line(text: &str) -> String {
    let cleaned = crate::acp::strip_echoed_acp_tags(text);
    let flat = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= HARD_TRIM_LINE_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(HARD_TRIM_LINE_CHARS).collect();
    format!("{cut}…")
}

/// Compacts `conversation`, falling back to [`hard_trim`] when summarizing fails.
///
/// A cancelled compaction is never downgraded to the fallback: the user asked to
/// stop, so the error propagates. Any other failure returns the deterministic
/// trim, which keeps the turn runnable instead of failing it at the context limit.
pub async fn compact_with_fallback(
    conversation: &Conversation,
    llm: &dyn LlmProvider,
    model: &str,
    cancel: CancellationToken,
    keep_recent_turns: usize,
) -> Result<Option<CompactionOutcome>, LlmError> {
    match compact_conversation(conversation, llm, model, cancel, keep_recent_turns).await {
        Ok(outcome) => Ok(outcome),
        Err(LlmError::Cancelled) => Err(LlmError::Cancelled),
        Err(error) => {
            let fallback = hard_trim(conversation.messages(), keep_recent_turns);
            match &fallback {
                Some(outcome) => tracing::warn!(
                    error = %error,
                    dropped = outcome.before_messages.saturating_sub(outcome.after_messages),
                    "compaction summarization failed; using the deterministic trim"
                ),
                None => tracing::warn!(
                    error = %error,
                    "compaction summarization failed and the history is too short to trim"
                ),
            }
            Ok(fallback)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ToolCall;
    use async_trait::async_trait;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Provider that answers every request with a fixed summary.
    struct ScriptedLlm {
        reply: String,
        calls: Arc<AtomicUsize>,
    }

    impl ScriptedLlm {
        fn new(reply: impl Into<String>) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    reply: reply.into(),
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    #[async_trait]
    impl LlmProvider for ScriptedLlm {
        async fn stream(
            &self,
            _request: LlmRequest,
            _cancel: CancellationToken,
            sink: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = sink.send(LlmStreamEvent::TextDelta(self.reply.clone()));
            let _ = sink.send(LlmStreamEvent::Done);
            Ok(())
        }
    }

    fn conversation_with_turns(turns: usize) -> Conversation {
        let mut conversation = Conversation::new("system prompt");
        for turn in 0..turns {
            conversation.push(Message::user(format!("user turn {turn}")));
            let call = ToolCall::new(format!("call_{turn}"), "read_file", "{\"path\":\"a.txt\"}");
            conversation.push(Message::assistant("", vec![call.clone()]));
            conversation.push(Message::tool(&call, "file body"));
            conversation.push(Message::assistant("done", Vec::new()));
        }
        conversation
    }

    #[test]
    fn message_estimate_counts_content_and_tool_calls() {
        let plain = Message::user("a".repeat(400));
        assert_eq!(
            estimate_message_tokens(&plain),
            100 + MESSAGE_OVERHEAD_TOKENS
        );

        let call = ToolCall::new("c1", "read_file", "{\"path\":\"a.txt\"}");
        let with_call = Message::assistant("", vec![call]);
        assert!(estimate_message_tokens(&with_call) > MESSAGE_OVERHEAD_TOKENS);
    }

    #[test]
    fn budget_uses_reported_prompt_tokens_plus_appended_messages() {
        let messages = [
            Message::system("sys"),
            Message::user("a".repeat(400)),
            Message::assistant("b".repeat(400), Vec::new()),
        ];
        let reported = estimate_context_budget(&messages, Some((1_000, 2)), 10_000);
        let fresh = estimate_context_budget(&messages, None, 10_000);
        assert_eq!(fresh.estimated_tokens, estimate_messages(&messages));
        assert_eq!(
            reported.estimated_tokens,
            1_000 + estimate_message_tokens(&messages[2])
        );
        assert!(reported.estimated_tokens > 1_000);
        assert_eq!(reported.context_window_tokens, 10_000);
        assert!(reported.ratio > 0.0 && reported.ratio <= 1.0);
    }

    #[test]
    fn split_keeps_recent_turns_and_never_breaks_tool_pairs() {
        let conversation = conversation_with_turns(4);
        let messages = conversation.messages();
        let split = find_safe_compaction_split(messages, 2).expect("split expected");
        assert_eq!(messages[split].role, Role::User);
        assert!(split > 1);
        // Everything after the split must contain exactly the two most recent turns.
        let kept_users = messages[split..]
            .iter()
            .filter(|message| message.role == Role::User)
            .count();
        assert_eq!(kept_users, 2);
        // The dropped history must end right before a user message.
        assert_eq!(messages[split - 1].role, Role::Assistant);
    }

    #[test]
    fn split_is_none_when_history_is_too_short() {
        let conversation = conversation_with_turns(1);
        assert_eq!(find_safe_compaction_split(conversation.messages(), 2), None);
        assert_eq!(find_safe_compaction_split(&[], 2), None);
        assert_eq!(
            find_safe_compaction_split(&[Message::user("only")], 2),
            None,
            "a transcript without a system prompt is never split"
        );
    }

    #[test]
    fn compaction_rebuilds_the_transcript() {
        let conversation = conversation_with_turns(3);
        let (llm, calls) = ScriptedLlm::new("Summary of earlier work.");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("compaction succeeds")
            .expect("compaction is possible");

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.before_messages, conversation.len());
        let messages = outcome.compacted_conversation.messages();
        assert_eq!(messages[0].role, Role::System);
        assert_eq!(messages[0].content, "system prompt");
        assert!(messages[1].content.starts_with(SUMMARY_PREFIX));
        assert!(messages[1].content.contains("Summary of earlier work."));
        assert_eq!(messages[2].content, SUMMARY_ACK);
        assert_eq!(outcome.after_messages, messages.len());
        assert!(outcome.after_messages < outcome.before_messages);
        assert_eq!(outcome.kept_messages.len(), messages.len() - 3);
        assert!(outcome.summary_preview.contains("Summary of earlier work."));
    }

    #[test]
    fn compaction_is_a_no_op_for_short_conversations() {
        let conversation = conversation_with_turns(1);
        let (llm, calls) = ScriptedLlm::new("unused");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("no error");
        assert!(outcome.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the model is never called");
    }

    #[test]
    fn empty_summary_is_rejected() {
        let conversation = conversation_with_turns(3);
        let (llm, _) = ScriptedLlm::new("   ");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime.block_on(compact_conversation(
            &conversation,
            &llm,
            "test-model",
            CancellationToken::new(),
            2,
        ));
        assert!(matches!(result, Err(LlmError::Api(_))));
    }
    /// Provider that fails every request with an API error.
    struct FailingLlm;

    #[async_trait]
    impl LlmProvider for FailingLlm {
        async fn stream(
            &self,
            _request: LlmRequest,
            _cancel: CancellationToken,
            _sink: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            Err(LlmError::Api("summarizer is down".to_string()))
        }
    }

    #[test]
    fn chunks_respect_the_bound_and_cover_everything() {
        let conversation = conversation_with_turns(10);
        let messages = conversation.messages();
        let chunks = chunk_messages(messages, 4);
        assert_eq!(chunks.len(), messages.len().div_ceil(4));
        assert!(chunks.iter().all(|chunk| chunk.len() <= 4));
        let total: usize = chunks.iter().map(|chunk| chunk.len()).sum();
        assert_eq!(total, messages.len());
        assert_eq!(chunk_messages(&[], 4).len(), 1);
        assert_eq!(chunk_messages(&[], 4)[0].len(), 0);
    }

    #[test]
    fn long_histories_are_summarized_in_chunks_then_merged() {
        let conversation = conversation_with_turns(10);
        let (llm, calls) = ScriptedLlm::new("chunk summary");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("compaction succeeds")
            .expect("compaction is possible");

        let dropped = outcome.before_messages - outcome.kept_messages.len();
        let expected_chunks = dropped.div_ceil(MAX_SUMMARY_CHUNK_MESSAGES);
        assert!(expected_chunks > 1, "the fixture must span several chunks");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected_chunks + 1,
            "one request per chunk plus one merge"
        );
        assert!(outcome.summary.contains("chunk summary"));
    }
    #[test]
    fn hard_trim_records_requests_tool_calls_and_failures() {
        let mut conversation = Conversation::new("system prompt");
        for turn in 0..3 {
            conversation.push(Message::user(format!("please fix bug {turn}")));
            let call = ToolCall::new(
                format!("c{turn}"),
                "run_command",
                "{\"command\":\"cargo test\"}",
            );
            conversation.push(Message::assistant("", vec![call.clone()]));
            conversation.push(Message::tool(&call, "error: test failed"));
            conversation.push(Message::assistant("ok", Vec::new()));
        }
        let messages = conversation.messages();
        let outcome = hard_trim(messages, 1).expect("trimmable");

        assert!(outcome.summary.starts_with(HARD_TRIM_PREFIX));
        assert!(outcome.summary.contains("please fix bug 0"));
        assert!(outcome.summary.contains("run_command"));
        assert!(outcome.summary.contains("Failed tool results"));
        assert_eq!(
            outcome.compacted_conversation.messages()[0].content,
            "system prompt"
        );
        assert!(outcome.after_messages < outcome.before_messages);
        assert_eq!(hard_trim(&[Message::user("only")], 1), None);
    }

    #[test]
    fn hard_trim_clamps_long_lines() {
        let mut conversation = Conversation::new("system prompt");
        conversation.push(Message::user("x".repeat(1_000)));
        conversation.push(Message::assistant("a", Vec::new()));
        conversation.push(Message::user("recent"));
        conversation.push(Message::assistant("b", Vec::new()));
        let outcome = hard_trim(conversation.messages(), 1).expect("trimmable");
        let request_line = outcome
            .summary
            .lines()
            .find(|line| line.starts_with("- xxx"))
            .expect("the long request is recorded");
        assert!(request_line.chars().count() <= HARD_TRIM_LINE_CHARS + 3);
        assert!(request_line.ends_with('…'));
    }

    #[test]
    fn a_failing_summarizer_falls_back_to_the_deterministic_trim() {
        let conversation = conversation_with_turns(3);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_with_fallback(
                &conversation,
                &FailingLlm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("the fallback keeps the turn runnable")
            .expect("the fallback compacts");
        assert!(outcome.summary.starts_with(HARD_TRIM_PREFIX));
        assert!(outcome.after_messages < outcome.before_messages);
    }

    #[test]
    fn a_cancelled_summarizer_is_not_downgraded_to_the_fallback() {
        let conversation = conversation_with_turns(3);
        let (llm, calls) = ScriptedLlm::new("unused");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = runtime.block_on(compact_with_fallback(
            &conversation,
            &llm,
            "test-model",
            cancel,
            2,
        ));
        assert!(matches!(result, Err(LlmError::Cancelled)));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the model is never called");
    }

    /// Transcript whose turns have unequal lengths, so a message-count split lands mid-turn.
    fn conversation_with_uneven_turns() -> Conversation {
        let mut conversation = Conversation::new("system prompt");
        conversation.push(Message::user("turn zero"));
        let first = ToolCall::new("call_0a", "read_file", "{\"path\":\"a.txt\"}");
        let second = ToolCall::new("call_0b", "read_file", "{\"path\":\"b.txt\"}");
        conversation.push(Message::assistant("", vec![first.clone(), second.clone()]));
        conversation.push(Message::tool(&first, "a body"));
        conversation.push(Message::tool(&second, "b body"));
        conversation.push(Message::assistant("zero done", Vec::new()));
        conversation.push(Message::user("turn one"));
        conversation.push(Message::assistant("one done", Vec::new()));
        conversation.push(Message::user("turn two"));
        conversation.push(Message::assistant("two done", Vec::new()));
        conversation
    }

    /// Asserts that no kept `tool` result lost the assistant message that requested it.
    fn assert_no_orphan_tool_results(kept: &[Message]) {
        let mut seen_calls = std::collections::HashSet::new();
        for message in kept {
            match message.role {
                Role::Assistant => {
                    for call in &message.tool_calls {
                        seen_calls.insert(call.id.clone());
                    }
                }
                Role::Tool => {
                    let id = message
                        .tool_call_id
                        .clone()
                        .expect("a tool message always carries its call id");
                    assert!(seen_calls.contains(&id), "orphan tool result for {id}");
                }
                Role::System | Role::User => {}
            }
        }
    }

    #[test]
    fn turn_boundary_split_prefers_the_user_turn_boundary() {
        let conversation = conversation_with_uneven_turns();
        let messages = conversation.messages();
        assert_eq!(messages.len(), 10);
        // A message-count split would land around index five, inside turn zero.
        let split = find_turn_boundary_split(messages, 1).expect("split expected");
        assert_eq!(
            split, 8,
            "the split lands on a user turn, not on a message count"
        );
        assert_eq!(messages[split].role, Role::User);
        assert_eq!(messages[split].content, "turn two");
        assert!(matches!(
            messages[split - 1].role,
            Role::Assistant | Role::Tool
        ));
        assert_eq!(find_safe_compaction_split(messages, 1), Some(8));
        // Keeping two turns moves the boundary one turn earlier.
        assert_eq!(find_turn_boundary_split(messages, 2), Some(6));
    }

    #[test]
    fn turn_boundaries_never_separate_tool_calls_from_results() {
        let conversation = conversation_with_turns(4);
        let messages = conversation.messages();
        let mut splits = 0;
        for keep in 0..=5 {
            if let Some((summarized, kept)) = split_at_turn_boundary(messages, keep) {
                splits += 1;
                assert_eq!(summarized.len() + kept.len() + 1, messages.len());
                assert_no_orphan_tool_results(&kept);
                assert_no_orphan_tool_results(&summarized);
                for message in &summarized {
                    assert_ne!(message.role, Role::System, "the system prompt is dropped");
                }
            }
        }
        assert!(
            splits >= 3,
            "the fixture must split for several keep values"
        );
    }

    #[test]
    fn kept_segment_never_starts_with_an_orphan_tool_result() {
        let conversation = conversation_with_turns(3);
        let messages = conversation.messages();
        for keep in 0..=2 {
            let (_, kept) = split_at_turn_boundary(messages, keep).expect("split expected");
            assert_eq!(kept.first().map(|message| message.role), Some(Role::User));
        }

        // A malformed transcript is never split between a tool call and its late result.
        let call = ToolCall::new("call_x", "read_file", "{}");
        let malformed = vec![
            Message::system("system prompt"),
            Message::user("first"),
            Message::assistant("", vec![call.clone()]),
            Message::user("second"),
            Message::tool(&call, "late result"),
            Message::assistant("done", Vec::new()),
        ];
        assert_eq!(find_turn_boundary_split(&malformed, 1), None);
        assert_eq!(split_at_turn_boundary(&malformed, 1), None);
    }

    #[test]
    fn keep_zero_clamps_and_an_oversized_keep_refuses() {
        let conversation = conversation_with_turns(4);
        let messages = conversation.messages();
        assert_eq!(
            find_turn_boundary_split(messages, 0),
            find_turn_boundary_split(messages, 1),
            "zero keeps the most recent turn instead of dropping all history"
        );
        assert_eq!(find_turn_boundary_split(messages, usize::MAX), None);
        assert_eq!(split_at_turn_boundary(messages, usize::MAX), None);
        assert_eq!(find_turn_boundary_split(&[], 1), None);
        assert_eq!(find_turn_boundary_split(&[Message::user("only")], 1), None);
    }

    #[test]
    fn carry_summary_forward_without_previous_is_a_single_prefixed_segment() {
        assert_eq!(
            carry_summary_forward(None, "x"),
            format!("{SUMMARY_PREFIX}\nx")
        );
        assert_eq!(
            carry_summary_forward(Some("   "), "x"),
            format!("{SUMMARY_PREFIX}\nx"),
            "a blank previous summary counts as absent"
        );
    }

    #[test]
    fn carry_summary_forward_orders_previous_before_fresh() {
        let merged = carry_summary_forward(Some("older work"), "newer work");
        assert_eq!(
            merged,
            format!("{SUMMARY_PREFIX}\nolder work\n\nnewer work")
        );
        let older_at = merged.find("older work").expect("older part kept");
        let newer_at = merged.find("newer work").expect("newer part kept");
        assert!(older_at < newer_at, "chronology must be preserved");
    }

    #[test]
    fn carry_summary_forward_truncates_on_char_boundaries() {
        let previous = "旧的历史记录🚀".repeat(1_000);
        let fresh = "最新总结🧪".repeat(50);
        let merged = carry_summary_forward(Some(&previous), &fresh);
        assert!(
            std::str::from_utf8(merged.as_bytes()).is_ok(),
            "the rolling summary must stay valid UTF-8"
        );
        assert!(merged.starts_with(SUMMARY_PREFIX));
        assert!(
            merged.chars().count() <= MAX_ROLLING_SUMMARY_CHARS + SUMMARY_PREFIX.chars().count(),
            "the rolling summary overflows its budget: {} chars",
            merged.chars().count()
        );
        assert!(merged.ends_with(&fresh), "the newest summary is kept whole");
        let body = merged
            .split_once('\n')
            .expect("the summary always has a header line")
            .1;
        assert!(
            body.starts_with('…'),
            "the oldest previous text is dropped first"
        );
        let keeps_recent = body.contains('旧') || body.contains('🚀');
        assert!(keeps_recent, "the recent previous text survives");
    }

    /// Transcript where every turn starts with a reasoning-carrying assistant tool call.
    fn conversation_with_reasoning(turns: usize) -> Conversation {
        let mut conversation = Conversation::new("system prompt");
        for turn in 0..turns {
            conversation.push(Message::user(format!("user turn {turn}")));
            let call = ToolCall::new(format!("call_{turn}"), "read_file", "{\"path\":\"a.txt\"}");
            conversation.push(Message::assistant_with_reasoning(
                "",
                Some(format!("thinking about turn {turn}")),
                vec![call.clone()],
            ));
            conversation.push(Message::tool(&call, "file body"));
            conversation.push(Message::assistant("done", Vec::new()));
        }
        conversation
    }

    #[test]
    fn compaction_keeps_the_reasoning_of_the_first_kept_assistant() {
        let conversation = conversation_with_reasoning(3);
        let messages = conversation.messages();

        let (_, kept) = split_at_turn_boundary(messages, 1).expect("split expected");
        let first_kept_assistant = kept
            .iter()
            .find(|message| message.role == Role::Assistant)
            .expect("the kept turn has an assistant message");
        assert_eq!(
            first_kept_assistant.reasoning_content.as_deref(),
            Some("thinking about turn 2")
        );

        let outcome = hard_trim(messages, 1).expect("trimmable");
        let compacted = outcome.compacted_conversation.messages();
        let first_assistant = compacted
            .iter()
            .skip(3)
            .find(|message| message.role == Role::Assistant)
            .expect("the kept turn is rebuilt");
        assert_eq!(
            first_assistant.reasoning_content.as_deref(),
            Some("thinking about turn 2"),
            "the hidden reasoning must survive compaction"
        );
        assert!(!first_assistant.tool_calls.is_empty());
    }

    #[test]
    fn a_second_compaction_rolls_the_previous_summary_forward() {
        let (llm, calls) = ScriptedLlm::new("carried summary");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let first = runtime
            .block_on(compact_conversation(
                &conversation_with_turns(3),
                &llm,
                "test-model",
                CancellationToken::new(),
                1,
            ))
            .expect("compaction succeeds")
            .expect("compaction is possible");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!first.summary.starts_with(SUMMARY_PREFIX));

        let mut conversation = Conversation::from_messages(first.compacted_conversation.snapshot());
        conversation.push(Message::user("newer request"));
        conversation.push(Message::assistant("newer answer", Vec::new()));

        let second = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                1,
            ))
            .expect("compaction succeeds")
            .expect("compaction is possible");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one more model call");
        assert!(
            second.summary.starts_with("carried summary"),
            "the previous summary is carried forward: {}",
            second.summary
        );
        assert_eq!(
            second.summary.matches("carried summary").count(),
            2,
            "the fresh summary is appended after the previous one"
        );
        assert_eq!(
            second.compacted_conversation.messages()[0].role,
            Role::System
        );
    }

    #[test]
    fn compacting_only_the_old_summary_is_a_no_op() {
        let messages = vec![
            Message::system("system prompt"),
            Message::user(format!("{SUMMARY_PREFIX}\n\nold summary body")),
            Message::assistant(SUMMARY_ACK, Vec::new()),
            Message::user("recent request"),
            Message::assistant("recent answer", Vec::new()),
        ];
        let (llm, calls) = ScriptedLlm::new("unused");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &Conversation::from_messages(messages.clone()),
                &llm,
                "test-model",
                CancellationToken::new(),
                1,
            ))
            .expect("no error");
        assert!(
            outcome.is_none(),
            "only the old summary would be dropped, so nothing shrinks"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the model is never called");
        assert_eq!(hard_trim(&messages, 1), None);
    }

    #[test]
    fn preflight_budget_counts_cjk_tool_schemas_overhead_and_output_reserve() {
        let short_req = LlmRequest::new(
            "test-model",
            vec![Message::system("sys"), Message::user("hello")],
            Vec::new(),
        );
        let short = estimate_request_budget(
            &short_req,
            None,
            32_000,
            Some(4_000),
            PREFLIGHT_COMPACT_TRIGGER_RATIO,
        );
        assert!(!short.should_compact);
        assert!(!short.exceeds_window);
        assert_eq!(short.reserved_output_tokens, 4_000);
        assert_eq!(short.available_input_tokens, 28_000);

        let cjk_text = "中文".repeat(2_000);
        let schema_spec = quench_tools::ToolSpec {
            name: "complex_tool".into(),
            description: "x".repeat(3_000),
            parameters_schema: serde_json::json!({
                "type": "object",
                "properties": { "a": { "type": "string", "description": "d".repeat(2_000) } }
            }),
        };
        let heavy_req = LlmRequest::new(
            "test-model",
            vec![Message::system("sys"), Message::user(cjk_text)],
            vec![schema_spec],
        );
        let heavy = estimate_request_budget(
            &heavy_req,
            None,
            10_000,
            Some(4_000),
            PREFLIGHT_COMPACT_TRIGGER_RATIO,
        );
        assert!(
            heavy.estimated_messages_tokens > 3_500,
            "CJK text must not be underestimated by chars/4: {}",
            heavy.estimated_messages_tokens
        );
        assert!(
            heavy.estimated_tool_schemas_tokens > 1_500,
            "tool JSON schemas must be included: {}",
            heavy.estimated_tool_schemas_tokens
        );
        assert!(heavy.should_compact);
        assert!(heavy.exceeds_window);
    }

    #[test]
    fn usage_budget_check_attributes_overruns_cleanly() {
        let ok = check_usage_budget(5_000, 2_000, 16_000, 5_100, false);
        assert!(!ok.over_budget);
        assert_eq!(ok.attribution, OverrunAttribution::WithinBudget);

        let under = check_usage_budget(8_000, 4_000, 16_000, 13_500, false);
        assert!(under.over_budget);
        assert_eq!(under.attribution, OverrunAttribution::LocalUnderestimate);

        let mismatch = check_usage_budget(12_000, 4_000, 16_000, 12_500, false);
        assert!(mismatch.over_budget);
        assert_eq!(
            mismatch.attribution,
            OverrunAttribution::ProviderCountingMismatch
        );

        let insufficient = check_usage_budget(10_000, 4_000, 16_000, 13_000, true);
        assert!(insufficient.over_budget);
        assert_eq!(
            insufficient.attribution,
            OverrunAttribution::CompactionInsufficient
        );
    }

    #[test]
    fn single_turn_step_compaction_preserves_tool_pairs_and_task_goal() {
        // Single user prompt followed by 10 tool-calling steps (exact shape of Terminal-Bench).
        let mut messages = vec![
            Message::system("system prompt"),
            Message::user("Migrate COBOL payroll script to Python and pass all tests."),
        ];
        for i in 0..10 {
            let call = ToolCall::new(
                format!("call_{i}"),
                "run_command",
                format!(r#"{{"command":"step {i}"}}"#),
            );
            messages.push(Message::assistant(format!("step {i}"), vec![call.clone()]));
            messages.push(Message::tool(
                &call,
                format!("output {i} {}", "x".repeat(400)),
            ));
        }

        assert!(
            find_turn_boundary_split(&messages, 2).is_none(),
            "turn-boundary compaction cannot split a single-turn session"
        );
        let outcome = hard_trim_within_turn(&messages, 3).expect("step compaction succeeds");
        assert!(outcome.after_messages < outcome.before_messages);
        let compacted = outcome.compacted_conversation.messages();
        assert_eq!(compacted[0].role, Role::System);
        assert_eq!(compacted[1].role, Role::User);
        assert!(
            compacted[1]
                .content
                .contains("Migrate COBOL payroll script")
        );

        // Every Tool message in compacted output must match an Assistant tool_call that precedes it.
        let mut seen_calls = std::collections::HashSet::new();
        for msg in compacted {
            if msg.role == Role::Assistant {
                for call in &msg.tool_calls {
                    seen_calls.insert(call.id.as_str());
                }
            } else if msg.role == Role::Tool {
                let cid = msg.tool_call_id.as_deref().expect("tool_call_id");
                assert!(
                    seen_calls.contains(cid),
                    "orphaned tool result {cid} after single-turn compaction"
                );
            }
        }
    }

    #[test]
    fn outbound_tool_result_trimmer_clips_oldest_oversized_outputs_without_breaking_pairs() {
        let c1 = ToolCall::new("c1", "run_command", r#"{"command":"cat big1"}"#);
        let c2 = ToolCall::new("c2", "run_command", r#"{"command":"cat big2"}"#);
        let mut messages = vec![
            Message::system("sys"),
            Message::user("inspect logs"),
            Message::assistant("", vec![c1.clone()]),
            Message::tool(&c1, "A".repeat(16_000)),
            Message::assistant("", vec![c2.clone()]),
            Message::tool(&c2, "B".repeat(16_000)),
        ];
        let trimmed = trim_oversized_tool_results_view(&mut messages, 4_000, 2);
        assert!(trimmed >= 1);
        assert!(messages[3].content.contains(TOOL_OUTPUT_TRIM_MARKER));
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(messages[5].tool_call_id.as_deref(), Some("c2"));
    }
}
