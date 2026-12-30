//! Unified pure-Rust `AcpKernel` orchestrating the canonical `billion-context` pipeline:
//!
//! `assign_refs -> sync_blocks -> prune -> ccr_store -> recommend -> decide_nudge -> emergency_truncate -> render_refs`
//!
//! Plus Quench `Conversation` <-> `CoreMessage` projection helpers so `AgentRuntime` can
//! project every outbound LLM request through the kernel with zero proxy overhead while keeping
//! the full authoritative transcript in `Conversation`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::conversation::{Message, Role};

use super::boundaries::{BoundaryKind, resolve_boundaries};
use super::ccr::{
    MessageContentStore, apply_retrieve, is_retrieved_message_id, store_large_results,
};
use super::decompress::execute_decompress;
use super::nudge::STALL_HARVEST_RATIO;
use super::parse::parse_compress_args;
use super::prune::{base_id_of, is_rendered_summary_message, prune};
use super::recommend::{build_recommendation, compute_protected_refs};
use super::refs::{assign_refs, render_visible_refs_with_snapshot, strip_echoed_acp_tags};
use super::report::{StatusScope, build_status_report};
use super::rules::{
    ACP_RETRIEVE_TOOL_NAME, ACP_STATUS_TOOL_NAME, COMPRESS_TOOL_NAME, DECOMPRESS_TOOL_NAME,
    SEARCH_CONTEXT_TOOL_NAME, is_acp_tool_name,
};
use super::search::{format_search_results, search_blocks};
use super::tokenize::{count_message_tokens, default_count_tokens, format_tokens_k};
use super::truncate::apply_emergency_truncate;
use super::types::{
    AcpConfig, ApplyCompressionResult, ArchivedMessage, BlockGeneration, CompressRangeSpec,
    CompressionBlock, CompressionState, CompressionTier, CoreContentType, CoreMessage, CoreRole,
    NudgeDecision, RenderStrategy, StatusSnapshot, TerminalEscapeSignal,
};

/// Result of running [`AcpKernel::process_turn`] for one outbound LLM call.
#[derive(Debug, Clone)]
pub struct ProcessTurnResult {
    /// Pruned, optionally CCR-offloaded, emergency-truncated, `<acp>`-tagged core messages.
    pub messages: Vec<CoreMessage>,
    /// Growth-gated nudge decision (inspect `should_inject` & `rendered_text`).
    pub nudge: NudgeDecision,
    /// Number of messages clipped by emergency truncation in this turn.
    pub truncated_count: usize,
    /// Terminal escape signal if irreducible context remained above `truncate.threshold`.
    pub terminal_escape: Option<TerminalEscapeSignal>,
}

/// Pure-Rust `billion-context` (`acp-kernel`) engine.
#[derive(Debug, Default, Clone, Copy)]
pub struct AcpKernel;

impl AcpKernel {
    /// Runs the canonical per-turn pipeline on `messages`, mutating `state` and `content_store`.
    pub fn process_turn(
        messages: &[CoreMessage],
        state: &mut CompressionState,
        content_store: &mut MessageContentStore,
        config: &AcpConfig,
        reported_token_count: Option<usize>,
        render_strategy: RenderStrategy,
    ) -> ProcessTurnResult {
        Self::process_turn_with_source(
            messages,
            state,
            content_store,
            config,
            reported_token_count,
            None,
            render_strategy,
        )
    }

