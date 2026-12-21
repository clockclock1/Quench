//! Human- and model-readable status report generator powering `acp_status` and `/acp`,
//! ported from `billion-context/kernel/src/report.ts`.

use super::nudge::format_ranges;
use super::recommend::build_recommendation;
use super::tokenize::{default_count_tokens, format_tokens_k};
use super::types::{AcpConfig, CompressionBlock, CompressionState, CompressionTier, CoreMessage};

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
