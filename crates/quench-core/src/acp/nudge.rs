//! Growth-gated 3-tier nudge scheduler & nudge text renderer ported from
//! `billion-context/kernel/src/compress.ts` (`decideNudge`) and `nudge-text.ts`.

use super::recommend::active_block_spans;
use super::refs::ordered_ref_pair;
use super::rules::{
    COMPRESS_PHILOSOPHY, HOW_TO_COMPRESS_RULES, ONE_CALL_HINT, TIER2_DISTILL_RULES,
    TIER3_CONDENSE_RULES, build_compress_system_prompt,
};
use super::tokenize::{default_count_tokens, format_tokens_k};
use super::types::{
    AcpConfig, BlockSpan, CompressibleRange, CompressionBlock, CompressionState, CompressionTier,
    ContextBreakdown, NudgeDecision, NudgeVoice, ProtectedRange, Recommendation,
};

/// Minimum harvest fraction of offered T1 pending mass before flagging T1 harvest-stall (#5698).
pub const STALL_HARVEST_RATIO: f64 = 0.5;

const BLOCK_MAP_MAX_SHOWN: usize = 8;

/// Evaluates whether the model should receive a T1, T2, or T3 compression nudge on this turn,
/// updating `state.nudge` cadence baselines when a nudge fires.
pub fn decide_nudge(
    state: &mut CompressionState,
    config: &AcpConfig,
    token_count: usize,
    recommendation: &Recommendation,
) -> NudgeDecision {
    decide_nudge_with_source(state, config, token_count, recommendation, None)
}

