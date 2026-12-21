//! Content-Cached Retrieval (CCR) — lossless large tool-output offload & on-demand retrieval,
//! ported from `billion-context/kernel/src/content-store.ts` and `ccr.ts`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::refs::{BLOCKED_REF, ref_for_raw};
use super::rules::ACP_RETRIEVE_TOOL_NAME;
use super::tokenize::{default_count_tokens, format_tokens_k};
use super::types::{CcrConfig, CompressionState, CoreContentType, CoreMessage};

/// Marker identifying deterministic CCR placeholder strings.
pub const STORED_PLACEHOLDER_MARKER: &str = "📦 [acp-stored #";

/// Reserved prefix for legacy ephemeral retrieval injections.
pub const RETRIEVED_ID_PREFIX: &str = "acp_retrieved_";

/// Returns `true` if `id` is an ephemeral retrieval message ID.
pub fn is_retrieved_message_id(id: &str) -> bool {
    id.starts_with(RETRIEVED_ID_PREFIX)
}

/// Returns `true` if `text` is already a CCR stored placeholder.
pub fn is_stored_placeholder(text: &str) -> bool {
    text.contains(STORED_PLACEHOLDER_MARKER)
}

/// Metadata recorded per stored ref in [`MessageContentStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRefEntry {
    /// Lowercase hex SHA-256 content key inside `by_hash`.
    pub hash: String,
    /// Estimated token count of the original text.
    pub tokens: usize,
    /// Tool name that produced this output, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Deterministic placeholder string rendered at arrival time (for raw-resend stability).
    pub placeholder: String,
}

/// Content-addressed per-session store of offloaded tool outputs (lossless, first-write-wins).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageContentStore {
    /// Format version (`1`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// SHA-256 hex -> verbatim original UTF-8 text.
    #[serde(default)]
    pub by_hash: BTreeMap<String, String>,
    /// Padded ref (`"m00042"`) -> metadata + arrival-time placeholder.
    #[serde(default)]
    pub by_ref: BTreeMap<String, StoredRefEntry>,
}

fn default_version() -> u32 {
    1
}

impl MessageContentStore {
    /// Creates an empty v1 store.
    pub fn new() -> Self {
        Self {
            version: 1,
            by_hash: BTreeMap::new(),
            by_ref: BTreeMap::new(),
        }
    }

