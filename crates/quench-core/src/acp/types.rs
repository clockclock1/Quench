//! Core domain types and configuration for the pure-Rust `billion-context` (`acp-kernel`)
//! context-compression engine.
//!
//! All types in this module are plain, host-agnostic data structures (`Serialize + Deserialize`)
//! with zero I/O or GUI dependencies.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Role of a message inside the ACP kernel view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoreRole {
    /// System prompt or synthetic summary carrier.
    System,
    /// User message.
    User,
    /// Assistant message (prose, reasoning, or tool call).
    Assistant,
    /// Tool result message.
    Tool,
}

impl CoreRole {
    /// Lowercase wire name for display.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// Content kind of a [`CoreMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CoreContentType {
    /// Plain prose / user text / assistant text / summary text.
    Text,
    /// Structured tool invocation emitted by the assistant.
    ToolCall,
    /// Tool execution output answering a tool call.
    ToolResult,
    /// Hidden model reasoning / thinking trace.
    Reasoning,
}

impl CoreContentType {
    /// Canonical lowercase label used inside `<acp type="...">` tags.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::ToolCall => "tool-call",
            Self::ToolResult => "tool-result",
            Self::Reasoning => "reasoning",
        }
    }
}

/// Host-agnostic projection of one message in the conversation stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreMessage {
    /// Stable, unique identifier for this message within the session.
    pub id: String,
    /// Author role.
    pub role: CoreRole,
    /// Structural content kind.
    pub content_type: CoreContentType,
    /// Visible text body (or serialized tool arguments for `ToolCall`).
    #[serde(default)]
    pub text: String,
    /// Tool name for `ToolCall` / `ToolResult` entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Linking identifier between a `ToolCall` and its answering `ToolResult`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Metered token count of hidden reasoning attached to this message (metering-only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_tokens: Option<usize>,
    /// Source index in the host `Conversation::messages()` slice when projected from Quench.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<usize>,
}

impl CoreMessage {
    /// Constructs a plain text core message.
    pub fn text(id: impl Into<String>, role: CoreRole, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role,
            content_type: CoreContentType::Text,
            text: text.into(),
            tool_name: None,
            tool_call_id: None,
            thinking_tokens: None,
            source_index: None,
        }
    }

    /// Returns `true` when this message represents either half of a tool exchange.
    pub fn is_tool(&self) -> bool {
        matches!(
            self.content_type,
            CoreContentType::ToolCall | CoreContentType::ToolResult
        ) || self.role == CoreRole::Tool
    }
}

/// LSM-like hierarchical compression tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CompressionTier {
    /// Tier 1: summary of raw conversation messages.
    T1 = 1,
    /// Tier 2: distilled summary of multiple Tier-1 blocks.
    T2 = 2,
    /// Tier 3: ultra-condensed lookup index of multiple Tier-2 blocks.
    T3 = 3,
}

impl CompressionTier {
    /// Numeric tier value (`1`, `2`, or `3`).
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Computes the next tier up, capped at [`Self::T3`].
    pub const fn next_up(self) -> Self {
        match self {
            Self::T1 => Self::T2,
            Self::T2 | Self::T3 => Self::T3,
        }
    }

    /// Converts from a numeric level (`1..=3`), clamping out-of-range values.
    pub const fn from_u8(level: u8) -> Self {
        match level {
            0 | 1 => Self::T1,
            2 => Self::T2,
            _ => Self::T3,
        }
    }
}

/// Generational age bucket of a [`CompressionBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockGeneration {
    /// Newly created block that has survived fewer than `promotion_threshold` turns.
    #[default]
    Young,
    /// Mature block promoted after surviving `promotion_threshold` turns.
    Old,
}

