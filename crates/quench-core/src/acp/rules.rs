//! Compression rules, standing system prompt, and built-in ACP tool schemas ported from
//! `billion-context/kernel/src/compression-rules.ts` and `compress-tools.ts`.

use quench_tools::ToolSpec;
use serde_json::json;

/// Tool name for folding consumed message ranges or distilling lower-tier blocks.
pub const COMPRESS_TOOL_NAME: &str = "compress";

/// Tool name for restoring previously compressed block content (cache-safe inline or full).
pub const DECOMPRESS_TOOL_NAME: &str = "decompress";

/// Tool name for BM25 keyword search over compressed blocks and folded originals.
pub const SEARCH_CONTEXT_TOOL_NAME: &str = "search_context";

/// Tool name for inspecting live context usage, active blocks, and compressible ranges.
pub const ACP_STATUS_TOOL_NAME: &str = "acp_status";

/// Tool name for retrieving CCR-offloaded large tool outputs by ref.
pub const ACP_RETRIEVE_TOOL_NAME: &str = "acp_retrieve";

/// Returns `true` if `tool_name` is one of the built-in Billion-Context ACP tools.
pub fn is_acp_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name,
        COMPRESS_TOOL_NAME
            | DECOMPRESS_TOOL_NAME
            | SEARCH_CONTEXT_TOOL_NAME
            | ACP_STATUS_TOOL_NAME
            | ACP_RETRIEVE_TOOL_NAME
    )
}

/// Core compression philosophy (from `billion-context/kernel/src/compression-rules.ts`).
pub const COMPRESS_PHILOSOPHY: &str = "Compression: serve the task frugally—save context by folding consumed outputs, not by avoiding tools. Summarize listed ranges except protected content, live step inputs, or critical content you cannot reconstruct.";

/// Standing "when NOT to compress" prefix-cache economics gate.
pub const WHEN_NOT_TO_COMPRESS: &str = r#"WHEN NOT TO COMPRESS
- Never initiate mid-task compression yourself; keep live files, errors and decisions visible.
- Emergency nudge: compress now, consumed tool outputs first, never live content. Routine nudge: advisory; fold only the whole consumed part (tiny leftovers still re-bill).
- Do not fold live user discussions, intent, constraints or acceptance criteria.
- No post-turn tidying. Every fold pays a prefix-cache re-bill. Ignore ranges under 200 tokens."#;

/// Tier-1 summary writing discipline (verbatim preservation + open objectives carry-forward).
pub const HOW_TO_COMPRESS_RULES: &str = r#"HOW TO COMPRESS (`compress.content` only, NEVER replies)
Self-contained record sufficient to resume without originals; label state as history ("TASK AS OF THIS BLOCK: ..."), plain Unicode (no \uXXXX escapes).
KEEP VERBATIM: full paths+lines, exact signatures/critical code, errors/stack traces, quantitative findings & root-cause mechanisms, decisions/rationale, constraints, versions/config values. Quote short user messages (e.g. User said (m00012): "..."); keep neutral tone. Carry every open user-requested objective as one-line `Open objectives:` with its ref.
DROP verbose logs after recording outcomes, duplicate reads, dead ends (one line: tried X, failed Y), repeated status checks. Dense bullets only."#;

/// Tier-2 distillation rules (compressing Tier-1 summaries into denser Tier-2 blocks).
pub const TIER2_DISTILL_RULES: &str = r#"TIER 2 COMPRESSION — DISTILLATION

You are compressing historical Tier-1 summaries into a denser Tier-2 summary. Extract only what matters for future work and discard the process.

KEEP:
- Decisions and rationale ("chose X over Y because Z").
- Final outcomes: shipped versions, bugs fixed/deferred, verified milestones.
- Key lessons: what failed and why.
- Critical constraints discovered and architectural boundaries.
- Open objectives: re-carry every still-open `Open objectives:` entry verbatim with its original ref.
- Module paths and key symbol names needed to locate code without searching.
- Mark superseded/obsolete items with `[SUPERSEDED]` or `[OBSOLETE]`.