/// Same as [`decide_nudge`], with upstream `billion-context` phantom-pressure guard support.
///
/// Pass `Some("usage")` when `token_count` is anchored on a provider-reported usage sample,
/// `Some("estimate")` when it is purely local-estimated, or `None` for legacy callers (guard off).
pub fn decide_nudge_with_source(
    state: &mut CompressionState,
    config: &AcpConfig,
    token_count: usize,
    recommendation: &Recommendation,
    token_count_source: Option<&str>,
) -> NudgeDecision {
    let limit = config.model_context_limit.max(1);
    let usage = token_count as f64 / limit as f64;
    let growth_step = ((limit as f64 * config.nudge.growth_ratio).round() as usize)
        .clamp(config.nudge.growth_floor, config.nudge.growth_cap);
    let growth_floor = config
        .nudge
        .min_growth_floor
        .max((config.nudge.min_growth_ratio * growth_step as f64).round() as usize);
    let min_pressure_benefit = config
        .compress
        .min_compress_range
        .min(growth_step / 2)
        .max(500);

    let over_limit = usage >= config.nudge.max_context_limit_pct;
    let emergency_override = usage >= config.nudge.emergency_threshold_pct;
    let pressure = over_limit || emergency_override;

    // Upstream phantom-pressure guard (#5865): hold pressure-band nudges on estimate-only
    // readings until a usage-grade reading lands or `max_estimate_hold_rounds` elapses.
    let estimate_hold_streak = if token_count_source == Some("estimate") {
        state.nudge.estimate_hold_streak.saturating_add(1)
    } else {
        0
    };
    state.nudge.estimate_hold_streak = estimate_hold_streak;
    let pressure_deferred_no_sample = pressure
        && token_count_source == Some("estimate")
        && config.nudge.require_usage_sample_for_pressure
        && estimate_hold_streak <= config.nudge.max_estimate_hold_rounds;

    // Upstream #478: ride baselines down when context shrinks so a stale-high baseline
    // never creates a dead-zone.
    if state.nudge.last_per_message_nudge_tokens > 0
        && token_count < state.nudge.last_per_message_nudge_tokens
    {
        state.nudge.last_per_message_nudge_tokens = token_count;
    }
    if state.nudge.last_nudge_shown_tokens > 0 && token_count < state.nudge.last_nudge_shown_tokens
    {
        state.nudge.last_nudge_shown_tokens = token_count;
    }

    let baseline = state.nudge.last_per_message_nudge_tokens;
    let growth_reference = if state.nudge.last_nudge_shown_tokens > 0 {
        state.nudge.last_nudge_shown_tokens
    } else if baseline > 0 {
        baseline
    } else {
        token_count
    };
    let growth_since_ref = token_count.saturating_sub(growth_reference);

    // Pending mass per tier.
    let t1_pending =
        if recommendation.total_compressible_tokens >= config.compress.min_compress_range {
            recommendation.total_compressible_tokens
        } else {
            0
        };
    let mut t1_blocks: Vec<CompressionBlock> = state
        .active_blocks()
        .into_iter()
        .filter(|b| !b.retired && b.tier == CompressionTier::T1)
        .cloned()
        .collect();
    t1_blocks.sort_by_key(CompressionBlock::numeric_id);

    let mut t2_blocks: Vec<CompressionBlock> = state
        .active_blocks()
        .into_iter()
        .filter(|b| !b.retired && b.tier == CompressionTier::T2)
        .cloned()
        .collect();
    t2_blocks.sort_by_key(CompressionBlock::numeric_id);

    let t2_pending: usize = if config.tiers.enabled && t1_blocks.len() >= 2 {
        t1_blocks
            .iter()
            .map(|b| default_count_tokens(&b.summary))
            .sum()
    } else {
        0
    };
    let t3_pending: usize = if config.tiers.enabled && t2_blocks.len() >= 2 {
        t2_blocks
            .iter()
            .map(|b| default_count_tokens(&b.summary))
            .sum()
    } else {
        0
    };

    let t2_threshold =
        ((growth_step as f64) * config.nudge.tier2_growth_multiplier).round() as usize;
    let t1_stall = config.tiers.enabled && state.nudge.t1_harvest_stall;

    let first_sight_mass_ready = state.nudge.last_nudge_shown_tokens == 0
        && baseline == 0
        && usage >= config.nudge.min_context_limit_pct
        && t1_pending.max(t2_pending).max(t3_pending) >= growth_step;

    let growth_ready = first_sight_mass_ready || growth_since_ref >= growth_floor;

    let t2_count_ready = config.tiers.enabled && t1_blocks.len() >= config.tiers.tier2_trigger;
    let t3_count_ready = config.tiers.enabled && t2_blocks.len() >= config.tiers.tier3_trigger;

    let mut injected_tier: Option<CompressionTier> = None;
    let mut reason = String::new();

    if pressure && pressure_deferred_no_sample {
        let label = if emergency_override {
            "EMERGENCY"
        } else {
            "OVER-LIMIT"
        };
        reason = format!(
            "{label}: usage {}% deferred (estimate round {estimate_hold_streak} of {}) awaiting usage sample",
            (usage * 100.0).round() as u32,
            config.nudge.max_estimate_hold_rounds
        );
    } else if pressure {
        let mut candidates: Vec<(CompressionTier, usize)> = Vec::new();
        if !(t1_stall && t2_pending.max(t3_pending) >= min_pressure_benefit) {
            candidates.push((CompressionTier::T1, t1_pending));
        }
        if config.tiers.enabled {
            candidates.push((CompressionTier::T2, t2_pending));
            candidates.push((CompressionTier::T3, t3_pending));
        }
        if let Some((best_tier, best_pending)) =
            candidates.into_iter().max_by_key(|(_, pending)| *pending)
            && best_pending >= min_pressure_benefit
        {
            injected_tier = Some(best_tier);
            let label = if emergency_override {
                "EMERGENCY"
            } else {
                "OVER-LIMIT"
            };
            reason = format!(
                "{label} T{}: pending {} tok, usage {}%",
                best_tier.as_u8(),
                best_pending,
                (usage * 100.0).round() as u32
            );
        }
    } else if t3_count_ready {
        let last_shown = state.nudge.last_shown_by_tier.get(&3).copied().unwrap_or(0);
        if last_shown == 0 || token_count.saturating_sub(last_shown) >= growth_floor {
            injected_tier = Some(CompressionTier::T3);
            reason = format!("T3 count trigger: {} tier-2 blocks", t2_blocks.len());
        }
    } else if t2_count_ready {
        let last_shown = state.nudge.last_shown_by_tier.get(&2).copied().unwrap_or(0);
        if last_shown == 0 || token_count.saturating_sub(last_shown) >= growth_floor {
            injected_tier = Some(CompressionTier::T2);
            reason = format!("T2 count trigger: {} tier-1 blocks", t1_blocks.len());
        }
    } else if growth_ready {
        // Check stall-escalated or mass-dominant T3/T2 first, then T1.
        if config.tiers.enabled
            && t3_pending >= t2_threshold
            && (t1_stall || (t3_pending > t2_pending && t3_pending > t1_pending))
        {
            let last_shown = state.nudge.last_shown_by_tier.get(&3).copied().unwrap_or(0);
            if last_shown == 0 || token_count.saturating_sub(last_shown) >= growth_floor {
                injected_tier = Some(CompressionTier::T3);
                reason = format!("T3 mass ready: {} tok", t3_pending);
            }
        }
        if injected_tier.is_none()
            && config.tiers.enabled
            && t2_pending >= t2_threshold
            && (t1_stall || t2_pending > t1_pending)
        {
            let last_shown = state.nudge.last_shown_by_tier.get(&2).copied().unwrap_or(0);
            if last_shown == 0 || token_count.saturating_sub(last_shown) >= growth_floor {
                injected_tier = Some(CompressionTier::T2);
                reason = format!("T2 mass ready: {} tok", t2_pending);
            }
        }
        if injected_tier.is_none() && t1_pending >= growth_step {
            let last_shown = state.nudge.last_shown_by_tier.get(&1).copied().unwrap_or(0);
            if last_shown == 0 || token_count.saturating_sub(last_shown) >= growth_floor {
                injected_tier = Some(CompressionTier::T1);
                reason = format!(
                    "T1 growth ready: {} tok compressible (usage {}%)",
                    t1_pending,
                    (usage * 100.0).round() as u32
                );
            }
        }
    }

    if state.nudge.last_per_message_nudge_tokens == 0 && token_count > 0 {
        state.nudge.last_per_message_nudge_tokens = token_count;
    }

    let should_inject = injected_tier.is_some();
    let voice = if pressure {
        NudgeVoice::Emergency
    } else {
        NudgeVoice::Gentle
    };

    if let Some(tier) = injected_tier {
        state.nudge.last_nudge_shown_tokens = token_count;
        state
            .nudge
            .last_shown_by_tier
            .insert(tier.as_u8(), token_count);
        if tier == CompressionTier::T1 {
            state.nudge.last_t1_fire_pending = Some(t1_pending);
        }
    } else if reason.is_empty() {
        reason = format!(
            "quiet: usage {}%, T1 pending {}, growth {}",
            (usage * 100.0).round() as u32,
            t1_pending,
            growth_since_ref
        );
    }

    let tier_target_blocks = match injected_tier {
        Some(CompressionTier::T2) => t1_blocks,
        Some(CompressionTier::T3) => t2_blocks,
        _ => Vec::new(),
    };
    let spans = active_block_spans(state);

    let mut decision = NudgeDecision {
        should_inject,
        reason,
        voice,
        tier: injected_tier,
        context_usage: usage,
        is_emergency: pressure,
        compressible_ranges: recommendation.compressible_ranges.clone(),
        protected_ranges: recommendation.protected_ranges.clone(),
        tier_target_blocks,
        active_block_spans: spans,
        context_breakdown: recommendation.breakdown.clone(),
        rendered_text: None,
    };

    if decision.should_inject {
        decision.rendered_text = Some(render_nudge_text(&decision));
    }
    decision
}