/// One compressed summary block covering a message range (or higher-tier distillation of blocks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressionBlock {
    /// Monotonic block identifier (`"b1"`, `"b2"`, ...).
    pub block_id: String,
    /// Identifier of the `compress` invocation that created this block (`"r1"`, ...).
    pub run_id: String,
    /// Hierarchical compression tier (`T1`, `T2`, or `T3`).
    pub tier: CompressionTier,
    /// Optional short topic label for display and search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Model-authored summary replacing the folded messages.
    pub summary: String,
    /// Raw message IDs directly folded by this block (not inherited from child blocks).
    #[serde(default)]
    pub direct_message_ids: Vec<String>,
    /// Full transitive closure of all raw message IDs covered by this block.
    #[serde(default)]
    pub effective_message_ids: Vec<String>,
    /// Immediate child block IDs consumed by this block (for T2/T3 distillation).
    #[serde(default)]
    pub direct_block_ids: Vec<String>,
    /// Estimated token count of the original content replaced by this block.
    #[serde(default)]
    pub compressed_tokens: usize,
    /// Unix epoch milliseconds when this block was created.
    #[serde(default)]
    pub created_at_ms: u64,
    /// Number of turns this active block has survived.
    #[serde(default)]
    pub survived_count: u32,
    /// Young vs. old generation for promotion tracking.
    #[serde(default)]
    pub generation: BlockGeneration,
    /// Whether this block currently suppresses its covered messages in the wire view.
    #[serde(default = "default_true")]
    pub active: bool,
    /// Whether the user/model explicitly expanded this block so sync will not re-activate it.
    #[serde(default)]
    pub expanded: bool,
    /// Marked when inline `decompress` restored the block's contents, allowing refold-in-place.
    #[serde(default)]
    pub restored_inline: bool,
    /// Retired blocks stay covered (hidden originals) while omitting their summary from the wire.
    #[serde(default)]
    pub retired: bool,
    /// Tool call ID of the originating `compress` call (enables #4311 duplicate suppression).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_call_id: Option<String>,
    /// Canonical starting ref (`m00001` or `b1`) when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ref: Option<String>,
    /// Canonical ending ref (`m00020` or `b5`) when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ref: Option<String>,
}

impl CompressionBlock {
    /// Numeric portion of `block_id` (`"b12"` -> `12`).
    pub fn numeric_id(&self) -> u64 {
        self.block_id
            .strip_prefix('b')
            .and_then(|rest| rest.parse::<u64>().ok())
            .unwrap_or(0)
    }
}

/// Pre-resolved display span of one active block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockSpan {
    /// Block identifier (`"b1"`).
    pub block_id: String,
    /// Compression tier.
    pub tier: CompressionTier,
    /// Earliest message ref covered by this block.
    pub start_ref: String,
    /// Latest message ref covered by this block.
    pub end_ref: String,
}

/// Bidirectional monotonic mapping between raw message IDs and padded `mNNNNN` refs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRefMap {
    /// Raw message ID -> `"m00001"` (or `"BLOCKED"`).
    #[serde(default)]
    pub by_raw: BTreeMap<String, String>,
    /// `"m00001"` -> raw message ID.
    #[serde(default)]
    pub by_ref: BTreeMap<String, String>,
}

/// Growth-gating and per-tier cadence bookkeeping for nudges.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NudgeState {
    /// Token count baseline recorded at the last nudge check.
    #[serde(default)]
    pub last_per_message_nudge_tokens: usize,
    /// Token count when the most recent nudge was actually injected (`0` if cleared by compress).
    #[serde(default)]
    pub last_nudge_shown_tokens: usize,
    /// General baseline tokens after compression.
    #[serde(default)]
    pub baseline_tokens: usize,
    /// Per-tier token count when that tier (`1`, `2`, `3`) last showed a nudge.
    #[serde(default)]
    pub last_shown_by_tier: BTreeMap<u8, usize>,
    /// Offered T1 pending tokens at the last T1 nudge fire (for harvest-stall detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_t1_fire_pending: Option<usize>,
    /// Whether the last T1 fold harvested less than `STALL_HARVEST_RATIO` of offered mass.
    #[serde(default)]
    pub t1_harvest_stall: bool,
    /// Consecutive estimate-only rounds (backstop for backends that never emit usage).
    #[serde(default)]
    pub estimate_hold_streak: u32,
}

