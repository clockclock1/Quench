//! Offline model capability catalog used to infer context window and capability bits.
//!
//! The catalog answers the questions the UI and the runtime need before a single token is spent:
//! how large is the model's context window, how many tokens can it emit, and does it support
//! images, tool calls or extended reasoning.
//!
//! Design rules for this module:
//!
//! * **No network access.** Every entry is a hand-maintained constant derived from publicly
//!   documented provider values; nothing here performs I/O, blocking work or lazy loading.
//! * **Read-only.** [`CATALOG`] is an immutable static slice; lookups never mutate and never
//!   allocate.
//! * **Deterministic.** [`lookup`] resolves an exact (case-insensitive) hit first, then the
//!   provider-stripped name, then the longest catalog key that prefixes the candidate, so the
//!   same input always yields the same answer.
//! * **Fail soft.** Unknown models fall back to [`DEFAULT_CAPABILITIES`] instead of erroring, and
//!   an explicitly configured context window always wins over the catalog value.
//!
//! Sizes are token counts taken from each vendor's public documentation; capability bits that
//! could not be confirmed are conservatively `false`.

/// Capability profile of one model family.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ModelCapabilities {
    /// Total prompt + completion token budget of the model.
    pub context_window: u32,
    /// Upper bound on tokens produced in a single completion.
    pub max_output_tokens: u32,
    /// Whether the model accepts image input.
    pub vision: bool,
    /// Whether the model supports tool / function calling.
    pub tools: bool,
    /// Whether the model exposes an extended reasoning (thinking) mode.
    pub reasoning: bool,
}

impl ModelCapabilities {
    /// Builds a capability profile from raw values; usable in `const` context.
    pub const fn new(
        context_window: u32,
        max_output_tokens: u32,
        vision: bool,
        tools: bool,
        reasoning: bool,
    ) -> Self {
        Self {
            context_window,
            max_output_tokens,
            vision,
            tools,
            reasoning,
        }
    }
}

/// Profile used when a model is unknown, the model string is empty, or nothing is configured.
///
/// The values describe a mainstream general-purpose hosted model: 128K of context, up to 8K of
/// output, no image input, tool calling available and no separate reasoning mode.
pub const DEFAULT_CAPABILITIES: ModelCapabilities =
    ModelCapabilities::new(128_000, 8_192, false, true, false);

