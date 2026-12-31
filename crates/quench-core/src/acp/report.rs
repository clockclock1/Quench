//! Human- and model-readable status report generator powering `acp_status` and `/acp`,
//! ported from `billion-context/kernel/src/report.ts`.

use serde::{Deserialize, Serialize};

use super::nudge::format_ranges;
use super::recommend::build_recommendation;
use super::tokenize::{default_count_tokens, format_tokens_k};
use super::types::{
    AcpConfig, CompressibleRange, CompressionBlock, CompressionState, CompressionTier, CoreMessage,
};

/// Summary of one ACP compression block for sidebar / inspector UIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpBlockSummary {
    /// Block identifier (e.g. `"b1"`).
    pub block_id: String,
    /// Hierarchy tier (`1`, `2`, or `3`).
    pub tier: u8,
    /// `true` once superseded by a higher-tier merge or retired.
    pub retired: bool,
    /// First covered message ref (e.g. `"m00001"`).
    pub start_ref: Option<String>,
    /// Last covered message ref (e.g. `"m00044"`).
    pub end_ref: Option<String>,
    /// Number of underlying messages covered by this block.
    pub message_count: usize,
    /// Original tokens folded into this block.
    pub compressed_tokens: usize,
    /// Estimated tokens of the stored summary text.
    pub summary_tokens: usize,
    /// Optional model-authored topic label.
    pub topic: Option<String>,
    /// Full summary body shown when expanded.
    pub summary: String,
}

/// Structured snapshot of one session's ACP compression state for GUI/TUI panels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpOverview {
    /// Whether ACP incremental compression is enabled for this session.
    pub enabled: bool,
    /// Current pruned context token estimate.
    pub context_tokens: usize,
    /// Active model context window limit in tokens.
    pub window_tokens: usize,
    /// Total blocks ever created (including retired).
    pub total_created_blocks: usize,
    /// Active resident blocks currently kept in context.
    pub active_block_count: usize,
    /// Retired blocks superseded by higher-tier merges or manual retirement.
    pub retired_block_count: usize,
    /// Active block counts by tier: `[T1, T2, T3]`.
    pub tier_counts: [usize; 3],
    /// Cumulative original tokens folded into blocks across the session.
    pub cumulative_compressed_tokens: u64,
    /// Whether CCR large tool-output offloading is enabled.
    pub ccr_enabled: bool,
    /// Total tool outputs offloaded to the CCR store.
    pub ccr_stored_count: u64,
    /// Total `acp_retrieve` lookups performed.
    pub ccr_retrieval_count: u64,
    /// Whether the most recent T1 fold harvested less than `STALL_HARVEST_RATIO`.
    pub t1_harvest_stall: bool,
    /// Consecutive estimate-only rounds awaiting a provider usage sample.
    pub estimate_hold_streak: u32,
    /// Configured bound before pressure nudges fire anyway on estimate readings.
    pub max_estimate_hold_rounds: u32,
    /// Token count when the most recent nudge was injected (`0` if cleared by compress).
    pub last_nudge_shown_tokens: usize,
    /// Active and retired blocks ordered by numeric id.
    pub blocks: Vec<AcpBlockSummary>,
    /// Ranges eligible for the next `compress` call.
    pub compressible_ranges: Vec<CompressibleRange>,
}