/// Cumulative compression telemetry for a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressionStats {
    /// Total original tokens folded into blocks across the session.
    #[serde(default)]
    pub tokens_compressed: u64,
    /// Total number of blocks created across the session.
    #[serde(default)]
    pub compression_count: u64,
    /// Total large tool outputs offloaded to the CCR content store.
    #[serde(default)]
    pub stored_count: u64,
    /// Total successful `acp_retrieve` lookups.
    #[serde(default)]
    pub retrieval_count: u64,
}

/// Persisted emergency-truncation clip keyed by message ref so clipped bytes stay
/// prefix-cache stable across turns until the next fold clears the latch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmergencyTruncateLatchEntry {
    /// Padded ref (`"m00042"`).
    pub ref_id: String,
    /// Post-clip message text.
    pub text: String,
}

/// Full serializable ACP compression state for one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressionState {
    /// All blocks ever created in this session (active and inactive).
    #[serde(default)]
    pub blocks: Vec<CompressionBlock>,
    /// Monotonic raw-id <-> `mNNNNN` ref ledger.
    #[serde(default)]
    pub message_refs: MessageRefMap,
    /// First-render token count snapshot per ref (`mNNNNN` -> tokens) for stable `<acp>` tags.
    #[serde(default)]
    pub token_snapshot: BTreeMap<String, usize>,
    /// Growth-gating and tier cadence state.
    #[serde(default)]
    pub nudge: NudgeState,
    /// Cumulative statistics.
    #[serde(default)]
    pub stats: CompressionStats,
    /// Monotonic next numeric block id (`1` -> `"b1"`).
    #[serde(default = "default_one")]
    pub next_block_id: u64,
    /// Monotonic next numeric run id (`1` -> `"r1"`).
    #[serde(default = "default_one")]
    pub next_run_id: u64,
    /// Monotonic next numeric message ref index (`1` -> `"m00001"`).
    #[serde(default = "default_one")]
    pub next_ref_index: u64,
    /// Emergency-truncation byte-stability latch (cleared on successful fold).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emergency_truncate_latch: Vec<EmergencyTruncateLatchEntry>,
    /// Consecutive turns stuck above `truncate.threshold` with no reclaimable mass.
    #[serde(default)]
    pub terminal_streak: u32,
    /// Archived original message bodies keyed by raw message ID, enabling lossless
    /// `decompress` and `search_context` across app restarts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub archived_messages: BTreeMap<String, ArchivedMessage>,
}

/// Compact archived copy of an original message stored when folded into a block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedMessage {
    /// Role of the original message.
    pub role: CoreRole,
    /// Content kind.
    pub content_type: CoreContentType,
    /// Optional tool name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Verbatim text content before folding.
    pub text: String,
}

impl Default for CompressionState {
    fn default() -> Self {
        Self::new()
    }
}

impl CompressionState {
    /// Creates an empty initial compression state.
    pub fn new() -> Self {
        Self {
            blocks: Vec::new(),
            message_refs: MessageRefMap::default(),
            token_snapshot: BTreeMap::new(),
            nudge: NudgeState::default(),
            stats: CompressionStats::default(),
            next_block_id: 1,
            next_run_id: 1,
            next_ref_index: 1,
            emergency_truncate_latch: Vec::new(),
            terminal_streak: 0,
            archived_messages: BTreeMap::new(),
        }
    }

    /// Allocates the next unique block identifier (`"b1"`, `"b2"`, ...).
    pub fn allocate_block_id(&mut self) -> String {
        let id = format!("b{}", self.next_block_id);
        self.next_block_id = self.next_block_id.saturating_add(1);
        id
    }