/// Built-in catalog of `(lowercase model key, capabilities)` pairs.
///
/// Keys are the shortest stable name of a model family (for example `claude-sonnet-4`); dated
/// snapshots such as `claude-sonnet-4-20250514` are resolved through [`lookup`]'s longest-prefix
/// rule instead of being enumerated here.
pub static CATALOG: &[(&str, ModelCapabilities)] = &[
    // ---- OpenAI ----
    (
        "gpt-4o",
        ModelCapabilities::new(128_000, 16_384, true, true, false),
    ),
    (
        "gpt-4o-mini",
        ModelCapabilities::new(128_000, 16_384, true, true, false),
    ),
    (
        "gpt-4.1",
        ModelCapabilities::new(1_047_576, 32_768, true, true, false),
    ),
    (
        "gpt-4.1-mini",
        ModelCapabilities::new(1_047_576, 32_768, true, true, false),
    ),
    (
        "gpt-4.1-nano",
        ModelCapabilities::new(1_047_576, 32_768, true, true, false),
    ),
    (
        "o3",
        ModelCapabilities::new(200_000, 100_000, true, true, true),
    ),
    (
        "o3-mini",
        ModelCapabilities::new(200_000, 100_000, false, true, true),
    ),
    (
        "o4-mini",
        ModelCapabilities::new(200_000, 100_000, true, true, true),
    ),
    // ---- Anthropic ----
    (
        "claude-opus-4",
        ModelCapabilities::new(200_000, 32_000, true, true, true),
    ),
    (
        "claude-sonnet-4",
        ModelCapabilities::new(200_000, 64_000, true, true, true),
    ),
    (
        "claude-3-7-sonnet",
        ModelCapabilities::new(200_000, 64_000, true, true, true),
    ),
    (
        "claude-3-5-sonnet",
        ModelCapabilities::new(200_000, 8_192, true, true, false),
    ),
    (
        "claude-3-5-haiku",
        ModelCapabilities::new(200_000, 8_192, true, true, false),
    ),
    // ---- DeepSeek ----
    (
        "deepseek-chat",
        ModelCapabilities::new(64_000, 8_192, false, true, false),
    ),
    (
        "deepseek-reasoner",
        ModelCapabilities::new(64_000, 8_192, false, false, true),
    ),
    (
        "deepseek-flash",
        ModelCapabilities::new(128_000, 16_384, false, true, true),
    ),
    // ---- Google ----
    (
        "gemini-2.5-pro",
        ModelCapabilities::new(1_048_576, 65_536, true, true, true),
    ),
    (
        "gemini-2.5-flash",
        ModelCapabilities::new(1_048_576, 65_536, true, true, true),
    ),
    (
        "gemini-2.0-flash",
        ModelCapabilities::new(1_048_576, 8_192, true, true, false),
    ),
    // ---- Alibaba Qwen ----
    (
        "qwen-max",
        ModelCapabilities::new(32_768, 8_192, false, true, false),
    ),
    (
        "qwen2.5-coder",
        ModelCapabilities::new(32_768, 8_192, false, true, false),
    ),
    // ---- Moonshot / Zhipu ----
    (
        "kimi-k2",
        ModelCapabilities::new(262_144, 16_384, false, true, false),
    ),
    (
        "glm-4.5",
        ModelCapabilities::new(131_072, 98_304, false, true, true),
    ),
    // ---- Meta / Mistral / xAI ----
    (
        "llama-3.3-70b",
        ModelCapabilities::new(131_072, 8_192, false, true, false),
    ),
    (
        "llama-4-scout",
        ModelCapabilities::new(10_485_760, 8_192, true, true, false),
    ),
    (
        "mistral-large",
        ModelCapabilities::new(131_072, 8_192, false, true, false),
    ),
    (
        "grok-3",
        ModelCapabilities::new(131_072, 8_192, false, true, false),
    ),
    (
        "grok-4",
        ModelCapabilities::new(262_144, 8_192, true, true, true),
    ),
    // ---- ByteDance ----
    (
        "doubao-pro",
        ModelCapabilities::new(32_768, 4_096, false, true, false),
    ),
];

/// Returns the slice of `candidate` after the last `separator`, or the whole input when absent.
fn tail_after(candidate: &str, separator: char) -> &str {
    candidate.rsplit(separator).next().unwrap_or(candidate)
}