    /// Runs the canonical per-turn pipeline with an explicit token-meter provenance
    /// (`Some("usage")` vs `Some("estimate")`) for upstream's phantom-pressure guard.
    pub fn process_turn_with_source(
        messages: &[CoreMessage],
        state: &mut CompressionState,
        content_store: &mut MessageContentStore,
        config: &AcpConfig,
        reported_token_count: Option<usize>,
        token_count_source: Option<&str>,
        render_strategy: RenderStrategy,
    ) -> ProcessTurnResult {
        // 1. assign-refs (monotonic, never re-issued; skips synthetic summaries & retrievals).
        assign_refs(
            messages,
            state,
            |m| is_rendered_summary_message(m) || is_retrieved_message_id(&m.id),
            |_| false,
        );

        // 2. sync-blocks: advance survival & promote mature young blocks to old generation.
        state.advance_survival(config.promotion_threshold);

        // 3. prune: drop messages covered by active blocks, inject pair-safe summaries.
        let pruned = prune(messages, state);

        // 4. ccr-store: optionally offload large tool outputs into content-addressed store.
        let after_ccr = store_large_results(&pruned, state, content_store, &config.ccr);

        // Compute effective token meter (prefer provider-reported usage if available and positive,
        // otherwise count the post-prune/post-CCR visible view).
        let estimated_visible: usize = after_ccr.iter().map(count_message_tokens).sum();
        let token_count = reported_token_count
            .filter(|&t| t > 0)
            .unwrap_or(estimated_visible);

        // 5. recommend: compute soft-protected tail + compressible ranges + breakdown.
        let growth_ref = if state.nudge.last_nudge_shown_tokens > 0 {
            state.nudge.last_nudge_shown_tokens
        } else {
            state.nudge.last_per_message_nudge_tokens
        };
        let growth = token_count.saturating_sub(growth_ref);
        let recommendation = build_recommendation(&after_ccr, state, config, growth);

        // 6. decide-nudge: growth-gated 3-tier nudge scheduler.
        let nudge = super::nudge::decide_nudge_with_source(
            state,
            config,
            token_count,
            &recommendation,
            token_count_source,
        );

        // 7. emergency-truncate: last-resort safety valve + prefix-cache latch.
        let trunc = apply_emergency_truncate(&after_ccr, token_count, state, config);

        // Terminal-escape streak tracking (#300).
        let limit = config.model_context_limit.max(1);
        let usage = token_count as f64 / limit as f64;
        let terminal_escape = if usage >= config.truncate.threshold
            && !nudge.should_inject
            && trunc.saved_tokens == 0
        {
            state.terminal_streak = state.terminal_streak.saturating_add(1);
            if config.truncate.terminal_escape_after > 0
                && state.terminal_streak >= config.truncate.terminal_escape_after
            {
                Some(TerminalEscapeSignal {
                    message: format!(
                        "Context usage stayed at {}% ({} / {}) with no compressible ranges remaining. Consider calling `compress` manually or starting a fresh session.",
                        (usage * 100.0).round() as u32,
                        format_tokens_k(token_count),
                        format_tokens_k(limit)
                    ),
                    usage,
                    token_count,
                    model_context_limit: limit,
                    stuck_events: state.terminal_streak,
                })
            } else {
                None
            }
        } else {
            state.terminal_streak = 0;
            None
        };

        // 8. render-refs: inject byte-stable <acp> tags using frozen token snapshots.
        let rendered = render_visible_refs_with_snapshot(&trunc.messages, state, render_strategy);

        ProcessTurnResult {
            messages: rendered,
            nudge,
            truncated_count: trunc.truncated_count,
            terminal_escape,
        }
    }