    /// Allocates the next unique compression run identifier (`"r1"`, `"r2"`, ...).
    pub fn allocate_run_id(&mut self) -> String {
        let id = format!("r{}", self.next_run_id);
        self.next_run_id = self.next_run_id.saturating_add(1);
        id
    }

    /// Finds a block by exact block ID (`"b3"`).
    pub fn block_by_id(&self, block_id: &str) -> Option<&CompressionBlock> {
        self.blocks.iter().find(|b| b.block_id == block_id)
    }

    /// Returns all currently active blocks.
    pub fn active_blocks(&self) -> Vec<&CompressionBlock> {
        self.blocks.iter().filter(|b| b.active).collect()
    }

    /// Returns the union of `effective_message_ids` across all active blocks.
    pub fn covered_message_ids(&self) -> BTreeSet<String> {
        let mut covered = BTreeSet::new();
        for block in &self.blocks {
            if !block.active {
                continue;
            }
            for id in &block.effective_message_ids {
                covered.insert(id.clone());
            }
        }
        covered
    }

    /// Advances survival counters on active blocks and promotes mature young blocks to `Old`.
    pub fn advance_survival(&mut self, promotion_threshold: u32) {
        let threshold = promotion_threshold.max(1);
        for block in &mut self.blocks {
            if !block.active {
                continue;
            }
            block.survived_count = block.survived_count.saturating_add(1);
            if block.generation == BlockGeneration::Young && block.survived_count >= threshold {
                block.generation = BlockGeneration::Old;
            }
        }
    }
}

/// Strategy controlling which messages get `<acp>` ref tags injected into their wire text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RenderStrategy {
    /// Tag every mapped message.
    All,
    /// Tag only user/assistant text messages.
    TextOnly,
    /// Tag user/assistant text and tool results, leaving tool-call JSON arguments pristine.
    #[default]
    TextPlusToolResult,
    /// Do not inject `<acp>` tags into text at all.
    None,
}

/// Multi-tier LSM distillation configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TierConfig {
    /// Whether T2/T3 distillation triggers are enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Active T1 block count trigger (high default = mass-driven, matching upstream #379).
    #[serde(default = "default_tier2_trigger")]
    pub tier2_trigger: usize,
    /// Active T2 block count trigger (high default = mass-driven, matching upstream #379).
    #[serde(default = "default_tier3_trigger")]
    pub tier3_trigger: usize,
}

impl Default for TierConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tier2_trigger: default_tier2_trigger(),
            tier3_trigger: default_tier3_trigger(),
        }
    }
}

/// Growth-gated nudge scheduling policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NudgeConfig {
    /// Usage fraction where the high-pressure over-limit band begins (default `0.75`).
    #[serde(default = "default_max_context_pct")]
    pub max_context_limit_pct: f64,
    /// Minimum context usage fraction for first-sight mass bypass (default `0.45`).
    #[serde(default = "default_min_context_pct")]
    pub min_context_limit_pct: f64,
    /// Usage fraction where emergency nudges fire (default `0.95`).
    #[serde(default = "default_emergency_pct")]
    pub emergency_threshold_pct: f64,
    /// Adaptive growth ratio of the context window (default `0.05`).
    #[serde(default = "default_growth_ratio")]
    pub growth_ratio: f64,
    /// Minimum growth step floor in tokens (default `50_000` for 200K+ windows, scaled for smaller).
    #[serde(default = "default_growth_floor")]
    pub growth_floor: usize,
    /// Maximum growth step cap in tokens (default `50_000`).
    #[serde(default = "default_growth_cap")]
    pub growth_cap: usize,
    /// Minimum cadence floor between repeated nudges (default `20_000`).
    #[serde(default = "default_min_growth_floor")]
    pub min_growth_floor: usize,
    /// Fraction of growth step used as cadence floor (default `0.45`).
    #[serde(default = "default_min_growth_ratio")]
    pub min_growth_ratio: f64,
    /// Multiplier on growth step for T2/T3 token-mass distillation triggers (default `1.5`).
    #[serde(default = "default_tier2_mult")]
    pub tier2_growth_multiplier: f64,
    /// Upstream phantom-pressure guard: defer pressure-band nudges on estimate-only readings
    /// until a provider billing sample arrives or `max_estimate_hold_rounds` elapses.
    #[serde(default = "default_true")]
    pub require_usage_sample_for_pressure: bool,
    /// Backstop bound on consecutive estimate-only rounds before pressure nudges fire anyway.
    #[serde(default = "default_max_estimate_hold_rounds")]
    pub max_estimate_hold_rounds: u32,
}