/// Formats compressible and protected ranges oldest-first into a compact model-readable table.
pub fn format_ranges(compressible: &[CompressibleRange], protected: &[ProtectedRange]) -> String {
    if compressible.is_empty() && protected.is_empty() {
        return "[No specific ranges detected — compress any consumed content.]".to_string();
    }
    let mut lines = Vec::new();
    for r in compressible {
        let (lo, hi) = ordered_ref_pair(&r.start_ref, &r.end_ref);
        let user_note = if r.user_msgs > 0 {
            format!(
                " · {} user msg{}",
                r.user_msgs,
                if r.user_msgs > 1 { "s" } else { "" }
            )
        } else {
            String::new()
        };
        lines.push(format!(
            "  {lo}–{hi}  {} msgs  {} [tool {}% | text {}%]{user_note}",
            r.count,
            format_tokens_k(r.tokens),
            r.tool_pct,
            r.text_pct
        ));
    }
    for p in protected {
        let (lo, hi) = ordered_ref_pair(&p.start_ref, &p.end_ref);
        lines.push(format!(
            "  {lo}–{hi}  {} msgs  {} [PROTECTED: {} — not compressible]",
            p.count,
            format_tokens_k(p.tokens),
            p.tools.join(", ")
        ));
    }
    format!(
        "Compressible ranges ({}, oldest first):\n{}",
        lines.len(),
        lines.join("\n")
    )
}