    /// Applies one or more model-authored compression ranges to `state`, updating blocks,
    /// archiving folded message bodies for lossless `decompress`/`search_context`, and resetting
    /// nudge growth baselines & emergency truncation latches on success.
    pub fn apply_compression(
        ranges: &[CompressRangeSpec],
        messages: &[CoreMessage],
        state: &mut CompressionState,
        config: &AcpConfig,
    ) -> ApplyCompressionResult {
        // Ensure all live messages have refs assigned before resolving boundaries.
        assign_refs(
            messages,
            state,
            |m| is_rendered_summary_message(m) || is_retrieved_message_id(&m.id),
            |_| false,
        );

        let protected_refs = compute_protected_refs(messages, state, config);
        let mut run_id: Option<String> = None;
        let mut blocks_created = 0usize;
        let mut created_block_ids = Vec::new();
        let mut tokens_compressed = 0usize;
        let mut summary_tokens = 0usize;
        let mut errors = Vec::new();
        let mut notes = Vec::new();

        let msg_by_id: BTreeMap<&str, &CoreMessage> =
            messages.iter().map(|m| (m.id.as_str(), m)).collect();
        let total_summary_chars: usize = ranges
            .iter()
            .map(|r| r.summary.trim().chars().count())
            .sum();
        let batch_meets_min =
            ranges.len() > 1 && total_summary_chars >= config.compress.min_summary_length;

        let mut claimed_in_batch: BTreeSet<String> = BTreeSet::new();
        let mut created_any_distill = false;

        for spec in ranges {
            let summary = spec.summary.trim();
            let char_count = summary.chars().count();
            if summary.is_empty() {
                errors.push(format!(
                    "range {}..{}: summary cannot be empty",
                    spec.start_ref, spec.end_ref
                ));
                continue;
            }
            if !batch_meets_min && char_count < config.compress.min_summary_length {
                errors.push(format!(
                    "range {}..{}: summary too short ({char_count} chars < minimum {})",
                    spec.start_ref, spec.end_ref, config.compress.min_summary_length
                ));
                continue;
            }
            if char_count > config.compress.max_summary_length {
                errors.push(format!(
                    "range {}..{}: summary too long ({char_count} chars > maximum {})",
                    spec.start_ref, spec.end_ref, config.compress.max_summary_length
                ));
                continue;
            }

            let resolved = match resolve_boundaries(&spec.start_ref, &spec.end_ref, messages, state)
            {
                Ok(r) => r,
                Err(err) => {
                    errors.push(format!(
                        "range {}..{}: {}",
                        spec.start_ref, spec.end_ref, err.message
                    ));
                    continue;
                }
            };
            notes.extend(resolved.notes.clone());

            // Check in-place refold (#398): if this range targets a single restored_inline block.
            if resolved.nested_block_ids.len() == 1 {
                let target_id = &resolved.nested_block_ids[0];
                if let Some(existing) = state
                    .blocks
                    .iter_mut()
                    .find(|b| b.block_id == *target_id && b.active && b.restored_inline)
                {
                    let rid = run_id
                        .get_or_insert_with(|| format!("r{}", state.next_run_id))
                        .clone();
                    if rid == format!("r{}", state.next_run_id) {
                        state.next_run_id = state.next_run_id.saturating_add(1);
                    }
                    existing.summary = summary.to_string();
                    if let Some(topic) = &spec.topic {
                        existing.topic = Some(topic.clone());
                    }
                    existing.run_id = rid;
                    existing.restored_inline = false;
                    blocks_created += 1;
                    created_block_ids.push(existing.block_id.clone());
                    summary_tokens += default_count_tokens(summary);
                    notes.push(format!("refolded {} in place", existing.block_id));
                    continue;
                }
            }

            // Expand message IDs symmetrically across tool-call / tool-result pairs so a fold
            // never strands an orphaned tool half.
            let mut direct_ids: Vec<String> = expand_tool_pairs(
                &resolved.message_ids,
                messages,
                &claimed_in_batch,
                &protected_refs,
                state,
                resolved.boundary_kind == BoundaryKind::Block,
            );

            // Exclude already-covered messages unless they belong to nested blocks being distilled.
            let nested_set: BTreeSet<&str> = resolved
                .nested_block_ids
                .iter()
                .map(String::as_str)
                .collect();
            let other_covered: BTreeSet<String> = state
                .active_blocks()
                .into_iter()
                .filter(|b| !nested_set.contains(b.block_id.as_str()))
                .flat_map(|b| b.effective_message_ids.iter().cloned())
                .collect();
            direct_ids.retain(|id| !other_covered.contains(id));

            // Compute transitive effective IDs, tier, and compressed token mass.
            let mut effective_set: BTreeSet<String> = direct_ids.iter().cloned().collect();
            let mut direct_block_ids = Vec::new();
            let mut max_child_tier: Option<CompressionTier> = None;
            let mut range_tokens: usize = direct_ids
                .iter()
                .filter_map(|id| msg_by_id.get(id.as_str()))
                .map(|m| count_message_tokens(m))
                .sum();

            for child_id in &resolved.nested_block_ids {
                if let Some(child) = state.block_by_id(child_id)
                    && child.active
                    && !child.retired
                {
                    direct_block_ids.push(child.block_id.clone());
                    range_tokens =
                        range_tokens.saturating_add(default_count_tokens(&child.summary));
                    max_child_tier = Some(match max_child_tier {
                        Some(prev) => prev.max(child.tier),
                        None => child.tier,
                    });
                    for id in &child.effective_message_ids {
                        effective_set.insert(id.clone());
                    }
                }
            }

            if effective_set.is_empty() {
                errors.push(format!(
                    "range {}..{}: no compressible messages found (already covered or protected)",
                    spec.start_ref, spec.end_ref
                ));
                continue;
            }

            // Prune covers every core sharing an original assistant base ID.
            // A pair-only fold must therefore never strand an unselected sibling
            // result or assistant text outside both the visible projection and
            // the block archive. Reject rather than expanding a model-authored
            // summary to messages it may not have summarized.
            if !compression_closes_tool_batches(messages, &effective_set, &protected_refs, state) {
                errors.push(format!(
                    "range {}..{}: compression must include the whole completed assistant tool batch and every matching result; leave partial, in-flight, or protected batches visible",
                    spec.start_ref, spec.end_ref
                ));
                continue;
            }

            let tier = match max_child_tier {
                Some(child_tier)
                    if resolved.boundary_kind == BoundaryKind::Block
                        || direct_block_ids.len() >= 2 =>
                {
                    created_any_distill = true;
                    child_tier.next_up()
                }
                _ => CompressionTier::T1,
            };

            // Archive original texts of direct messages so decompress/search survive restarts.
            for id in &direct_ids {
                if let Some(msg) = msg_by_id.get(id.as_str()) {
                    state
                        .archived_messages
                        .entry(id.clone())
                        .or_insert_with(|| ArchivedMessage {
                            role: msg.role,
                            content_type: msg.content_type,
                            tool_name: msg.tool_name.clone(),
                            text: msg.text.clone(),
                        });
                }
                claimed_in_batch.insert(id.clone());
            }

            // Deactivate consumed child blocks.
            if !direct_block_ids.is_empty() {
                let consumed: BTreeSet<&str> =
                    direct_block_ids.iter().map(String::as_str).collect();
                for block in &mut state.blocks {
                    if consumed.contains(block.block_id.as_str()) {
                        block.active = false;
                    }
                }
            }

            let rid = match &run_id {
                Some(existing) => existing.clone(),
                None => {
                    let fresh = state.allocate_run_id();
                    run_id = Some(fresh.clone());
                    fresh
                }
            };
            let block_id = state.allocate_block_id();
            let block = CompressionBlock {
                block_id: block_id.clone(),
                run_id: rid,
                tier,
                topic: spec.topic.clone(),
                summary: summary.to_string(),
                direct_message_ids: direct_ids,
                effective_message_ids: effective_set.into_iter().collect(),
                direct_block_ids,
                compressed_tokens: range_tokens,
                created_at_ms: now_epoch_ms(),
                survived_count: 0,
                generation: BlockGeneration::Young,
                active: true,
                expanded: false,
                restored_inline: false,
                retired: false,
                compress_call_id: spec.compress_call_id.clone(),
                start_ref: Some(resolved.effective_start_ref),
                end_ref: Some(resolved.effective_end_ref),
            };
            state.blocks.push(block);
            blocks_created += 1;
            created_block_ids.push(block_id);
            tokens_compressed = tokens_compressed.saturating_add(range_tokens);
            summary_tokens = summary_tokens.saturating_add(default_count_tokens(summary));
        }

        if blocks_created > 0 {
            state.stats.compression_count = state
                .stats
                .compression_count
                .saturating_add(blocks_created as u64);
            state.stats.tokens_compressed = state
                .stats
                .tokens_compressed
                .saturating_add(tokens_compressed as u64);

            // Harvest-stall detection (#5698).
            if created_any_distill {
                state.nudge.t1_harvest_stall = false;
            } else if let Some(offered) = state.nudge.last_t1_fire_pending.take()
                && offered > 0
            {
                let harvest_ratio = tokens_compressed as f64 / offered as f64;
                state.nudge.t1_harvest_stall = harvest_ratio < STALL_HARVEST_RATIO;
            }

            // Reset nudge baselines & emergency truncation latch so post-fold turns start clean.
            state.nudge.last_nudge_shown_tokens = 0;
            state.nudge.last_per_message_nudge_tokens = 0;
            state.nudge.last_shown_by_tier.clear();
            state.emergency_truncate_latch.clear();
            state.terminal_streak = 0;
        }

        ApplyCompressionResult {
            blocks_created,
            created_block_ids,
            tokens_compressed,
            summary_tokens,
            errors,
            notes,
        }
    }

