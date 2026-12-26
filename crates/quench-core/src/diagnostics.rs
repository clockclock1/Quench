//! Privacy-safe structured diagnostic traces for tool calls, loop-guard actions,
//! and pre-flight / post-response context budget checks.
//!
//! No raw prompt text, file contents, absolute paths, command output, or API keys
//! are ever stored or logged by this module — only truncated hashes, tool names,
//! numeric counters, and stable classification labels.

use sha2::{Digest, Sha256};

/// Returns the first 12 lowercase hex characters of SHA-256(`input`).
pub fn short_sha256(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..6])
}

/// Privacy-safe per-tool trace entry emitted on `tracing` target `quench::trace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolTraceEvent {
    /// Active turn identifier.
    pub turn_id: u64,
    /// Zero-based step index inside the turn.
    pub step: usize,
    /// Advertised tool name.
    pub tool_name: String,
    /// Short SHA-256 of canonicalized arguments (never raw args).
    pub args_hash: String,
    /// Optional short SHA-256 of the target path argument (never raw path).
    pub path_hash: Option<String>,
    /// Outcome status (`"ok"` or `"error"`).
    pub status: &'static str,
    /// Elapsed wall time in milliseconds.
    pub duration_ms: u64,
    /// Optional process exit code reported by `run_command`.
    pub exit_code: Option<i64>,
    /// Whether a file-writing tool actually changed bytes on disk.
    pub content_changed: Option<bool>,
    /// Optional prefix of the post-write SHA-256 digest.
    pub after_sha_prefix: Option<String>,
    /// Short SHA-256 of the normalized tool output (volatile noise stripped).
    pub output_fingerprint: String,
    /// Current loop-guard action (`"none"`, `"hint"`, `"strategy_pivot"`, `"severe_stall"`, `"stop"`).
    pub loop_guard_action: &'static str,
    /// Optional short reason label when the loop guard acted or reset.
    pub loop_guard_reason: &'static str,
    /// Objective write epoch after evaluating this call.
    pub write_epoch: u64,
}

impl ToolTraceEvent {
    /// Emits this event to the `quench::trace` structured log target.
    pub fn emit(&self) {
        tracing::info!(
            target: "quench::trace",
            kind = "tool",
            turn_id = self.turn_id,
            step = self.step,
            tool = %self.tool_name,
            args_hash = %self.args_hash,
            path_hash = self.path_hash.as_deref().unwrap_or(""),
            status = self.status,
            duration_ms = self.duration_ms,
            exit_code = self.exit_code,
            content_changed = self.content_changed,
            after_sha = self.after_sha_prefix.as_deref().unwrap_or(""),
            output_fp = %self.output_fingerprint,
            loop_action = self.loop_guard_action,
            loop_reason = self.loop_guard_reason,
            write_epoch = self.write_epoch,
            "tool trace"
        );
    }
}

/// Privacy-safe pre-flight / post-response context budget trace entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetTraceEvent {
    /// Active turn identifier.
    pub turn_id: u64,
    /// Zero-based step index inside the turn.
    pub step: usize,
    /// Pre-flight estimated message tokens.
    pub estimated_messages: u64,
    /// Pre-flight estimated tool JSON schema tokens.
    pub estimated_tool_schemas: u64,
    /// Safety margin tokens added for provider framing/skew.
    pub estimated_overhead: u64,
    /// Total projected input tokens (including overhead margin).
    pub estimated_input: u64,
    /// Reserved output tokens.
    pub reserved_output: u64,
    /// Configured model context window.
    pub context_window: u32,
    /// Provider-reported `prompt_tokens`, when available.
    pub reported_prompt: Option<u32>,
    /// Signed difference (`reported_prompt - estimated_input`), when reported.
    pub delta: Option<i64>,
    /// Attribution category (`"within_budget"`, `"local_underestimate"`, etc.).
    pub attribution: &'static str,
    /// Whether compaction executed before this request.
    pub compaction_ran: bool,
    /// Short label describing why compaction or trimming ran.
    pub compaction_reason: &'static str,
    /// Number of oversized tool outputs clipped in the outbound request view.
    pub trimmed_tool_outputs: usize,
}