fn format_breakdown(bd: &ContextBreakdown) -> String {
    let mut parts = Vec::new();
    if bd.system > 0 {
        parts.push(format!("{} system", format_tokens_k(bd.system)));
    }
    if bd.tool > 0 {
        parts.push(format!("{} tool", format_tokens_k(bd.tool)));
    }
    if bd.summaries > 0 {
        parts.push(format!("{} summaries", format_tokens_k(bd.summaries)));
    }
    if bd.text > 0 {
        parts.push(format!("{} text", format_tokens_k(bd.text)));
    }
    let growth = if bd.growth > 0 {
        format!("\n+{} since last nudge", format_tokens_k(bd.growth))
    } else {
        String::new()
    };
    format!("Context breakdown: {}{growth}", parts.join(" | "))
}

fn format_block_map(spans: &[BlockSpan]) -> String {
    if spans.is_empty() {
        return String::new();
    }
    let hidden = spans.len().saturating_sub(BLOCK_MAP_MAX_SHOWN);
    let shown = &spans[hidden..];
    let items: Vec<String> = shown
        .iter()
        .map(|s| {
            let tier_suffix = if s.tier.as_u8() > 1 {
                format!(" t{}", s.tier.as_u8())
            } else {
                String::new()
            };
            format!("{}={}–{}{tier_suffix}", s.block_id, s.start_ref, s.end_ref)
        })
        .collect();
    let prefix = if hidden > 0 {
        format!("…+{hidden} older · ")
    } else {
        String::new()
    };
    format!(
        "Active blocks ({}): {prefix}{}",
        spans.len(),
        items.join(" · ")
    )
}

/// Renders a [`NudgeDecision`] into the exact prompt block injected into the outbound request.
pub fn render_nudge_text(decision: &NudgeDecision) -> String {
    render_nudge_text_impl(decision, true)
}

/// Renders an injected nudge for a request that carries the given system prompt.
/// Only Tier 1 can omit redundant rule text, and only if the complete canonical
/// standing ACP section for this CCR configuration is in the same request.
/// Standalone/kernel callers and incomplete standing prompts keep the full text.
pub(crate) fn render_nudge_for_system(
    decision: &NudgeDecision,
    system_prompt: &str,
    ccr_enabled: bool,
) -> Option<String> {
    let full = decision.rendered_text.as_ref()?;
    if decision.should_inject
        && decision.tier == Some(CompressionTier::T1)
        && system_prompt.contains(&build_compress_system_prompt(ccr_enabled))
    {
        Some(render_nudge_text_impl(decision, false))
    } else {
        Some(full.clone())
    }
}

const STANDING_RULES_REMINDER: &str =
    "Follow the standing Compression Philosophy and HOW TO COMPRESS rules above.";