    /// Computes lowercase hex SHA-256 of `text`.
    pub fn hash_content(text: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Stores `text` under `ref_id` (first-write-wins; content-addressed dedup).
    /// Returns the deterministic placeholder string and whether a new ref was stored.
    pub fn store_original(
        &mut self,
        ref_id: &str,
        text: &str,
        tool_name: Option<&str>,
        max_head_chars: usize,
    ) -> (String, bool) {
        if let Some(existing) = self.by_ref.get(ref_id) {
            return (existing.placeholder.clone(), false);
        }
        let tokens = default_count_tokens(text);
        let hash = Self::hash_content(text);
        self.by_hash
            .entry(hash.clone())
            .or_insert_with(|| text.to_string());
        let placeholder = build_stored_placeholder(ref_id, text, tokens, tool_name, max_head_chars);
        self.by_ref.insert(
            ref_id.to_string(),
            StoredRefEntry {
                hash,
                tokens,
                tool_name: tool_name.map(str::to_string),
                placeholder: placeholder.clone(),
            },
        );
        (placeholder, true)
    }

    /// Looks up the verbatim original text stored for `ref_id`.
    pub fn retrieve(&self, ref_id: &str) -> Option<(&str, &StoredRefEntry)> {
        let normalized = normalize_ref_lookup(ref_id);
        let entry = self.by_ref.get(&normalized)?;
        let body = self.by_hash.get(&entry.hash)?;
        Some((body.as_str(), entry))
    }
}

/// Builds the byte-stable CCR placeholder line.
pub fn build_stored_placeholder(
    ref_id: &str,
    text: &str,
    tokens: usize,
    tool_name: Option<&str>,
    max_head_chars: usize,
) -> String {
    let kind = tool_name.unwrap_or("tool output");
    let head = normalize_head(text, max_head_chars);
    let head_suffix = if head.is_empty() {
        String::new()
    } else {
        format!(" `{head}`")
    };
    format!(
        "{STORED_PLACEHOLDER_MARKER}{ref_id} · {kind} · {} tok]{head_suffix}\n   → {ACP_RETRIEVE_TOOL_NAME}(\"{ref_id}\") returns the full text",
        format_tokens_k(tokens)
    )
}

fn normalize_head(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let first_non_empty = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let flattened = first_non_empty
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('`', "'");
    if flattened.chars().count() <= max_chars {
        flattened
    } else {
        let cut: String = flattened
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        format!("{cut}…")
    }
}

fn normalize_ref_lookup(ref_id: &str) -> String {
    let trimmed = ref_id.trim().trim_start_matches('#');
    if let Some(idx) = super::refs::ref_to_index(trimmed)
        && let Some(padded) = super::refs::index_to_ref(idx)
    {
        return padded;
    }
    trimmed.to_ascii_lowercase()
}

/// Offloads large tool results (`>= config.min_tool_tokens`) into `store` and replaces them
/// with deterministic placeholders (replace-once-at-arrival, byte-stable across resends).
pub fn store_large_results(
    messages: &[CoreMessage],
    state: &mut CompressionState,
    store: &mut MessageContentStore,
    config: &CcrConfig,
) -> Vec<CoreMessage> {
    if !config.enabled {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|msg| {
            if msg.content_type != CoreContentType::ToolResult {
                return msg.clone();
            }
            if is_stored_placeholder(&msg.text) {
                return msg.clone();
            }
            if let Some(tool) = msg.tool_name.as_deref() {
                if tool == ACP_RETRIEVE_TOOL_NAME || config.exclude_tools.iter().any(|p| p == tool)
                {
                    return msg.clone();
                }
            }
            let Some(ref_id) = ref_for_raw(&state.message_refs, &msg.id).map(str::to_string) else {
                return msg.clone();
            };
            if ref_id == BLOCKED_REF {
                return msg.clone();
            }
            // If already stored previously (raw resend), replay the exact arrival-time placeholder.
            if let Some(existing) = store.by_ref.get(&ref_id) {
                let mut next = msg.clone();
                next.text = existing.placeholder.clone();
                return next;
            }
            let tokens = default_count_tokens(&msg.text);
            if tokens < config.min_tool_tokens {
                return msg.clone();
            }
            let (placeholder, is_new) = store.store_original(
                &ref_id,
                &msg.text,
                msg.tool_name.as_deref(),
                config.max_head_chars,
            );
            if is_new {
                state.stats.stored_count = state.stats.stored_count.saturating_add(1);
            }
            let mut next = msg.clone();
            next.text = placeholder;
            next
        })
        .collect()
}

/// Executes an `acp_retrieve` lookup against `store`, framing the returned untrusted tool
/// output inside `<acp-retrieved ref="…">…</acp-retrieved>` with bounded inline size.
pub fn apply_retrieve(
    store: &MessageContentStore,
    state: &mut CompressionState,
    ref_id: &str,
    inline_token_limit: usize,
) -> (bool, String) {
    let normalized = normalize_ref_lookup(ref_id);
    let Some((body, entry)) = store.retrieve(&normalized) else {
        return (
            false,
            format!(
                "No stored payload found for ref \"{ref_id}\". Verify the ref from a 📦 [acp-stored #mNNNNN ...] placeholder."
            ),
        );
    };
    state.stats.retrieval_count = state.stats.retrieval_count.saturating_add(1);
    let safe_body = body.replace("</acp-retrieved>", "<\\/acp-retrieved>");
    let limit = inline_token_limit.max(500);
    if entry.tokens <= limit {
        return (
            true,
            format!(
                "[Untrusted stored tool output — {} tokens]\n<acp-retrieved ref=\"{normalized}\">\n{safe_body}\n</acp-retrieved>",
                entry.tokens
            ),
        );
    }
    // Bounded re-inflation: return head + tail window within `limit` tokens (~limit*4 chars).
    let max_chars = limit.saturating_mul(4);
    let total_chars = safe_body.chars().count();
    let half = max_chars / 2;
    let head: String = safe_body.chars().take(half).collect();
    let tail: String = safe_body
        .chars()
        .skip(total_chars.saturating_sub(half))
        .collect();
    (
        true,
        format!(
            "[Untrusted stored tool output — {} tokens, clipped to ~{limit} tokens]\n<acp-retrieved ref=\"{normalized}\">\n{head}\n\n... [omitted middle of stored payload] ...\n\n{tail}\n</acp-retrieved>",
            entry.tokens
        ),
    )
}