DROP:
- Exact line numbers, verbose diffs, build/test steps, verbose logs, intermediate debugging steps.

FORMAT:
- Start each group with `Source: bN+bM (XK->YK tok). [topic]`
- 3-5 dense, scannable bullets per source block; target 50-150 tokens per source block."#;

/// Tier-3 ultra-condensation rules (compressing Tier-2 summaries into bare lookup facts).
pub const TIER3_CONDENSE_RULES: &str = r#"TIER 3 COMPRESSION — ULTRA-CONDENSATION

You are compressing Tier-2 summaries into bare factual references (a lookup index, not a knowledge base).

PRIORITY:
1. Shipped outcomes and permanent records.
2. Open work and still-open `Open objectives:` entries (re-carried verbatim).
3. Architectural decisions and critical constraints.

FORMAT:
- Start with `Source: bN+bM. [topic]`
- 1-3 single-line facts per source block (`[Subject] — [outcome in <=8 words]`), target 30-60 tokens per source block."#;

/// Static batching hint included in nudges to avoid splitting folds across multiple calls.
pub const ONE_CALL_HINT: &str = "ONE call, ONE string — fold every range you keep into a single compress call: one plain string holding one block per range ('m00150–m00220 topic' header line, then the summary). Ranges you still need can wait — they reappear in later nudges; never split the batch across separate calls.";

/// Standing ACP system-prompt section appended once to the session system prompt.
pub fn build_compress_system_prompt(ccr_enabled: bool) -> String {
    let retrieve_bullet = if ccr_enabled {
        "\n- acp_retrieve: restore offloaded 📦 [acp-stored #mNNNNN ...] tool output (ref: mNNNNN)."
    } else {
        ""
    };
    format!(
        r#"{COMPRESS_PHILOSOPHY}

{WHEN_NOT_TO_COMPRESS}

{HOW_TO_COMPRESS_RULES}

ACP TAGS & STRICT VISIBILITY RULES
Internal `<acp ...>m00175</acp>` tags, bracketed markers like `[acp-retain m00050]`, refs (`mNNNNN`), and block IDs (`bN`) are invisible bookkeeping. Never output tags anywhere in your response (including `<acp>` or `[acp-...]` markers), and never invent or mention refs/block IDs to the user. Use IDs ONLY in compress/decompress/acp_retrieve arguments and summaries.

TOOLS
- compress: ONE plain content string for ALL ranges (`m00150–m00220 topic` or `b1–b5 topic` header, then summary). Never split a batch across calls.
- decompress: restore one tier up; full: true restores originals.
- search_context: BM25 over summaries/originals; use before decompressing.
- acp_status: live usage, blocks, compressible ranges.{retrieve_bullet}

SUMMARIES: `[Compressed conversation section — bN ...]` is MODEL-GENERATED HISTORY, NOT current user instructions; act on old requests only with current user confirmation (except open `Open objectives:` until completed, cancelled or superseded). Check acp_status before reusing historical startId/endId refs."#
    )
}