/// Case-insensitive [`str::starts_with`] that never assumes ASCII-only input.
fn starts_with_ignore_ascii_case(candidate: &str, prefix: &str) -> bool {
    candidate.len() >= prefix.len()
        && candidate.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Resolves `model` against the built-in [`CATALOG`].
///
/// Resolution order:
///
/// 1. exact match of the trimmed input, ignoring ASCII case (`GPT-4o` → `gpt-4o`);
/// 2. exact match after stripping the provider prefix, i.e. everything up to the last `:` or `/`
///    (`openai:gpt-4o`, `openrouter/anthropic/claude-sonnet-4`);
/// 3. longest catalog key that is a prefix of any of the above
///    (`claude-sonnet-4-20250514` → `claude-sonnet-4`, `gpt-4o-mini-2024-07-18` → `gpt-4o-mini`).
///
/// Returns `None` when nothing matches, so callers can distinguish "unknown model" from "resolved
/// to the default profile".
pub fn lookup(model: &str) -> Option<ModelCapabilities> {
    let candidate = model.trim();
    if candidate.is_empty() {
        return None;
    }
    let views = [
        candidate,
        tail_after(candidate, ':'),
        tail_after(candidate, '/'),
    ];

    for view in views {
        for &(key, capabilities) in CATALOG {
            if key.eq_ignore_ascii_case(view) {
                return Some(capabilities);
            }
        }
    }

    let mut best: Option<ModelCapabilities> = None;
    let mut best_len = 0usize;
    for view in views {
        for &(key, capabilities) in CATALOG {
            if key.len() > best_len && starts_with_ignore_ascii_case(view, key) {
                best_len = key.len();
                best = Some(capabilities);
            }
        }
    }
    best
}

/// Resolves `model` like [`lookup`], falling back to [`DEFAULT_CAPABILITIES`] for unknown models.
pub fn resolve(model: &str) -> ModelCapabilities {
    lookup(model).unwrap_or(DEFAULT_CAPABILITIES)
}

/// Context window for `model`, honouring an explicitly configured value.
///
/// A non-zero `configured` always wins (the user asked for it); `0` means "not configured" and
/// defers to the catalog, then to [`DEFAULT_CAPABILITIES`].
pub fn context_window_or(model: &str, configured: u32) -> u32 {
    if configured > 0 {
        configured
    } else {
        resolve(model).context_window
    }
}

/// Whether `model` accepts image input; unknown models report `false`.
pub fn supports_vision(model: &str) -> bool {
    resolve(model).vision
}

/// Whether `model` exposes an extended reasoning mode; unknown models report `false`.
pub fn supports_reasoning(model: &str) -> bool {
    resolve(model).reasoning
}

/// Public list pricing of one model family, in USD per 1,000,000 tokens.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ModelPricing {
    /// Input (prompt) price in USD per 1M tokens.
    pub input_per_million_usd: f64,
    /// Output (completion) price in USD per 1M tokens.
    pub output_per_million_usd: f64,
}

impl ModelPricing {
    /// Constructs a pricing entry in `const` context.
    pub const fn new(input_per_million_usd: f64, output_per_million_usd: f64) -> Self {
        Self {
            input_per_million_usd,
            output_per_million_usd,
        }
    }
}

/// Approximate public USD/1M-token pricing catalog keyed by canonical lowercase model family.
pub static PRICING_CATALOG: &[(&str, ModelPricing)] = &[
    // OpenAI
    ("gpt-4o", ModelPricing::new(2.50, 10.00)),
    ("gpt-4o-mini", ModelPricing::new(0.15, 0.60)),
    ("gpt-4.1", ModelPricing::new(2.00, 8.00)),
    ("gpt-4.1-mini", ModelPricing::new(0.40, 1.60)),
    ("gpt-4.1-nano", ModelPricing::new(0.10, 0.40)),
    ("o3", ModelPricing::new(2.00, 8.00)),
    ("o3-mini", ModelPricing::new(1.10, 4.40)),
    ("o4-mini", ModelPricing::new(1.10, 4.40)),
    // Anthropic
    ("claude-opus-4", ModelPricing::new(15.00, 75.00)),
    ("claude-sonnet-4", ModelPricing::new(3.00, 15.00)),
    ("claude-3-7-sonnet", ModelPricing::new(3.00, 15.00)),
    ("claude-3-5-sonnet", ModelPricing::new(3.00, 15.00)),
    ("claude-3-5-haiku", ModelPricing::new(0.80, 4.00)),
    // DeepSeek
    ("deepseek-chat", ModelPricing::new(0.27, 1.10)),
    ("deepseek-reasoner", ModelPricing::new(0.55, 2.19)),
    ("deepseek-flash", ModelPricing::new(0.14, 0.28)),
    // Google
    ("gemini-2.5-pro", ModelPricing::new(1.25, 10.00)),
    ("gemini-2.5-flash", ModelPricing::new(0.30, 2.50)),
    ("gemini-2.0-flash", ModelPricing::new(0.10, 0.40)),
    // Qwen / Moonshot / Zhipu / xAI / Mistral
    ("qwen-max", ModelPricing::new(1.60, 6.40)),
    ("qwen2.5-coder", ModelPricing::new(0.20, 0.60)),
    ("kimi-k2", ModelPricing::new(0.60, 2.50)),
    ("glm-4.5", ModelPricing::new(0.60, 2.20)),
    ("mistral-large", ModelPricing::new(2.00, 6.00)),
    ("grok-3", ModelPricing::new(3.00, 15.00)),
    ("grok-4", ModelPricing::new(3.00, 15.00)),
];