fn render_nudge_text_impl(decision: &NudgeDecision, include_standing_rules: bool) -> String {
    let breakdown = format_breakdown(&decision.context_breakdown);
    let ranges = format_ranges(&decision.compressible_ranges, &decision.protected_ranges);
    let block_map = format_block_map(&decision.active_block_spans);

    if matches!(
        decision.tier,
        Some(CompressionTier::T2 | CompressionTier::T3)
    ) {
        let is_t2 = decision.tier == Some(CompressionTier::T2);
        let tier_num = if is_t2 { 2 } else { 3 };
        let action_label = if is_t2 {
            "DISTILLATION"
        } else {
            "CONDENSATION"
        };
        let trigger = if decision.is_emergency {
            format!(
                "[EMERGENCY — TIER {tier_num} {action_label}] Context limit reached — distill NOW into a denser summary to reclaim tokens."
            )
        } else {
            format!("[TIER {tier_num} {action_label} TRIGGER]")
        };
        let start_id = decision
            .tier_target_blocks
            .first()
            .map(|b| b.block_id.as_str())
            .unwrap_or("b1");
        let end_id = decision
            .tier_target_blocks
            .last()
            .map(|b| b.block_id.as_str())
            .unwrap_or("b5");
        let mut block_lines = Vec::new();
        for b in &decision.tier_target_blocks {
            let sum_tok = default_count_tokens(&b.summary);
            let topic = b
                .topic
                .as_deref()
                .map(|t| format!("  \"{t}\""))
                .unwrap_or_default();
            block_lines.push(format!(
                "  {}  {} msgs  {}→{}{topic}",
                b.block_id,
                b.effective_message_ids.len(),
                format_tokens_k(b.compressed_tokens),
                format_tokens_k(sum_tok)
            ));
        }
        let tier_rules = if is_t2 {
            TIER2_DISTILL_RULES
        } else {
            TIER3_CONDENSE_RULES
        };
        return format!(
            "[ACP Context Nudge]\n{breakdown}\n\n{trigger}\nUse block IDs as boundaries (e.g. `compress({{ content: \"{start_id}–{end_id} topic\\nsummary...\" }})`). Never mention internal block/message IDs (`bN`, `mNNNNN`) in replies to the user.\nTarget blocks ({}):\n{}\n\n{tier_rules}",
            decision.tier_target_blocks.len(),
            block_lines.join("\n")
        );
    }

    let header = if decision.is_emergency {
        "⚠️ Context limit reached — compress now. Prioritize consumed tool outputs."
    } else {
        "This is an efficiency nudge to compress early and keep context lean — not an overflow warning."
    };
    let philosophy = if include_standing_rules {
        format!("\n\n{COMPRESS_PHILOSOPHY}")
    } else {
        String::new()
    };
    let how_to = if include_standing_rules {
        HOW_TO_COMPRESS_RULES
    } else {
        STANDING_RULES_REMINDER
    };
    let map_line = if block_map.is_empty() {
        String::new()
    } else {
        format!("\n{block_map}")
    };
    format!(
        "[ACP Context Nudge]\n{header}{philosophy}\n\n{breakdown}{map_line}\n\n{ranges}\n\n{ONE_CALL_HINT}\nNever mention internal message refs (`mNNNNN`), block IDs (`bN`), or `<acp>` tags in replies to the user.\n\n{how_to}"
    )
}

#[cfg(test)]
mod standing_rule_tests {
    use super::*;

    fn decision(tier: CompressionTier, emergency: bool) -> NudgeDecision {
        let mut decision = NudgeDecision {
            should_inject: true,
            reason: "test".into(),
            voice: if emergency {
                NudgeVoice::Emergency
            } else {
                NudgeVoice::Gentle
            },
            tier: Some(tier),
            context_usage: 0.8,
            is_emergency: emergency,
            compressible_ranges: vec![CompressibleRange {
                start_ref: "m00001".into(),
                end_ref: "m00003".into(),
                start_index: 0,
                end_index: 2,
                count: 3,
                tokens: 4000,
                user_msgs: 1,
                tool_pct: 60,
                text_pct: 40,
            }],
            protected_ranges: vec![ProtectedRange {
                start_ref: "m00004".into(),
                end_ref: "m00005".into(),
                start_index: 3,
                end_index: 4,
                count: 2,
                tokens: 100,
                tools: vec!["read_file".into()],
            }],
            tier_target_blocks: Vec::new(),
            active_block_spans: Vec::new(),
            context_breakdown: ContextBreakdown {
                system: 500,
                tool: 4000,
                growth: 1000,
                ..Default::default()
            },
            rendered_text: None,
        };
        decision.rendered_text = Some(render_nudge_text(&decision));
        decision
    }