impl BudgetTraceEvent {
    /// Emits this event to the `quench::trace` structured log target.
    pub fn emit(&self) {
        tracing::info!(
            target: "quench::trace",
            kind = "budget",
            turn_id = self.turn_id,
            step = self.step,
            est_messages = self.estimated_messages,
            est_schemas = self.estimated_tool_schemas,
            est_overhead = self.estimated_overhead,
            est_input = self.estimated_input,
            reserve_output = self.reserved_output,
            window = self.context_window,
            reported_prompt = self.reported_prompt,
            delta = self.delta,
            attribution = self.attribution,
            compaction_ran = self.compaction_ran,
            compaction_reason = self.compaction_reason,
            trimmed_tools = self.trimmed_tool_outputs,
            "budget trace"
        );
    }
}

/// Normalizes volatile command output noise (timestamps, elapsed durations, hex addresses)
/// purely for loop-detection fingerprinting — never alters tool output shown to the model.
pub fn normalize_output_for_fingerprint(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4_096));
    for (token_count, raw_token) in text.split_whitespace().enumerate() {
        if token_count > 0 {
            out.push(' ');
        }
        let normalized = normalize_volatile_token(raw_token);
        out.push_str(normalized);
        // Cap fingerprint work on gigantic outputs so loop checking stays O(1).
        if out.len() >= 4_096 {
            break;
        }
    }
    out
}

fn normalize_volatile_token(token: &str) -> &str {
    let trimmed = token
        .trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | ':'))
        .trim_end_matches('.');
    if trimmed.is_empty() {
        return token;
    }
    let candidate = trimmed.split_once('=').map_or(trimmed, |(_, rhs)| rhs);
    // Hex pointers like 0x7fff5fbff8c0 or ptr=0x7fff5fbff8c0
    if let Some(hex) = candidate.strip_prefix("0x")
        && hex.len() >= 6
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return "<hex>";
    }
    // Elapsed timings like 123ms, 1.24s, 45us (including `1.24s:` or `time=45ms`)
    if let Some(num) = candidate
        .strip_suffix("ms")
        .or_else(|| candidate.strip_suffix("us"))
        .or_else(|| candidate.strip_suffix('s'))
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return "<dur>";
    }
    // ISO-like timestamps such as 2026-12-26T03:57:45Z or 12:34:56.789
    let bytes = candidate.as_bytes();
    if bytes.len() >= 8
        && bytes[2] == b':'
        && bytes[5] == b':'
        && bytes[0..2].iter().all(u8::is_ascii_digit)
        && bytes[3..5].iter().all(u8::is_ascii_digit)
        && bytes[6..8].iter().all(u8::is_ascii_digit)
    {
        return "<time>";
    }
    if bytes.len() >= 19
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b'T' || bytes[10] == b't')
        && bytes[0..4].iter().all(u8::is_ascii_digit)
    {
        return "<ts>";
    }
    token
}

/// Extracts an anonymized path hash from tool arguments JSON without retaining or logging raw text.
pub fn extract_path_hash(args: &serde_json::Value) -> Option<String> {
    for key in ["path", "file_path", "target", "directory", "dir"] {
        if let Some(raw) = args.get(key).and_then(serde_json::Value::as_str) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(short_sha256(trimmed));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_volatile_noise_for_loop_fingerprinting() {
        let a = "Test failed at 2026-12-26T03:57:45Z in 1.42s ptr=0x7fff12ab34cd";
        let b = "Test failed at 2026-12-26T03:58:02Z in 2.81s ptr=0x7fff99ee88aa";
        let na = normalize_output_for_fingerprint(a);
        let nb = normalize_output_for_fingerprint(b);
        assert_eq!(na, nb);
        assert!(na.contains("<ts>") && na.contains("<dur>"));
        assert!(!na.contains("1.42s") && !na.contains("2.81s"));
    }

    #[test]
    fn path_hash_is_fixed_length_and_never_exposes_raw_path() {
        let raw = "secret/project/credentials.env";
        let hash = extract_path_hash(&json!({"path": raw})).expect("path hash");
        assert_eq!(hash.len(), 12);
        assert!(!hash.contains("secret") && !hash.contains("credentials"));
        assert_eq!(hash, short_sha256(raw));
    }
}