/// Builds a structured [`AcpOverview`] snapshot for sidebar / inspector panels.
pub fn build_status_overview(
    state: &CompressionState,
    messages: &[CoreMessage],
    token_count: usize,
    config: &AcpConfig,
) -> AcpOverview {
    let rec = build_recommendation(messages, state, config, 0);
    let mut active: Vec<&CompressionBlock> = state.active_blocks();
    active.sort_by_key(|b| b.numeric_id());
    let mut tier_counts = [0usize; 3];
    let mut active_block_count = 0usize;
    let mut retired_block_count = 0usize;
    let mut blocks = Vec::with_capacity(active.len());
    for block in active {
        if block.retired {
            retired_block_count += 1;
        } else {
            active_block_count += 1;
            let idx = (block.tier.as_u8().saturating_sub(1) as usize).min(2);
            tier_counts[idx] += 1;
        }
        blocks.push(AcpBlockSummary {
            block_id: block.block_id.clone(),
            tier: block.tier.as_u8(),
            retired: block.retired,
            start_ref: block.start_ref.clone(),
            end_ref: block.end_ref.clone(),
            message_count: block.effective_message_ids.len(),
            compressed_tokens: block.compressed_tokens,
            summary_tokens: default_count_tokens(&block.summary),
            topic: block.topic.clone(),
            summary: block.summary.clone(),
        });
    }
    AcpOverview {
        enabled: config.enabled,
        context_tokens: token_count,
        window_tokens: config.model_context_limit.max(1),
        total_created_blocks: state.blocks.len(),
        active_block_count,
        retired_block_count,
        tier_counts,
        cumulative_compressed_tokens: state.stats.tokens_compressed,
        ccr_enabled: config.ccr.enabled,
        ccr_stored_count: state.stats.stored_count,
        ccr_retrieval_count: state.stats.retrieval_count,
        t1_harvest_stall: state.nudge.t1_harvest_stall,
        estimate_hold_streak: state.nudge.estimate_hold_streak,
        max_estimate_hold_rounds: config.nudge.max_estimate_hold_rounds,
        last_nudge_shown_tokens: state.nudge.last_nudge_shown_tokens,
        blocks,
        compressible_ranges: rec.compressible_ranges,
    }
}

/// Scope filter for [`build_status_report`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusScope {
    /// Complete overview: utilization, active blocks, and compressible ranges.
    #[default]
    Overview,
    /// Detailed list of active compressed blocks.
    Compressed,
    /// Detailed list of uncompressed compressible ranges.
    Uncompressed,
}

impl StatusScope {
    /// Parses an optional scope string from tool arguments.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("compressed") => Self::Compressed,
            Some("uncompressed") => Self::Uncompressed,
            _ => Self::Overview,
        }
    }
}

