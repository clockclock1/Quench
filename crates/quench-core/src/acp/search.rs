//! Pure-Rust BM25 + CJK bigram + English stemming search over compressed blocks and
//! archived originals, ported from `billion-context/kernel/src/search/algorithms/bm25.ts`.

use std::collections::{BTreeMap, BTreeSet};

use super::tokenize::is_cjk_char;
use super::types::{CompressionBlock, CompressionState};

/// One ranked search hit returned by [`search_blocks`].
#[derive(Debug, Clone, PartialEq)]
pub struct SearchBlockHit {
    /// Matching block ID (`"b3"`).
    pub block_id: String,
    /// Block compression tier (`1..=3`).
    pub tier: u8,
    /// Optional topic title.
    pub topic: Option<String>,
    /// BM25 relevance score (higher is more relevant).
    pub score: f64,
    /// Short preview snippet from the block summary.
    pub snippet: String,
}

/// Tokenizes `text` into lowercase ASCII/alphanumeric stemmed words plus CJK unigrams & bigrams.
pub fn tokenize_for_search(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut ascii_buf = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if buf.len() >= 2 {
            out.push(stem_english(buf));
        }
        buf.clear();
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut Vec<String>| {
        if run.len() == 1 {
            out.push(run[0].to_string());
        } else if run.len() >= 2 {
            for win in run.windows(2) {
                let mut bigram = String::with_capacity(6);
                bigram.push(win[0]);
                bigram.push(win[1]);
                out.push(bigram);
            }
            // Also keep unigrams for short queries.
            for &ch in run.iter() {
                out.push(ch.to_string());
            }
        }
        run.clear();
    };

    for ch in text.chars() {
        if is_cjk_char(ch) {
            flush_ascii(&mut ascii_buf, &mut terms);
            cjk_run.push(ch);
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            flush_cjk(&mut cjk_run, &mut terms);
            ascii_buf.push(ch.to_ascii_lowercase());
        } else {
            flush_ascii(&mut ascii_buf, &mut terms);
            flush_cjk(&mut cjk_run, &mut terms);
        }
    }
    flush_ascii(&mut ascii_buf, &mut terms);
    flush_cjk(&mut cjk_run, &mut terms);
    terms
}

/// Lightweight suffix stemmer collapsing common English inflections
/// (`compressed`/`compressing`/`compression` -> `compress`).
fn stem_english(word: &str) -> String {
    if word.len() <= 4 {
        return word.to_string();
    }
    for suffix in [
        "ations", "ation", "ments", "ment", "ness", "ings", "ing", "ied", "ies", "ed", "es", "ly",
    ] {
        if let Some(stem) = word.strip_suffix(suffix)
            && stem.len() >= 3
        {
            return stem.to_string();
        }
    }
    if word.ends_with('s') && !word.ends_with("ss") && word.len() > 4 {
        return word[..word.len() - 1].to_string();
    }
    word.to_string()
}

/// Ranks all active compressed blocks (searching topic, summary, and any archived folded
/// originals) using Okapi BM25 (`k1 = 1.2`, `b = 0.75`).
pub fn search_blocks(query: &str, state: &CompressionState, limit: usize) -> Vec<SearchBlockHit> {
    let q_terms = tokenize_for_search(query);
    if q_terms.is_empty() {
        return Vec::new();
    }
    let blocks: Vec<&CompressionBlock> = state.active_blocks();
    if blocks.is_empty() {
        return Vec::new();
    }

    let mut docs: Vec<(&CompressionBlock, BTreeMap<String, usize>, usize)> =
        Vec::with_capacity(blocks.len());
    for block in &blocks {
        let mut corpus = String::new();
        if let Some(topic) = &block.topic {
            // Boost topic weight by repeating it once.
            corpus.push_str(topic);
            corpus.push(' ');
            corpus.push_str(topic);
            corpus.push('\n');
        }
        corpus.push_str(&block.summary);
        for raw_id in &block.effective_message_ids {
            if let Some(archived) = state.archived_messages.get(raw_id) {
                corpus.push('\n');
                corpus.push_str(&archived.text);
            }
        }
        let tokens = tokenize_for_search(&corpus);
        let len = tokens.len();
        let mut tf = BTreeMap::new();
        for tok in tokens {
            *tf.entry(tok).or_insert(0usize) += 1;
        }
        docs.push((block, tf, len));
    }

    let n = docs.len() as f64;
    let avgdl = (docs.iter().map(|(_, _, l)| *l).sum::<usize>() as f64 / n).max(1.0);
    let unique_q: BTreeSet<&str> = q_terms.iter().map(String::as_str).collect();
    let mut idf: BTreeMap<&str, f64> = BTreeMap::new();
    for term in unique_q {
        let df = docs
            .iter()
            .filter(|(_, tf, _)| tf.contains_key(term))
            .count() as f64;
        idf.insert(term, (1.0 + (n - df + 0.5) / (df + 0.5)).ln());
    }

    let k1 = 1.2f64;
    let b = 0.75f64;
    let mut hits: Vec<SearchBlockHit> = docs
        .into_iter()
        .filter_map(|(block, tf, len)| {
            let mut score = 0.0f64;
            for term in &q_terms {
                let Some(&freq) = tf.get(term.as_str()) else {
                    continue;
                };
                let f = freq as f64;
                let term_idf = idf.get(term.as_str()).copied().unwrap_or(0.0);
                score +=
                    (term_idf * (f * (k1 + 1.0))) / (f + k1 * (1.0 - b + b * (len as f64 / avgdl)));
            }
            if score <= 0.0 {
                return None;
            }
            let snippet = build_snippet(&block.summary, 220);
            Some(SearchBlockHit {
                block_id: block.block_id.clone(),
                tier: block.tier.as_u8(),
                topic: block.topic.clone(),
                score,
                snippet,
            })
        })
        .collect();

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.block_id.cmp(&b.block_id))
    });
    hits.truncate(limit.clamp(1, 20));
    hits
}

/// Formats [`SearchBlockHit`] results into a concise tool output for `search_context`.
pub fn format_search_results(query: &str, hits: &[SearchBlockHit]) -> String {
    if hits.is_empty() {
        return format!(
            "No compressed blocks matched \"{query}\". Use `acp_status` to inspect all active blocks."
        );
    }
    let mut out = format!(
        "Found {} matching compressed block(s) for \"{query}\":\n\n",
        hits.len()
    );
    for hit in hits {
        let topic = hit
            .topic
            .as_deref()
            .map(|t| format!(" — {t}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "- **{}** [T{}]{topic} (score {:.2})\n  {}\n",
            hit.block_id, hit.tier, hit.score, hit.snippet
        ));
    }
    out.push_str("\nCall `decompress({ blockId: \"bN\" })` to inspect a block's details.");
    out
}

fn build_snippet(summary: &str, max_chars: usize) -> String {
    let flat = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let cut: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}