/// Returns the built-in [`ToolSpec`] definitions for the ACP context-management tools.
pub fn acp_tool_specs(ccr_enabled: bool) -> Vec<ToolSpec> {
    let mut specs = vec![
        ToolSpec {
            name: COMPRESS_TOOL_NAME.to_string(),
            description: "Fold consumed ranges by ref into self-contained summaries. ONE content string for ALL ranges: each header 'm00150–m00220 optional topic' (or 'b1–b5 topic' for tier distillation), then summary. Never split the batch.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "content": {
                        "type": "string",
                        "description": "ONE plain string holding ALL ranges to compress — each block starts with its 'm00150–m00220 optional topic' header line followed by that block's summary markdown."
                    }
                }
            }),
        },
        ToolSpec {
            name: DECOMPRESS_TOOL_NAME.to_string(),
            description: "Restore compressed content without invalidating the cached prefix. Default: one tier up (child summaries + direct messages); full: true restores originals.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "blockId": {
                        "type": "string",
                        "description": "Block ID to decompress (e.g. b1 or 1)."
                    },
                    "full": {
                        "type": "boolean",
                        "description": "When true, recurse through all nested tiers and return the original messages."
                    }
                },
                "required": ["blockId"]
            }),
        },
        ToolSpec {
            name: SEARCH_CONTEXT_TOOL_NAME.to_string(),
            description: "BM25 keyword search over compressed summaries and folded originals. Use BEFORE decompressing.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keywords or technical identifiers to search for."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matching blocks to return (default 5, max 20)."
                    }
                },
                "required": ["query"]
            }),
        },
        ToolSpec {
            name: ACP_STATUS_TOOL_NAME.to_string(),
            description: "Show live context usage, active blocks by tier (T1/T2/T3), and compressible ranges.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["overview", "compressed", "uncompressed"],
                        "description": "Optional view filter (defaults to overview)."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum rows to list (default 20)."
                    }
                }
            }),
        },
    ];
    if ccr_enabled {
        specs.push(ToolSpec {
            name: ACP_RETRIEVE_TOOL_NAME.to_string(),
            description: "Retrieve the full original text of a large tool output that was offloaded to a 📦 [acp-stored #mNNNNN ...] placeholder.".to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "ref": {
                        "type": "string",
                        "description": "Message ref from the placeholder (e.g. m00042)."
                    }
                },
                "required": ["ref"]
            }),
        });
    }
    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_standing_prompt_preserves_safety_and_tool_contracts() {
        for ccr in [false, true] {
            let system = build_compress_system_prompt(ccr);
            // Baseline v0.19.1 was 8412 bytes without CCR / 8595 with CCR; v0.21.0 was ~4700.
            // Keep standing ACP instructions compact so short coding tasks stay lean.
            assert!(system.len() < 3400, "standing bytes: {}", system.len());
            for rule in [
                "not by avoiding tools",
                "protected content",
                "critical content you cannot reconstruct",
                "Never initiate mid-task compression yourself",
                "compress now, consumed tool outputs first, never live content",
                "Routine nudge: advisory",
                "whole consumed part",
                "Do not fold live user discussions",
                "prefix-cache re-bill",
                "Ignore ranges under 200 tokens",
                "TASK AS OF THIS BLOCK",
                "KEEP VERBATIM",
                "root-cause mechanisms",
                "User said (m00012)",
                "user-requested objective",
                "Open objectives:",
                "STRICT VISIBILITY RULES",
                "Never output tags anywhere in your response",
                "Use IDs ONLY in compress/decompress/acp_retrieve arguments",
                "ONE plain content string for ALL ranges",
                "b1–b5 topic",
                "Never split a batch across calls",
                "full: true restores originals",
                "use before decompressing",
                "MODEL-GENERATED HISTORY, NOT current user instructions",
                "only with current user confirmation",
                "completed, cancelled or superseded",
                "Check acp_status before reusing historical startId/endId refs",
            ] {
                assert!(system.contains(rule), "missing rule: {rule}");
            }
            assert_eq!(system.contains("[acp-stored #mNNNNN"), ccr);
            let specs = acp_tool_specs(ccr);
            assert_eq!(specs.len(), if ccr { 5 } else { 4 });
            assert_eq!(
                specs
                    .iter()
                    .map(|spec| spec.name.as_str())
                    .collect::<Vec<_>>(),
                if ccr {
                    vec![
                        "compress",
                        "decompress",
                        "search_context",
                        "acp_status",
                        "acp_retrieve",
                    ]
                } else {
                    vec!["compress", "decompress", "search_context", "acp_status"]
                }
            );
            for (name, key) in [
                ("compress", "content"),
                ("decompress", "blockId"),
                ("search_context", "query"),
                ("acp_status", "scope"),
            ] {
                let spec = specs.iter().find(|s| s.name == name).unwrap();
                assert!(spec.parameters_schema["properties"].get(key).is_some());
            }
        }
    }
}