    /// Executes any of the built-in ACP tools (`compress`, `decompress`, `search_context`,
    /// `acp_status`, `acp_retrieve`) against the live conversation and ACP state.
    ///
    /// Returns `(is_error, output_text, optional_compaction_summary)`.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_tool_call(
        tool_name: &str,
        call_id: &str,
        arguments: &serde_json::Value,
        messages: &[CoreMessage],
        state: &mut CompressionState,
        content_store: &mut MessageContentStore,
        config: &AcpConfig,
        token_count: usize,
    ) -> (bool, String, Option<ApplyCompressionResult>) {
        match tool_name {
            COMPRESS_TOOL_NAME => {
                let parsed = parse_compress_args(arguments, Some(call_id));
                if parsed.ranges.is_empty() {
                    let reason = if !parsed.invalid_reasons.is_empty() {
                        parsed.invalid_reasons.join("; ")
                    } else {
                        format!("parse failed ({:?})", parsed.kind)
                    };
                    return (
                        true,
                        format!(
                            "Failed to parse compress arguments: {reason}. Expected `compress({{ content: \"m00001–m00015 Topic\\n- summary...\" }})`."
                        ),
                        None,
                    );
                }
                let result = Self::apply_compression(&parsed.ranges, messages, state, config);
                let mut lines = Vec::new();
                if result.blocks_created > 0 {
                    lines.push(format!(
                        "Compressed {} block(s) ({}) — folded ~{} tok into ~{} tok summary.",
                        result.blocks_created,
                        result.created_block_ids.join(", "),
                        format_tokens_k(result.tokens_compressed),
                        format_tokens_k(result.summary_tokens),
                    ));
                }
                for note in &result.notes {
                    lines.push(note.clone());
                }
                for err in &result.errors {
                    lines.push(format!("Error: {err}"));
                }
                let is_err = result.blocks_created == 0 && !result.errors.is_empty();
                let outcome = (result.blocks_created > 0).then_some(result);
                (is_err, lines.join("\n"), outcome)
            }
            DECOMPRESS_TOOL_NAME => {
                let block_id = arguments
                    .get("blockId")
                    .or_else(|| arguments.get("block_id"))
                    .or_else(|| arguments.get("id"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let full = arguments
                    .get("full")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let (ok, text) = execute_decompress(state, messages, block_id, full);
                (!ok, text, None)
            }
            SEARCH_CONTEXT_TOOL_NAME => {
                let query = arguments
                    .get("query")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .trim();
                let limit = arguments
                    .get("limit")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(5) as usize;
                if query.is_empty() {
                    return (
                        true,
                        "search_context requires a non-empty `query`.".into(),
                        None,
                    );
                }
                let hits = search_blocks(query, state, limit);
                (false, format_search_results(query, &hits), None)
            }
            ACP_STATUS_TOOL_NAME => {
                let scope =
                    StatusScope::parse(arguments.get("scope").and_then(serde_json::Value::as_str));
                let limit = arguments
                    .get("limit")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(20) as usize;
                let report =
                    build_status_report(state, messages, token_count, config, scope, limit);
                (false, report, None)
            }
            ACP_RETRIEVE_TOOL_NAME => {
                let ref_id = arguments
                    .get("ref")
                    .or_else(|| arguments.get("id"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let (ok, text) = apply_retrieve(
                    content_store,
                    state,
                    ref_id,
                    config.ccr.retrieve_inline_tokens,
                );
                (!ok, text, None)
            }
            other => (true, format!("unknown ACP context tool `{other}`"), None),
        }
    }

    /// Computes a lightweight structured [`StatusSnapshot`] for UI badges and telemetry.
    pub fn status(
        state: &CompressionState,
        token_count: usize,
        config: &AcpConfig,
    ) -> StatusSnapshot {
        let active = state
            .active_blocks()
            .into_iter()
            .filter(|b| !b.retired)
            .count();
        let limit = config.model_context_limit.max(1);
        StatusSnapshot {
            context_usage: token_count as f64 / limit as f64,
            token_count,
            model_context_limit: limit,
            active_blocks: active,
            total_blocks: state.blocks.len(),
            tokens_compressed: state.stats.tokens_compressed,
            stored_messages: state.stats.stored_count,
            retrievals: state.stats.retrieval_count,
        }
    }
}

/// Converts Quench's `Conversation::messages()` slice (skipping leading `messages[0]` system
/// prompt) into deterministic, stable-ID [`CoreMessage`]s for [`AcpKernel`].
pub fn quench_messages_to_core(messages: &[Message]) -> Vec<CoreMessage> {
    let mut out = Vec::with_capacity(messages.len());
    for (idx, msg) in messages.iter().enumerate() {
        // Hoist leading system prompt out of fold space (idx == 0).
        if idx == 0 && msg.role == Role::System {
            continue;
        }
        match msg.role {
            Role::System => {
                out.push(CoreMessage {
                    id: format!("q_s_{idx}"),
                    role: CoreRole::System,
                    content_type: CoreContentType::Text,
                    text: msg.content.clone(),
                    tool_name: None,
                    tool_call_id: None,
                    thinking_tokens: None,
                    source_index: Some(idx),
                });
            }
            Role::User => {
                out.push(CoreMessage {
                    id: format!("q_u_{idx}"),
                    role: CoreRole::User,
                    content_type: CoreContentType::Text,
                    text: msg.content.clone(),
                    tool_name: None,
                    tool_call_id: None,
                    thinking_tokens: None,
                    source_index: Some(idx),
                });
            }
            Role::Assistant => {
                let thinking_tokens = msg
                    .reasoning_content
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(default_count_tokens);
                let clean_assistant_text = strip_echoed_acp_tags(&msg.content);
                if msg.tool_calls.is_empty() {
                    out.push(CoreMessage {
                        id: format!("q_a_{idx}"),
                        role: CoreRole::Assistant,
                        content_type: CoreContentType::Text,
                        text: clean_assistant_text,
                        tool_name: None,
                        tool_call_id: None,
                        thinking_tokens,
                        source_index: Some(idx),
                    });
                } else {
                    let mut attached_thinking = false;
                    if !clean_assistant_text.trim().is_empty() {
                        out.push(CoreMessage {
                            id: format!("q_a_{idx}"),
                            role: CoreRole::Assistant,
                            content_type: CoreContentType::Text,
                            text: clean_assistant_text,
                            tool_name: None,
                            tool_call_id: None,
                            thinking_tokens,
                            source_index: Some(idx),
                        });
                        attached_thinking = true;
                    }
                    for call in &msg.tool_calls {
                        out.push(CoreMessage {
                            id: format!("q_a_{idx}#{}", call.id),
                            role: CoreRole::Assistant,
                            content_type: CoreContentType::ToolCall,
                            text: call.arguments.clone(),
                            tool_name: Some(call.name.clone()),
                            tool_call_id: Some(call.id.clone()),
                            thinking_tokens: if !attached_thinking {
                                attached_thinking = true;
                                thinking_tokens
                            } else {
                                None
                            },
                            source_index: Some(idx),
                        });
                    }
                }
            }
            Role::Tool => {
                out.push(CoreMessage {
                    id: format!("q_t_{idx}"),
                    role: CoreRole::Tool,
                    content_type: CoreContentType::ToolResult,
                    text: msg.content.clone(),
                    tool_name: msg.name.clone(),
                    tool_call_id: msg.tool_call_id.clone(),
                    thinking_tokens: None,
                    source_index: Some(idx),
                });
            }
        }
    }
    out
}

/// Projects processed [`CoreMessage`]s back into Quench [`Message`]s for an outbound
/// `LlmRequest`, preserving original `images`, `reasoning_content`, `provider_continuation`,
/// and `tool_calls` verbatim while carrying `<acp>` tags, CCR placeholders, emergency clips,
/// and rendered summaries (as wire-safe `Role::User` messages across all 4 LLM protocols).
pub fn core_to_quench_messages(
    system_prompt: String,
    original_messages: &[Message],
    processed_cores: &[CoreMessage],
    nudge_text: Option<&str>,
) -> Vec<Message> {
    let mut wire = Vec::with_capacity(processed_cores.len() + 2);
    wire.push(Message::system(system_prompt));

    let mut emitted_sources: BTreeSet<usize> = BTreeSet::new();
    // Pre-collect updated text for assistant text cores keyed by source_index.
    let mut updated_text_by_source: BTreeMap<usize, &str> = BTreeMap::new();
    for core in processed_cores {
        if let Some(src_idx) = core.source_index
            && matches!(
                core.content_type,
                CoreContentType::Text | CoreContentType::ToolResult
            )
        {
            updated_text_by_source.insert(src_idx, core.text.as_str());
        }
    }

    for core in processed_cores {
        if is_rendered_summary_message(core) {
            // Emit rendered summary as a User carrier so OpenAI, Responses, Anthropic, and
            // Google Gemini all preserve its exact chronological position (Anthropic/Gemini
            // hoist Role::System out of the message stream into top-level system instructions).
            wire.push(Message::user(core.text.clone()));
            continue;
        }
        let Some(src_idx) = core.source_index else {
            // Standalone synthetic message (if any).
            wire.push(Message::user(core.text.clone()));
            continue;
        };
        if !emitted_sources.insert(src_idx) {
            // Multi-part assistant message (text + tool calls) already emitted once.
            continue;
        }
        let Some(orig) = original_messages.get(src_idx) else {
            continue;
        };
        let mut cloned = orig.clone();
        if let Some(&new_text) = updated_text_by_source.get(&src_idx) {
            cloned.content = new_text.to_string();
        }
        wire.push(cloned);
    }

    if let Some(nudge) = nudge_text
        && !nudge.trim().is_empty()
    {
        wire.push(Message::user(nudge.to_string()));
    }

    wire
}

/// A Quench assistant message can project into several cores sharing one base ID.
/// Prune removes all those cores if even one is covered. Before committing a
/// new block, require the selected effective set to close every touched batch,
/// including assistant text and all tool results. This deliberately refuses
/// partial ranges instead of silently claiming unselected siblings.
fn compression_closes_tool_batches(
    messages: &[CoreMessage],
    selected: &BTreeSet<String>,
    protected_refs: &BTreeSet<String>,
    state: &CompressionState,
) -> bool {
    let mut assistant_groups: BTreeMap<&str, Vec<(usize, &CoreMessage)>> = BTreeMap::new();
    let mut call_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut results_by_call: BTreeMap<&str, Vec<(usize, &CoreMessage)>> = BTreeMap::new();
    let mut selected_tool_ids: BTreeSet<&str> = BTreeSet::new();

    for (index, message) in messages.iter().enumerate() {
        if message.role == CoreRole::Assistant {
            assistant_groups
                .entry(base_id_of(&message.id))
                .or_default()
                .push((index, message));
        }
        if message.content_type == CoreContentType::ToolCall {
            if let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                *call_counts.entry(id).or_default() += 1;
                if selected.contains(&message.id) {
                    selected_tool_ids.insert(id);
                }
            } else if selected.contains(&message.id) {
                return false;
            }
        } else if message.content_type == CoreContentType::ToolResult {
            if let Some(id) = message.tool_call_id.as_deref().filter(|id| !id.is_empty()) {
                results_by_call
                    .entry(id)
                    .or_default()
                    .push((index, message));
                if selected.contains(&message.id) {
                    selected_tool_ids.insert(id);
                }
            } else if selected.contains(&message.id) {
                return false;
            }
        }
    }

    // An orphaned or ambiguous selected result cannot form a closed batch.
    if selected_tool_ids
        .iter()
        .any(|id| call_counts.get(id).copied() != Some(1))
    {
        return false;
    }

    // The block-boundary exception used by distillation does not grant
    // permission to sweep a newly visible protected tool batch into a block.
    // Already covered nested content is excluded from protected_refs.
    let can_cover = |message: &CoreMessage| {
        selected.contains(&message.id)
            && !state
                .message_refs
                .by_raw
                .get(&message.id)
                .is_some_and(|reference| protected_refs.contains(reference))
    };

    for group in assistant_groups.values() {
        let calls: Vec<_> = group
            .iter()
            .filter(|(_, message)| message.content_type == CoreContentType::ToolCall)
            .collect();
        if calls.is_empty() {
            continue;
        }
        let touched = group
            .iter()
            .any(|(_, message)| selected.contains(&message.id))
            || calls.iter().any(|(_, call)| {
                call.tool_call_id
                    .as_deref()
                    .is_some_and(|id| selected_tool_ids.contains(id))
            });
        if !touched {
            continue;
        }
        if group.iter().any(|(_, message)| !can_cover(message)) {
            return false;
        }
        let last_assistant_index = group.last().expect("nonempty assistant group").0;
        let mut result_indices = BTreeSet::new();
        for (_, call) in &calls {
            let Some(id) = call.tool_call_id.as_deref().filter(|id| !id.is_empty()) else {
                return false;
            };
            if call_counts.get(id).copied() != Some(1) {
                return false;
            }
            let Some(results) = results_by_call.get(id) else {
                return false;
            };
            if results.len() != 1 {
                return false;
            }
            let (result_index, result) = results[0];
            if result_index <= last_assistant_index || !can_cover(result) {
                return false;
            }
            result_indices.insert(result_index);
        }
        // Real Quench projections carry source_index. Their tool results must
        // be the direct contiguous answer batch, not a later/interleaved one.
        // Generic standalone CoreMessage callers without a source index still
        // require all unique matching halves to be present and selected.
        if group
            .iter()
            .any(|(_, message)| message.source_index.is_some())
            && !(last_assistant_index + 1..last_assistant_index + 1 + calls.len())
                .all(|index| result_indices.contains(&index))
        {
            return false;
        }
    }
    true
}

fn expand_tool_pairs(
    candidate_ids: &[String],
    messages: &[CoreMessage],
    claimed_in_batch: &BTreeSet<String>,
    protected_refs: &BTreeSet<String>,
    state: &CompressionState,
    allow_protected_boundary: bool,
) -> Vec<String> {
    let mut selected: BTreeSet<String> = BTreeSet::new();
    let mut call_ids: BTreeSet<String> = BTreeSet::new();

    for id in candidate_ids {
        if claimed_in_batch.contains(id) {
            continue;
        }
        if !allow_protected_boundary
            && let Some(ref_id) = state.message_refs.by_raw.get(id)
            && protected_refs.contains(ref_id)
        {
            continue;
        }
        if let Some(msg) = messages.iter().find(|m| m.id == *id) {
            // Keep active ACP tool calls out of self-folding ranges.
            if let Some(tool) = msg.tool_name.as_deref()
                && is_acp_tool_name(tool)
            {
                continue;
            }
            if let Some(cid) = &msg.tool_call_id {
                call_ids.insert(cid.clone());
            }
            selected.insert(id.clone());
        }
    }

    // Pull in paired tool-call / tool-result halves for every touched tool_call_id.
    if !call_ids.is_empty() {
        for msg in messages {
            if let Some(cid) = &msg.tool_call_id
                && call_ids.contains(cid)
                && !claimed_in_batch.contains(&msg.id)
            {
                selected.insert(msg.id.clone());
            }
        }
    }

    // Return in original conversation order.
    messages
        .iter()
        .filter(|m| selected.contains(&m.id))
        .map(|m| m.id.clone())
        .collect()
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
