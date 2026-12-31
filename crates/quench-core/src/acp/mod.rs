//! Pure-Rust refactor of [`billion-context`](https://github.com/ranxianglei/billion-context)
//! (`acp-kernel`) embedded natively inside `quench-core`.
//!
//! Instead of hard-truncating history at a single threshold, the model drives **incremental,
//! reversible, 3-tier LSM-style hierarchical compression** using built-in context tools:
//! - `compress`: folds consumed message ranges (`m00001–m00020`) into self-contained T1 blocks,
//!   or distills T1->T2 and T2->T3 blocks (`b1–b5`) as sessions grow to millions of tokens.
//! - `decompress`: cache-safely restores a block one tier up (or `full: true` to originals)
//!   without mutating the upstream prompt prefix cache.
//! - `search_context`: pure-Rust BM25 + CJK bigram + English stemming search over compressed
//!   summaries and archived originals.
//! - `acp_status`: live context utilization, active block ledger, and compressible ranges.
//! - `acp_retrieve` (opt-in CCR): lossless content-addressed offload & on-demand retrieval of
//!   oversized tool outputs.

pub mod boundaries;
pub mod ccr;
pub mod decompress;
pub mod kernel;
pub mod nudge;
pub mod parse;
pub mod prune;
pub mod recommend;
pub mod refs;
pub mod report;
pub mod rules;
pub mod search;
pub mod store;
pub mod tokenize;
pub mod truncate;
pub mod types;

pub use boundaries::{
    BoundaryError, BoundaryErrorKind, BoundaryKind, ParsedBoundary, ResolvedRange, parse_boundary,
    resolve_boundaries,
};
pub use ccr::{
    MessageContentStore, RETRIEVED_ID_PREFIX, STORED_PLACEHOLDER_MARKER, StoredRefEntry,
    apply_retrieve, build_stored_placeholder, is_retrieved_message_id, is_stored_placeholder,
    store_large_results,
};
pub use decompress::{
    CollectedBlockContent, collect_block_content, execute_decompress, parse_block_id_arg,
};
pub use kernel::{AcpKernel, ProcessTurnResult, core_to_quench_messages, quench_messages_to_core};
pub use nudge::{STALL_HARVEST_RATIO, decide_nudge, format_ranges, render_nudge_text};
pub use parse::{CompressParseKind, ParsedCompressInput, parse_compress_args, parse_line_form};
pub use prune::{
    SUMMARY_HEADER, base_id_of, is_rendered_summary_message, is_summary_message_id, prune,
    summary_block_id_of, summary_message_id,
};
pub use recommend::{
    VIABLE_RANGE_MIN_TOKENS, active_block_spans, build_recommendation, compute_protected_refs,
};
pub use refs::{
    AcpTagStreamFilter, BLOCKED_REF, assign_refs, classify_tag_type, format_acp_tag,
    highest_used_index, index_to_ref, ordered_ref_pair, raw_for_ref, ref_for_raw, ref_to_index,
    render_visible_refs_with_snapshot, strip_echoed_acp_tags, strip_own_acp_tag,
};
pub use report::{
    AcpBlockSummary, AcpOverview, StatusScope, build_status_overview, build_status_report,
};
pub use rules::{
    ACP_RETRIEVE_TOOL_NAME, ACP_STATUS_TOOL_NAME, COMPRESS_PHILOSOPHY, COMPRESS_TOOL_NAME,
    DECOMPRESS_TOOL_NAME, HOW_TO_COMPRESS_RULES, ONE_CALL_HINT, SEARCH_CONTEXT_TOOL_NAME,
    TIER2_DISTILL_RULES, TIER3_CONDENSE_RULES, WHEN_NOT_TO_COMPRESS, acp_tool_specs,
    build_compress_system_prompt, is_acp_tool_name,
};
pub use search::{SearchBlockHit, format_search_results, search_blocks, tokenize_for_search};
pub use store::{ACP_SUBDIR, AcpSessionEnvelope, AcpStore};
pub use tokenize::{
    count_message_tokens, default_count_tokens, format_tokens_compact, format_tokens_k, is_cjk_char,
};
pub use truncate::{TruncateOutcome, apply_emergency_truncate};
pub use types::{
    AcpConfig, ApplyCompressionResult, ArchivedMessage, BlockGeneration, BlockSpan, CcrConfig,
    CompressLimitsConfig, CompressRangeSpec, CompressibleRange, CompressionBlock, CompressionState,
    CompressionStats, CompressionTier, ContextBreakdown, CoreContentType, CoreMessage, CoreRole,
    EmergencyTruncateLatchEntry, MessageRefMap, NudgeConfig, NudgeDecision, NudgeState, NudgeVoice,
    ProtectedRange, Recommendation, RenderStrategy, StatusSnapshot, TerminalEscapeSignal,
    TierConfig, TruncateConfig,
};