    #[test]
    fn full_standing_t1_removes_only_two_duplicate_rules_and_keeps_a_reminder() {
        for emergency in [false, true] {
            for ccr in [false, true] {
                let decision = decision(CompressionTier::T1, emergency);
                let full = decision.rendered_text.as_deref().unwrap();
                let system = format!(
                    "Respect the user's constraints.\n\n{}\n\nOther native rules",
                    build_compress_system_prompt(ccr)
                );
                let compact = render_nudge_for_system(&decision, &system, ccr).unwrap();
                // Byte-exact expected delta: preserve dynamic urgency, ranges,
                // protection, breakdown, one-call/visibility rules and all other text.
                let expected = full
                    .replace(&format!("\n\n{COMPRESS_PHILOSOPHY}"), "")
                    .replace(HOW_TO_COMPRESS_RULES, STANDING_RULES_REMINDER);
                assert_eq!(compact, expected);
                assert!(full.contains(COMPRESS_PHILOSOPHY) && full.contains(HOW_TO_COMPRESS_RULES));
                assert!(
                    system.contains(COMPRESS_PHILOSOPHY) && system.contains(HOW_TO_COMPRESS_RULES)
                );
                assert!(
                    compact.contains(ONE_CALL_HINT) && compact.contains("PROTECTED: read_file")
                );
                assert!(compact.contains("Never mention internal message refs"));
                assert!(compact.contains("m00001–m00003"));
                assert_eq!(
                    full.len() - compact.len(),
                    2 + COMPRESS_PHILOSOPHY.len() + HOW_TO_COMPRESS_RULES.len()
                        - STANDING_RULES_REMINDER.len()
                );
                // The standing rules themselves can become shorter. Compare against
                // their current estimated cost, not a historical token threshold.
                let removed = default_count_tokens(COMPRESS_PHILOSOPHY)
                    + default_count_tokens(HOW_TO_COMPRESS_RULES)
                    - default_count_tokens(STANDING_RULES_REMINDER);
                let saved = default_count_tokens(full) - default_count_tokens(&compact);
                assert!(saved > 0 && saved.abs_diff(removed) <= 2);
            }
        }
    }

    #[test]
    fn missing_or_partial_standing_and_higher_tiers_keep_original_render() {
        let decision = decision(CompressionTier::T1, false);
        let full = decision.rendered_text.as_ref().unwrap();
        let system = build_compress_system_prompt(true);
        let incomplete = system.replace(HOW_TO_COMPRESS_RULES, "");
        let constants_only = format!("{COMPRESS_PHILOSOPHY}\n{HOW_TO_COMPRESS_RULES}");
        let other_ccr = build_compress_system_prompt(false);
        for partial in [
            "",
            incomplete.as_str(),
            constants_only.as_str(),
            other_ccr.as_str(),
        ] {
            assert_eq!(
                render_nudge_for_system(&decision, partial, true).as_ref(),
                Some(full)
            );
        }
        for tier in [CompressionTier::T2, CompressionTier::T3] {
            let higher = self::decision(tier, true);
            assert_eq!(
                render_nudge_for_system(&higher, &system, true),
                higher.rendered_text
            );
        }
        let mut absent = decision;
        absent.should_inject = false;
        absent.rendered_text = None;
        assert!(render_nudge_for_system(&absent, &system, true).is_none());
    }

    #[test]
    fn phantom_pressure_guard_holds_estimate_until_usage_or_backstop() {
        let cfg = AcpConfig::default_for_window(100_000);
        let mut state = CompressionState::default();
        let rec = Recommendation {
            total_compressible_tokens: 20_000,
            ..Default::default()
        };

        // Estimate rounds 1 and 2 are held (upstream maxEstimateHoldRounds = 2).
        let d1 = decide_nudge_with_source(&mut state, &cfg, 80_000, &rec, Some("estimate"));
        assert!(!d1.should_inject);
        assert_eq!(state.nudge.estimate_hold_streak, 1);

        let d2 = decide_nudge_with_source(&mut state, &cfg, 80_000, &rec, Some("estimate"));
        assert!(!d2.should_inject);
        assert_eq!(state.nudge.estimate_hold_streak, 2);

        // Estimate round 3 exceeds backstop and fires.
        let d3 = decide_nudge_with_source(&mut state, &cfg, 80_000, &rec, Some("estimate"));
        assert!(d3.should_inject);
        assert_eq!(state.nudge.estimate_hold_streak, 3);

        // A usage-grade reading resets the streak and rides baseline down when context shrinks.
        let _ = decide_nudge_with_source(&mut state, &cfg, 30_000, &rec, Some("usage"));
        assert_eq!(state.nudge.estimate_hold_streak, 0);
        assert_eq!(state.nudge.last_per_message_nudge_tokens, 30_000);
        assert_eq!(state.nudge.last_nudge_shown_tokens, 30_000);
    }
}