fn default_max_estimate_hold_rounds() -> u32 {
    2
}

impl Default for NudgeConfig {
    fn default() -> Self {
        Self {
            max_context_limit_pct: default_max_context_pct(),
            min_context_limit_pct: default_min_context_pct(),
            emergency_threshold_pct: default_emergency_pct(),
            growth_ratio: default_growth_ratio(),
            growth_floor: default_growth_floor(),
            growth_cap: default_growth_cap(),
            min_growth_floor: default_min_growth_floor(),
            min_growth_ratio: default_min_growth_ratio(),
            tier2_growth_multiplier: default_tier2_mult(),
            require_usage_sample_for_pressure: true,
            max_estimate_hold_rounds: default_max_estimate_hold_rounds(),
        }
    }
}

/// Emergency tool-output truncation configuration (last-resort safety valve).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TruncateConfig {
    /// Usage fraction at or above which emergency truncation activates (default `0.95`).
    #[serde(default = "default_emergency_pct")]
    pub threshold: f64,
    /// Consecutive stuck events before emitting a terminal escape warning (default `3`).
    #[serde(default = "default_terminal_escape_after")]
    pub terminal_escape_after: u32,
}

impl Default for TruncateConfig {
    fn default() -> Self {
        Self {
            threshold: default_emergency_pct(),
            terminal_escape_after: default_terminal_escape_after(),
        }
    }
}

/// Summary and range validation bounds for `compress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressLimitsConfig {
    /// Minimum total tokens for a range to qualify for routine compression (default `5_000`).
    #[serde(default = "default_min_compress_range")]
    pub min_compress_range: usize,
    /// Maximum allowed summary length in characters (default `20_000`).
    #[serde(default = "default_max_summary_length")]
    pub max_summary_length: usize,
    /// Minimum allowed summary length in characters (default `50`).
    #[serde(default = "default_min_summary_length")]
    pub min_summary_length: usize,
}

impl Default for CompressLimitsConfig {
    fn default() -> Self {
        Self {
            min_compress_range: default_min_compress_range(),
            max_summary_length: default_max_summary_length(),
            min_summary_length: default_min_summary_length(),
        }
    }
}

/// Content-Cached Retrieval (CCR) lossless large tool-output offload configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CcrConfig {
    /// Opt-in flag (default `false`, matching upstream `acp-kernel`).
    #[serde(default)]
    pub enabled: bool,
    /// Only tool results at or above this token count are offloaded (default `4_000`).
    #[serde(default = "default_ccr_min_tokens")]
    pub min_tool_tokens: usize,
    /// Tool names excluded from CCR offload.
    #[serde(default)]
    pub exclude_tools: Vec<String>,
    /// Maximum preview characters shown in the placeholder line (default `96`).
    #[serde(default = "default_ccr_head_chars")]
    pub max_head_chars: usize,
    /// Maximum tokens returned inline by `acp_retrieve` (default `4_000`).
    #[serde(default = "default_ccr_min_tokens")]
    pub retrieve_inline_tokens: usize,
}