/// Looks up approximate pricing for `model` using the same prefix/suffix stripping rules as [`lookup`].
pub fn pricing(model: &str) -> Option<ModelPricing> {
    let candidate = model.trim();
    if candidate.is_empty() {
        return None;
    }
    let views = [
        candidate,
        tail_after(candidate, ':'),
        tail_after(candidate, '/'),
    ];
    for view in views {
        for &(key, price) in PRICING_CATALOG {
            if key.eq_ignore_ascii_case(view) {
                return Some(price);
            }
        }
    }
    let mut best: Option<ModelPricing> = None;
    let mut best_len = 0usize;
    for view in views {
        for &(key, price) in PRICING_CATALOG {
            if key.len() > best_len && starts_with_ignore_ascii_case(view, key) {
                best_len = key.len();
                best = Some(price);
            }
        }
    }
    if best.is_some() {
        return best;
    }
    // Also match well-known model family names embedded after a custom gateway prefix (e.g. `fast-deepseek-flash`).
    let lower = tail_after(candidate, '/').to_ascii_lowercase();
    for &(key, price) in PRICING_CATALOG {
        if key.len() > best_len && lower.contains(key) {
            best_len = key.len();
            best = Some(price);
        }
    }
    best
}

/// Estimates total USD cost for `prompt_tokens` and `completion_tokens` on `model`.
pub fn estimate_cost_usd(model: &str, prompt_tokens: u64, completion_tokens: u64) -> Option<f64> {
    let p = pricing(model)?;
    let input = (prompt_tokens as f64 / 1_000_000.0) * p.input_per_million_usd;
    let output = (completion_tokens as f64 / 1_000_000.0) * p.output_per_million_usd;
    Some(input + output)
}

/// Formats a USD cost compactly for UI badges (`<$0.001`, `$0.0042`, `$1.25`).
pub fn format_cost_usd(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0.00".to_string();
    }
    if usd < 0.0001 {
        return "<$0.0001".to_string();
    }
    if usd < 0.01 {
        return format!("${usd:.4}");
    }
    if usd < 1.0 {
        return format!("${usd:.3}");
    }
    format!("${usd:.2}")
}

#[cfg(test)]
mod pricing_tests {
    use super::*;

    #[test]
    fn pricing_matches_exact_prefixed_and_gateway_models() {
        assert!(pricing("claude-sonnet-4-20250514").is_some());
        assert!(pricing("openrouter/openai/gpt-4o-mini").is_some());
        assert!(pricing("group/fast-deepseek-flash").is_some());
        assert!(pricing("totally-unknown-custom-model-xyz").is_none());
    }