/// Renders the `acp_status` / `/acp` context status report.
pub fn build_status_report(
    state: &CompressionState,
    messages: &[CoreMessage],
    token_count: usize,
    config: &AcpConfig,
    scope: StatusScope,
    limit: usize,
) -> String {
    let limit = limit.clamp(1, 100);
    let rec = build_recommendation(messages, state, config, 0);
    let window = config.model_context_limit.max(1);
    let pct = ((token_count as f64 / window as f64) * 100.0).round() as u32;

    let mut active: Vec<&CompressionBlock> = state.active_blocks();
    active.sort_by_key(|b| b.numeric_id());
    let resident: Vec<&CompressionBlock> = active.iter().copied().filter(|b| !b.retired).collect();
    let retired: Vec<&CompressionBlock> = active.iter().copied().filter(|b| b.retired).collect();

    let mut out = String::new();
    out.push_str(&format!(
        "ACP CONTEXT STATUS (Billion-Context Rust Kernel)\n\
         Context: {} / {} tokens ({pct}%) | Active blocks: {} (total created: {}) | Cumulative compressed: {} tok\n",
        format_tokens_k(token_count),
        format_tokens_k(window),
        resident.len(),
        state.blocks.len(),
        format_tokens_k(state.stats.tokens_compressed as usize),
    ));

    if config.ccr.enabled || state.stats.stored_count > 0 {
        out.push_str(&format!(
            "CCR Store: {} offloaded tool output(s) | {} retrieval(s)\n",
            state.stats.stored_count, state.stats.retrieval_count
        ));
    }

    // Tier breakdown when multiple tiers exist.
    let tier_summary = format_tier_breakdown(&resident);
    if !tier_summary.is_empty() {
        out.push_str(&format!("Tiers: {tier_summary}\n"));
    }

    if scope != StatusScope::Uncompressed {
        out.push('\n');
        if resident.is_empty() {
            out.push_str("COMPRESSED BLOCKS: (none yet)\n");
        } else {
            out.push_str(&format!("COMPRESSED BLOCKS ({}):\n", resident.len()));
            for block in resident.iter().take(limit) {
                let sum_tok = default_count_tokens(&block.summary);
                let span = match (&block.start_ref, &block.end_ref) {
                    (Some(s), Some(e)) => format!("{s}–{e}"),
                    _ => format!("{} msgs", block.effective_message_ids.len()),
                };
                let topic = block
                    .topic
                    .as_deref()
                    .map(|t| format!("  \"{t}\""))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  {} [T{}]  {span}  {}→{}{topic}\n",
                    block.block_id,
                    block.tier.as_u8(),
                    format_tokens_k(block.compressed_tokens),
                    format_tokens_k(sum_tok),
                ));
            }
            if resident.len() > limit {
                out.push_str(&format!("  … +{} more blocks\n", resident.len() - limit));
            }
        }
        if !retired.is_empty() {
            out.push_str(&format!(
                "RETIRED BLOCKS ({}): {}\n",
                retired.len(),
                retired
                    .iter()
                    .map(|b| b.block_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if scope != StatusScope::Compressed {
        out.push('\n');
        out.push_str(&format_ranges(
            &rec.compressible_ranges,
            &rec.protected_ranges,
        ));
        out.push('\n');
    }

    out.trim_end().to_string()
}

fn format_tier_breakdown(blocks: &[&CompressionBlock]) -> String {
    let mut parts = Vec::new();
    for tier in [
        CompressionTier::T1,
        CompressionTier::T2,
        CompressionTier::T3,
    ] {
        let count = blocks.iter().filter(|b| b.tier == tier).count();
        if count > 0 {
            let tok: usize = blocks
                .iter()
                .filter(|b| b.tier == tier)
                .map(|b| default_count_tokens(&b.summary))
                .sum();
            parts.push(format!(
                "T{}: {} ({count} block{})",
                tier.as_u8(),
                format_tokens_k(tok),
                if count == 1 { "" } else { "s" }
            ));
        }
    }
    parts.join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::types::{BlockGeneration, CoreRole};

    #[test]
    fn build_status_overview_summarizes_active_and_retired_blocks() {
        let mut state = CompressionState::default();
        state.stats.tokens_compressed = 12_000;
        state.nudge.t1_harvest_stall = true;
        state.nudge.estimate_hold_streak = 4;
        state.blocks.push(CompressionBlock {
            block_id: "b1".into(),
            run_id: "r1".into(),
            tier: CompressionTier::T1,
            topic: Some("initial scan".into()),
            summary: "scanned workspace files".into(),
            direct_message_ids: vec!["u1".into()],
            direct_block_ids: Vec::new(),
            effective_message_ids: vec!["u1".into(), "a1".into()],
            start_ref: Some("m00001".into()),
            end_ref: Some("m00004".into()),
            created_at_ms: 0,
            generation: BlockGeneration::Young,
            survived_count: 0,
            compressed_tokens: 10_000,
            active: true,
            expanded: false,
            restored_inline: false,
            retired: false,
            compress_call_id: None,
        });
        state.blocks.push(CompressionBlock {
            block_id: "b2".into(),
            run_id: "r2".into(),
            tier: CompressionTier::T2,
            topic: None,
            summary: "retired summary".into(),
            direct_message_ids: vec!["b1".into()],
            direct_block_ids: vec!["b1".into()],
            effective_message_ids: vec!["u1".into()],
            start_ref: None,
            end_ref: None,
            created_at_ms: 0,
            generation: BlockGeneration::Old,
            survived_count: 5,
            compressed_tokens: 2_000,
            active: true,
            expanded: false,
            restored_inline: false,
            retired: true,
            compress_call_id: None,
        });
        let cfg = AcpConfig::default_for_window(128_000);
        let messages = vec![CoreMessage::text("u1", CoreRole::User, "hello")];
        let ov = build_status_overview(&state, &messages, 3_500, &cfg);
        assert!(ov.enabled);
        assert_eq!(ov.context_tokens, 3_500);
        assert_eq!(ov.window_tokens, 128_000);
        assert_eq!(ov.active_block_count, 1);
        assert_eq!(ov.retired_block_count, 1);
        assert_eq!(ov.total_created_blocks, 2);
        assert_eq!(ov.tier_counts, [1, 0, 0]);
        assert_eq!(ov.cumulative_compressed_tokens, 12_000);
        assert!(ov.t1_harvest_stall);
        assert_eq!(ov.estimate_hold_streak, 4);
        assert_eq!(ov.blocks.len(), 2);
        assert_eq!(ov.blocks[0].block_id, "b1");
        assert!(!ov.blocks[0].retired);
        assert!(ov.blocks[1].retired);
    }
}