impl Default for CcrConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_tool_tokens: default_ccr_min_tokens(),
            exclude_tools: Vec::new(),
            max_head_chars: default_ccr_head_chars(),
            retrieve_inline_tokens: default_ccr_min_tokens(),
        }
    }
}

/// Top-level configuration for the embedded `billion-context` (`acp-kernel`) engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcpConfig {
    /// Master switch for Billion-Context model-driven hierarchical compression (default `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Multi-tier distillation thresholds.
    #[serde(default)]
    pub tiers: TierConfig,
    /// Nudge cadence and band thresholds.
    #[serde(default)]
    pub nudge: NudgeConfig,
    /// Turns survived before a young block promotes to old generation (default `5`).
    #[serde(default = "default_promotion_threshold")]
    pub promotion_threshold: u32,
    /// Emergency truncation safety valve.
    #[serde(default)]
    pub truncate: TruncateConfig,
    /// Summary and range validation bounds.
    #[serde(default)]
    pub compress: CompressLimitsConfig,
    /// Tool names whose outputs are protected from routine compression recommendations.
    #[serde(default)]
    pub protected_tools: Vec<String>,
    /// Most recent messages kept verbatim in the soft-protected tail (default `3`).
    #[serde(default = "default_preserve_recent_messages")]
    pub preserve_recent_messages: usize,
    /// Most recent tokens kept verbatim in the soft-protected tail (default `5_000`).
    #[serde(default = "default_preserve_recent_tokens")]
    pub preserve_recent_tokens: usize,
    /// Active model's context window in tokens.
    #[serde(default = "default_context_limit")]
    pub model_context_limit: usize,
    /// Lossless CCR tool-result offload configuration.
    #[serde(default)]
    pub ccr: CcrConfig,
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self::default_for_window(128_000)
    }
}

impl AcpConfig {
    /// Builds an [`AcpConfig`] tuned for `model_context_limit` tokens, matching upstream
    /// `billion-context/kernel/src/config.ts` defaults while scaling cleanly for smaller windows.
    pub fn default_for_window(model_context_limit: usize) -> Self {
        let limit = model_context_limit.max(4_096);
        // Scale growth floors proportionally when running on small context windows (< 128K)
        // so nudges still trigger well before the window overflows, while keeping upstream
        // 200K+ defaults verbatim (50K growth / 20K cadence / 5K min range).
        let scale = (limit as f64 / 200_000.0).clamp(0.08, 1.0);
        let growth_floor = ((50_000.0 * scale).round() as usize).max(2_000);
        let min_growth_floor = ((20_000.0 * scale).round() as usize).max(1_000);
        let min_compress_range = ((5_000.0 * scale).round() as usize).max(500);
        let preserve_recent_tokens = ((5_000.0 * scale).round() as usize).max(1_000);
        Self {
            enabled: true,
            tiers: TierConfig::default(),
            nudge: NudgeConfig {
                growth_floor,
                growth_cap: 50_000.max(growth_floor),
                min_growth_floor,
                ..NudgeConfig::default()
            },
            promotion_threshold: default_promotion_threshold(),
            truncate: TruncateConfig::default(),
            compress: CompressLimitsConfig {
                min_compress_range,
                ..CompressLimitsConfig::default()
            },
            protected_tools: Vec::new(),
            preserve_recent_messages: default_preserve_recent_messages(),
            preserve_recent_tokens,
            model_context_limit: limit,
            ccr: CcrConfig::default(),
        }
    }