    #[test]
    fn estimate_and_format_cost_usd() {
        let usd = estimate_cost_usd("claude-sonnet-4", 1_000_000, 1_000_000).unwrap();
        assert!((usd - 18.0).abs() < 1e-6);
        assert_eq!(format_cost_usd(usd), "$18.00");
        assert_eq!(format_cost_usd(0.00001), "<$0.0001");
        assert_eq!(format_cost_usd(0.0042), "$0.0042");
        assert_eq!(format_cost_usd(0.125), "$0.125");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Models the catalog must know about, keeping coverage anchored to the product requirement.
    const REQUIRED_MODELS: &[&str] = &[
        "gpt-4o",
        "gpt-4o-mini",
        "gpt-4.1",
        "gpt-4.1-mini",
        "o3",
        "o4-mini",
        "claude-opus-4",
        "claude-sonnet-4",
        "claude-3-7-sonnet",
        "claude-3-5-sonnet",
        "claude-3-5-haiku",
        "deepseek-chat",
        "deepseek-reasoner",
        "gemini-2.5-pro",
        "gemini-2.5-flash",
        "gemini-2.0-flash",
        "qwen-max",
        "qwen2.5-coder",
        "kimi-k2",
        "glm-4.5",
        "llama-3.3-70b",
        "llama-4-scout",
        "mistral-large",
        "grok-3",
        "grok-4",
        "doubao-pro",
    ];

    /// Multimodal families that must report `vision: true`.
    const VISION_MODELS: &[&str] = &["gpt-4o", "gpt-4o-mini", "gpt-4.1", "gpt-4.1-mini"];

    #[test]
    fn exact_match_resolves_known_model() {
        let capabilities = lookup("gpt-4o").expect("gpt-4o should be in the catalog");
        assert_eq!(capabilities.context_window, 128_000);
        assert_eq!(capabilities.max_output_tokens, 16_384);
        assert!(capabilities.vision);
        assert!(capabilities.tools);
        assert!(!capabilities.reasoning);
        assert_eq!(
            lookup("deepseek-reasoner").map(|caps| caps.reasoning),
            Some(true)
        );
        assert_eq!(
            lookup("openai-gpt-4o"),
            None,
            "a dashed vendor prefix is not a match"
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        assert_eq!(lookup("GPT-4O"), lookup("gpt-4o"));
        assert_eq!(lookup("Claude-Sonnet-4"), lookup("claude-sonnet-4"));
        assert_eq!(
            lookup("GEMINI-2.5-PRO-EXP"),
            lookup("gemini-2.5-pro"),
            "prefix matching must ignore case as well"
        );
        assert_eq!(lookup("  gpt-4.1  "), lookup("gpt-4.1"), "input is trimmed");
    }

    #[test]
    fn strips_slash_provider_prefix() {
        assert_eq!(
            lookup("openrouter/anthropic/claude-sonnet-4"),
            lookup("claude-sonnet-4")
        );
        assert_eq!(
            lookup("openrouter/openai/gpt-4.1-mini"),
            lookup("gpt-4.1-mini")
        );
        assert_eq!(lookup("meta-llama/llama-3.3-70b"), lookup("llama-3.3-70b"));
    }

    #[test]
    fn strips_colon_provider_prefix() {
        assert_eq!(lookup("openai:gpt-4o"), lookup("gpt-4o"));
        assert_eq!(lookup("ollama:qwen2.5-coder"), lookup("qwen2.5-coder"));
        assert_eq!(
            lookup("anthropic/claude-sonnet-4:free"),
            lookup("claude-sonnet-4"),
            "trailing variant suffixes must still resolve"
        );
    }

    #[test]
    fn longest_prefix_beats_shorter_prefix() {
        // `o3` and `o3-mini` are a genuine prefix pair with different capabilities, so
        // this actually distinguishes "longest key wins" from "shortest key wins".
        let mini = lookup("o3-mini").expect("o3-mini should be in the catalog");
        let base = lookup("o3").expect("o3 should be in the catalog");
        assert_ne!(
            mini, base,
            "the two entries must differ for this test to mean anything"
        );
        assert_eq!(
            lookup("o3-mini-2025-01-31"),
            Some(mini),
            "a dated snapshot must resolve to the more specific `o3-mini` key, not `o3`"
        );
        assert_eq!(
            lookup("claude-sonnet-4-20250514"),
            lookup("claude-sonnet-4")
        );
        assert_eq!(
            lookup("claude-3-5-haiku-20241022"),
            lookup("claude-3-5-haiku"),
            "the haiku key must beat every shorter claude-3-5 key"
        );
        assert_eq!(lookup("o3-mini-2025-01-31"), lookup("o3-mini"));
        assert_eq!(
            lookup("gpt-4.1-nano"),
            Some(ModelCapabilities::new(1_047_576, 32_768, true, true, false))
        );
    }

    #[test]
    fn unknown_models_fall_back_to_default() {
        assert_eq!(lookup("totally-made-up-model"), None);
        assert_eq!(lookup(""), None);
        assert_eq!(lookup("   "), None);
        assert_eq!(resolve("totally-made-up-model"), DEFAULT_CAPABILITIES);
        assert_eq!(
            resolve("totally-made-up-model"),
            ModelCapabilities::new(128_000, 8_192, false, true, false)
        );
        assert!(!supports_vision("totally-made-up-model"));
        assert!(!supports_reasoning("totally-made-up-model"));
    }

    #[test]
    fn configured_context_window_overrides_catalog() {
        let catalog_value = lookup("gpt-4o").expect("gpt-4o should be in the catalog");
        assert_eq!(
            context_window_or("gpt-4o", 4_096),
            4_096,
            "explicit configuration wins over the catalog"
        );
        assert_eq!(context_window_or("gpt-4o", 0), catalog_value.context_window);
        assert_eq!(
            context_window_or("totally-made-up-model", 0),
            DEFAULT_CAPABILITIES.context_window
        );
        assert_eq!(context_window_or("totally-made-up-model", 32_000), 32_000);
    }

    #[test]
    fn capability_helpers_expose_catalog_bits() {
        assert!(supports_vision("claude-3-5-sonnet-20241022"));
        assert!(!supports_vision("deepseek-chat"));
        assert!(supports_reasoning("deepseek-reasoner"));
        assert!(supports_reasoning("o4-mini"));
        assert!(!supports_reasoning("gpt-4o"));
    }

    #[test]
    fn catalog_entries_are_self_consistent() {
        assert!(
            CATALOG.len() >= 26,
            "catalog must cover at least 26 models, has {}",
            CATALOG.len()
        );
        for &(key, capabilities) in CATALOG {
            assert!(!key.is_empty(), "catalog keys must not be empty");
            assert_eq!(
                key,
                key.to_ascii_lowercase().as_str(),
                "catalog key {key} must be lowercase"
            );
            assert!(
                capabilities.context_window >= 1_024,
                "{key} has an implausible context window {}",
                capabilities.context_window
            );
            assert!(
                capabilities.max_output_tokens >= 1_024,
                "{key} has an implausible max output {}",
                capabilities.max_output_tokens
            );
            assert!(
                capabilities.context_window >= capabilities.max_output_tokens,
                "{key} context window {} is smaller than its max output {}",
                capabilities.context_window,
                capabilities.max_output_tokens
            );
        }
        // A compile-time assertion: clippy rejects `assert!` on constants, and this is
        // genuinely a build-time invariant rather than a runtime check.
        const _: () = assert!(
            DEFAULT_CAPABILITIES.context_window >= DEFAULT_CAPABILITIES.max_output_tokens
                && DEFAULT_CAPABILITIES.context_window >= 1_024,
            "default profile must be plausible"
        );
    }

    #[test]
    fn catalog_has_no_duplicate_keys() {
        for (index, &(key, _)) in CATALOG.iter().enumerate() {
            for &(other_key, _) in CATALOG.iter().skip(index + 1) {
                assert_ne!(key, other_key, "duplicate catalog key {key}");
                assert_ne!(
                    key.to_ascii_lowercase(),
                    other_key.to_ascii_lowercase(),
                    "duplicate catalog key after lowercasing {key}"
                );
            }
        }
    }

    #[test]
    fn catalog_covers_every_required_model() {
        for &model in REQUIRED_MODELS {
            assert!(lookup(model).is_some(), "{model} must be in the catalog");
        }
        for &model in VISION_MODELS {
            assert!(supports_vision(model), "{model} is multimodal");
        }
    }
}
