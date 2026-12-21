//! Cache-safe block decompression ported from `billion-context/kernel/src/decompress.ts`.
//!
//! Decompression returns the restored block content inside the `decompress` tool result
//! WITHOUT mutating the cached conversation prefix, and marks `block.restored_inline = true`
//! so a subsequent `compress` over that block can refold it in place.

use std::collections::BTreeSet;

use super::prune::SUMMARY_HEADER;
use super::types::{CompressionBlock, CompressionState, CoreContentType, CoreMessage};

/// Parses `"b5"`, `"B05"`, or `"5"` into canonical `"b5"`.
pub fn parse_block_id_arg(arg: &str) -> Option<String> {
    let normalized = arg.trim().to_ascii_lowercase();
    let digits = normalized.strip_prefix('b').unwrap_or(&normalized);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = digits.parse::<u64>().ok()?;
    if num >= 1 {
        Some(format!("b{num}"))
    } else {
        None
    }
}

/// Result of collecting a block's content for `decompress`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedBlockContent {
    /// Formatted readable content string.
    pub text: String,
    /// Number of rendered items (child summaries + direct messages, or total original messages).
    pub count: usize,
}

/// Collects a block's content without mutating the wire prefix.
///
/// - `full = false` (default): one tier up. Immediate child blocks are rendered via their
///   summaries; direct messages not owned by any child are rendered verbatim.
/// - `full = true`: recurses all the way down to every original message in `effective_message_ids`.
pub fn collect_block_content(
    state: &CompressionState,
    block: &CompressionBlock,
    live_messages: &[CoreMessage],
    full: bool,
) -> CollectedBlockContent {
    let target_ids: BTreeSet<&str> = block
        .effective_message_ids
        .iter()
        .map(String::as_str)
        .collect();

    if full {
        let mut parts = Vec::new();
        for raw_id in &block.effective_message_ids {
            if let Some(msg) = live_messages.iter().find(|m| m.id == *raw_id) {
                parts.push(format_live_message(msg));
            } else if let Some(archived) = state.archived_messages.get(raw_id) {
                parts.push(format_archived_message(archived));
            }
        }
        let count = parts.len();
        return CollectedBlockContent {
            text: parts.join("\n\n"),
            count,
        };
    }

    // One tier up: show direct child block summaries + direct messages.
    let mut nested_covered: BTreeSet<&str> = BTreeSet::new();
    let mut parts = Vec::new();
    let mut child_count = 0usize;

    for child_id in &block.direct_block_ids {
        if let Some(child) = state.block_by_id(child_id) {
            child_count += 1;
            let label = match &child.topic {
                Some(topic) if !topic.trim().is_empty() => format!("{}: {}", child.block_id, topic),
                _ => child.block_id.clone(),
            };
            parts.push(format!("{SUMMARY_HEADER} — {label}\n{}", child.summary));
            for id in &child.effective_message_ids {
                nested_covered.insert(id.as_str());
            }
        }
    }

    let mut direct_count = 0usize;
    for raw_id in &block.effective_message_ids {
        if !target_ids.contains(raw_id.as_str()) || nested_covered.contains(raw_id.as_str()) {
            continue;
        }
        if let Some(msg) = live_messages.iter().find(|m| m.id == *raw_id) {
            parts.push(format_live_message(msg));
            direct_count += 1;
        } else if let Some(archived) = state.archived_messages.get(raw_id) {
            parts.push(format_archived_message(archived));
            direct_count += 1;
        }
    }

    let count = child_count + direct_count;
    CollectedBlockContent {
        text: parts.join("\n\n"),
        count,
    }
}

/// Executes `decompress` for `block_id_arg`, marking the block `restored_inline = true`
/// so a later `compress` can refold it in place without breaking prefix cache.
pub fn execute_decompress(
    state: &mut CompressionState,
    live_messages: &[CoreMessage],
    block_id_arg: &str,
    full: bool,
) -> (bool, String) {
    let Some(block_id) = parse_block_id_arg(block_id_arg) else {
        return (
            false,
            format!("Invalid blockId \"{block_id_arg}\". Expected a block ID like \"b1\"."),
        );
    };
    let Some(block) = state.block_by_id(&block_id).cloned() else {
        return (
            false,
            format!(
                "Block \"{block_id}\" does not exist in this session. Run `acp_status` to list blocks."
            ),
        );
    };

    let collected = collect_block_content(state, &block, live_messages, full);
    if let Some(slot) = state.blocks.iter_mut().find(|b| b.block_id == block_id) {
        slot.restored_inline = true;
    }

    if collected.count == 0 {
        return (
            true,
            format!(
                "Block {} [T{}] has no stored original messages available. Stored summary:\n\n{}",
                block.block_id,
                block.tier.as_u8(),
                block.summary
            ),
        );
    }

    let mode = if full {
        "full original messages"
    } else {
        "one tier up"
    };
    let topic = block
        .topic
        .as_deref()
        .map(|t| format!(" — {t}"))
        .unwrap_or_default();
    (
        true,
        format!(
            "Decompressed {} [T{}]{topic} ({mode}, {} items):\n\n{}",
            block.block_id,
            block.tier.as_u8(),
            collected.count,
            collected.text
        ),
    )
}

fn format_live_message(msg: &CoreMessage) -> String {
    if msg.content_type != CoreContentType::Text
        && let Some(tool) = &msg.tool_name
    {
        return format!("[{} • {tool}]\n{}", msg.role.as_str(), msg.text);
    }
    format!("[{}]\n{}", msg.role.as_str(), msg.text)
}

fn format_archived_message(msg: &super::types::ArchivedMessage) -> String {
    if msg.content_type != CoreContentType::Text
        && let Some(tool) = &msg.tool_name
    {
        return format!("[{} • {tool}]\n{}", msg.role.as_str(), msg.text);
    }
    format!("[{}]\n{}", msg.role.as_str(), msg.text)
}