    /// Validates configuration invariants and returns human-readable warnings when invalid.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if self.model_context_limit == 0 {
            errors.push("model_context_limit must be positive".to_string());
        }
        if self.nudge.min_context_limit_pct > self.nudge.max_context_limit_pct {
            errors.push("nudge.min_context_limit_pct must not exceed max_context_limit_pct".into());
        }
        if self.nudge.max_context_limit_pct > self.nudge.emergency_threshold_pct {
            errors
                .push("nudge.max_context_limit_pct must not exceed emergency_threshold_pct".into());
        }
        if self.promotion_threshold < 1 {
            errors.push("promotion_threshold must be >= 1".into());
        }
        if self.truncate.threshold <= 0.0 || self.truncate.threshold > 1.0 {
            errors.push("truncate.threshold must be in (0, 1]".into());
        }
        if self.tiers.tier3_trigger <= self.tiers.tier2_trigger {
            errors.push("tiers.tier3_trigger must be greater than tiers.tier2_trigger".into());
        }
        errors
    }
}

/// One contiguous compressible span advertised to the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressibleRange {
    /// Starting message ref (`"m00005"`).
    pub start_ref: String,
    /// Ending message ref (`"m00020"`).
    pub end_ref: String,
    /// Inclusive array start index in the visible view.
    pub start_index: usize,
    /// Inclusive array end index in the visible view.
    pub end_index: usize,
    /// Number of messages in this span.
    pub count: usize,
    /// Estimated total tokens in this span.
    pub tokens: usize,
    /// Number of user messages inside this span.
    pub user_msgs: usize,
    /// Percentage (`0..=100`) of tokens belonging to tool calls/results.
    pub tool_pct: u8,
    /// Percentage (`0..=100`) of tokens belonging to prose text.
    pub text_pct: u8,
}

/// One contiguous protected span shown for transparency alongside compressible ranges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedRange {
    /// Starting message ref.
    pub start_ref: String,
    /// Ending message ref.
    pub end_ref: String,
    /// Inclusive start index.
    pub start_index: usize,
    /// Inclusive end index.
    pub end_index: usize,
    /// Message count.
    pub count: usize,
    /// Token count.
    pub tokens: usize,
    /// Tool names responsible for protection.
    pub tools: Vec<String>,
}

/// Token distribution across visible context categories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    /// System prompt tokens.
    pub system: usize,
    /// Tool calls & tool results tokens.
    pub tool: usize,
    /// Active block summary tokens.
    pub summaries: usize,
    /// Plain user/assistant text tokens.
    pub text: usize,
    /// Growth since the previous nudge baseline.
    pub growth: usize,
}

/// Recommendation output produced every turn by the `recommend` pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recommendation {
    /// Protected message refs (`mNNNNN`) in the soft tail + protected tools.
    pub protected_refs: BTreeSet<String>,
    /// Compressible ranges oldest-first.
    pub compressible_ranges: Vec<CompressibleRange>,
    /// Protected ranges oldest-first.
    pub protected_ranges: Vec<ProtectedRange>,
    /// Total compressible tokens across all viable ranges.
    pub total_compressible_tokens: usize,
    /// Visible context breakdown.
    pub breakdown: ContextBreakdown,
}

/// Voice / urgency level of a rendered nudge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NudgeVoice {
    /// Routine efficiency nudge (advisory).
    Gentle,
    /// High-pressure / context-limit emergency nudge.
    Emergency,
}

/// Output of the growth-gated nudge scheduler.
#[derive(Debug, Clone, PartialEq)]
pub struct NudgeDecision {
    /// Whether a nudge message should be injected into this turn's outbound request.
    pub should_inject: bool,
    /// Human-readable reason explaining why it fired or was withheld.
    pub reason: String,
    /// Urgency voice.
    pub voice: NudgeVoice,
    /// Target tier (`Some(T1 | T2 | T3)` when firing).
    pub tier: Option<CompressionTier>,
    /// Current context utilization ratio (`token_count / model_context_limit`).
    pub context_usage: f64,
    /// Whether the high-pressure over-limit or emergency band fired.
    pub is_emergency: bool,
    /// Compressible ranges for T1 nudges.
    pub compressible_ranges: Vec<CompressibleRange>,
    /// Protected ranges for transparency.
    pub protected_ranges: Vec<ProtectedRange>,
    /// Target blocks for T2/T3 distillation nudges.
    pub tier_target_blocks: Vec<CompressionBlock>,
    /// Active block spans for the compact block map.
    pub active_block_spans: Vec<BlockSpan>,
    /// Context category breakdown.
    pub context_breakdown: ContextBreakdown,
    /// Rendered nudge prompt text ready for injection when `should_inject` is `true`.
    pub rendered_text: Option<String>,
}

