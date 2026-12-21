//! Fast, zero-dependency CJK-aware token estimator ported from `billion-context/kernel/src/tokenize.ts`.

use super::types::CoreMessage;

/// Returns `true` for CJK Unified Ideographs, Hiragana/Katakana, and Hangul Syllables.
///
/// These scripts tokenize close to 1 token per character, whereas naive `chars / 4`
/// severely underestimates Chinese/Japanese/Korean conversations.
#[inline]
pub fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

/// Estimates the token count of `text` using the `billion-context` CJK-aware formula:
/// `cjk_chars + ceil(non_cjk_chars / 4)`.
pub fn default_count_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut total_chars = 0usize;
    let mut cjk_chars = 0usize;
    for ch in text.chars() {
        total_chars += 1;
        if is_cjk_char(ch) {
            cjk_chars += 1;
        }
    }
    let non_cjk = total_chars.saturating_sub(cjk_chars);
    cjk_chars + non_cjk.div_ceil(4)
}

/// Computes the total metered tokens of a [`CoreMessage`]: visible text tokens plus any
/// host-projected hidden reasoning tokens (`thinking_tokens`).
pub fn count_message_tokens(message: &CoreMessage) -> usize {
    default_count_tokens(&message.text) + message.thinking_tokens.unwrap_or(0)
}

/// Formats a token count cleanly for `<acp tokens="...">` tags and reports (`<1K` raw,
/// `<10K` `"X.YK"`, `>=10K` `"XK"`).
pub fn format_tokens_compact(tokens: usize) -> String {
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 10_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        format!("{}K", (tokens as f64 / 1_000.0).round() as usize)
    }
}

/// Formats a token count for human-readable status tables (`<1K` raw, `>=1K` `"X.YK"`).
pub fn format_tokens_k(tokens: usize) -> String {
    if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}