/// Signal emitted when irreducible context stays pinned above `truncate.threshold`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalEscapeSignal {
    /// Guidance message explaining the irreducible context condition.
    pub message: String,
    /// Current usage ratio.
    pub usage: f64,
    /// Token count.
    pub token_count: usize,
    /// Context window limit.
    pub model_context_limit: usize,
    /// Consecutive turns stuck above threshold.
    pub stuck_events: u32,
}

/// One parsed range specification submitted to `compress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressRangeSpec {
    /// Start boundary (`"m00005"` or `"b1"`).
    pub start_ref: String,
    /// End boundary (`"m00020"` or `"b4"`).
    pub end_ref: String,
    /// Model-authored summary replacing the range.
    pub summary: String,
    /// Optional short topic title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Tool call ID of the `compress` invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_call_id: Option<String>,
}

/// Structured result of `AcpKernel::apply_compression`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyCompressionResult {
    /// Number of blocks created or refolded in-place.
    pub blocks_created: usize,
    /// IDs of blocks created or refolded (`["b1", "b2"]`).
    pub created_block_ids: Vec<String>,
    /// Total original tokens compressed in this call.
    pub tokens_compressed: usize,
    /// Summary tokens written by the model.
    pub summary_tokens: usize,
    /// Human-readable errors for any rejected ranges.
    pub errors: Vec<String>,
    /// Non-fatal warnings or boundary-snap notices.
    pub notes: Vec<String>,
}

/// Structured status snapshot returned by `AcpKernel::status`.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSnapshot {
    /// Utilization ratio (`token_count / model_context_limit`).
    pub context_usage: f64,
    /// Current visible token estimate.
    pub token_count: usize,
    /// Model context window.
    pub model_context_limit: usize,
    /// Active resident block count.
    pub active_blocks: usize,
    /// Total blocks ever created.
    pub total_blocks: usize,
    /// Cumulative tokens compressed.
    pub tokens_compressed: u64,
    /// Number of stored CCR payloads.
    pub stored_messages: u64,
    /// Number of CCR retrievals.
    pub retrievals: u64,
}

fn default_true() -> bool {
    true
}

fn default_one() -> u64 {
    1
}

fn default_tier2_trigger() -> usize {
    1000
}

fn default_tier3_trigger() -> usize {
    2000
}

fn default_max_context_pct() -> f64 {
    0.75
}

fn default_min_context_pct() -> f64 {
    0.45
}

fn default_emergency_pct() -> f64 {
    0.95
}

fn default_growth_ratio() -> f64 {
    0.05
}

fn default_growth_floor() -> usize {
    50_000
}

fn default_growth_cap() -> usize {
    50_000
}

fn default_min_growth_floor() -> usize {
    20_000
}

fn default_min_growth_ratio() -> f64 {
    0.45
}

fn default_tier2_mult() -> f64 {
    1.5
}

fn default_promotion_threshold() -> u32 {
    5
}

fn default_terminal_escape_after() -> u32 {
    3
}

fn default_min_compress_range() -> usize {
    5_000
}

fn default_max_summary_length() -> usize {
    20_000
}

fn default_min_summary_length() -> usize {
    50
}

fn default_preserve_recent_messages() -> usize {
    3
}

fn default_preserve_recent_tokens() -> usize {
    5_000
}

fn default_context_limit() -> usize {
    128_000
}

fn default_ccr_min_tokens() -> usize {
    4_000
}

fn default_ccr_head_chars() -> usize {
    96
}
