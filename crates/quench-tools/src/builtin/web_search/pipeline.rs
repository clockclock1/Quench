//! Deterministic result selection; no network, credentials or follow-up requests here.
use super::{Engine, WebSearchHit, native};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub(super) struct Candidate {
    pub hit: WebSearchHit,
    pub engine: Engine,
    key: String,
    host: String,
    score: usize,
}

fn han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af)
}

fn terms(q: &str) -> Vec<String> {
    let mut values = BTreeSet::new();
    for word in q.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        let mut latin = String::new();
        let mut chinese = Vec::new();
        let flush_latin = |s: &mut String, values: &mut BTreeSet<String>| {
            if s.chars().count() >= 2
                && !matches!(
                    s.as_str(),
                    "the"
                        | "and"
                        | "for"
                        | "with"
                        | "from"
                        | "how"
                        | "what"
                        | "best"
                        | "search"
                        | "site"
                        | "www"
                        | "latest"
                        | "about"
                        | "of"
                        | "to"
                        | "in"
                        | "is"
                )
            {
                values.insert(std::mem::take(s));
            }
            s.clear();
        };
        let flush_han = |run: &mut Vec<char>, values: &mut BTreeSet<String>| {
            for slice in run.windows(2) {
                let s = slice.iter().collect::<String>();
                if !matches!(
                    s.as_str(),
                    "如何"
                        | "什么"
                        | "怎么"
                        | "最好"
                        | "搜索"
                        | "最新"
                        | "推荐"
                        | "推薦"
                        | "查询"
                        | "查詢"
                ) {
                    values.insert(s);
                }
            }
            if run.len() == 1 {
                values.insert(run[0].to_string());
            }
            run.clear();
        };
        for c in word.chars() {
            if han(c) {
                flush_latin(&mut latin, &mut values);
                chinese.push(c);
            } else {
                flush_han(&mut chinese, &mut values);
                latin.push(c);
            }
        }
        flush_latin(&mut latin, &mut values);
        flush_han(&mut chinese, &mut values);
    }
    values.into_iter().take(48).collect()
}

fn relevance(terms: &[String], hit: &WebSearchHit) -> (usize, usize) {
    let title = hit.title.to_lowercase();
    let snippet = hit.snippet.to_lowercase();
    let url = hit.url.to_lowercase();
    let contains = |s: &str, term: &str| {
        if term.chars().any(han) || !term.is_ascii() {
            return s.contains(term);
        }
        // Whole words or recognizable identifiers; avoid "vps" matching an
        // unrelated longer word, or "rust" matching "trust".
        s.match_indices(term).any(|(i, _)| {
            let a = s[..i].chars().next_back();
            let b = s[i + term.len()..].chars().next();
            let left = a.is_none_or(|c| !c.is_ascii_alphanumeric());
            let right = b.is_none_or(|c| !c.is_ascii_alphanumeric())
                || s[i + term.len()..].starts_with("s")
                    && s[i + term.len() + 1..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric());
            left && right
        })
    };
    let mut score = 0;
    let mut matches = 0;
    for term in terms {
        let t = contains(&title, term);
        let s = contains(&snippet, term);
        let u = contains(&url, term);
        matches += usize::from(t || s || u);
        score += 5 * usize::from(t) + 2 * usize::from(s) + usize::from(u);
    }
    (score, matches)
}

/// Handle mixed scripts without equating generic price words with a named vendor.
/// Keep results in another language if they match important Latin names.
fn useful_multilingual(
    terms: &[String],
    han_groups: &[Vec<String>],
    hit: &WebSearchHit,
    overlap: usize,
) -> bool {
    let latin = terms.iter().filter(|t| {
        t.is_ascii()
            && t.bytes().any(|b| b.is_ascii_alphabetic())
            && !matches!(
                t.as_str(),
                "vps"
                    | "cpu"
                    | "ram"
                    | "gb"
                    | "usd"
                    | "eur"
                    | "ssd"
                    | "sata"
                    | "nvme"
                    | "cloud"
                    | "server"
                    | "hosting"
                    | "price"
                    | "pricing"
                    | "official"
                    | "website"
                    | "linux"
                    | "windows"
                    | "plans"
                    | "plan"
                    | "ipv4"
                    | "ipv6"
                    | "http"
                    | "https"
                    | "com"
                    | "net"
            )
    });
    let mut has_latin = false;
    for term in latin {
        has_latin = true;
        if relevance(std::slice::from_ref(term), hit).1 > 0 {
            return true;
        }
    }
    if has_latin || overlap < if terms.len() >= 4 { 2 } else { 1 } {
        return false;
    }
    // Two overlapping bigrams from the same city name are only one concept.
    han_groups.len() < 2
        || han_groups
            .iter()
            .filter(|g| relevance(g, hit).1 > 0)
            .take(2)
            .count()
            >= 2
}

/// Separate adjacent scripts without dropping entities, regions, units, negations
/// or operators. This is a bounded format fallback, not a machine translation.
pub(super) fn segmented_query(q: &str) -> Option<String> {
    if !q.chars().any(han)
        || q.chars()
            .any(|c| !c.is_alphanumeric() && !c.is_whitespace())
    {
        return None;
    }
    let original = q;
    let q = [
        "请帮我查询",
        "請幫我查詢",
        "请帮我搜索",
        "請幫我搜索",
        "请查询",
        "請查詢",
    ]
    .iter()
    .find_map(|prefix| q.strip_prefix(prefix))
    .map(str::trim_start)
    .filter(|body| body.chars().count() >= 4)
    .unwrap_or(q);
    let mut out = String::new();
    let mut last = None;
    for c in q.chars() {
        if last.is_some_and(|p: char| {
            (han(p) && c.is_ascii_alphanumeric()) || (han(c) && p.is_ascii_alphanumeric())
        }) {
            out.push(' ');
        }
        out.push(c);
        last = Some(c);
    }
    (out != original).then_some(out)
}

fn canonical(hit: &WebSearchHit) -> Option<(String, String)> {
    let url = reqwest::Url::parse(&hit.url).ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    // For ranking diversity only, combine the common www host with its root;
    // do not conflate arbitrary subdomains or distinct resource paths.
    let domain = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    let mut key = format!(
        "{}{}",
        host,
        url.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    key.push_str(url.path());
    if let Some(q) = url.query() {
        key.push('?');
        key.push_str(q);
    }
    Some((key, domain))
}

pub(super) fn rank(
    q: &str,
    engine: Engine,
    raw: Vec<WebSearchHit>,
    domain: Option<&str>,
    automatic: bool,
) -> Vec<Candidate> {
    let han_groups: Vec<_> =
        if automatic && q.chars().any(han) && q.chars().all(|c| han(c) || c.is_whitespace()) {
            q.split_whitespace()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(terms)
                .filter(|group| !group.is_empty())
                .collect()
        } else {
            Vec::new()
        };
    let terms = terms(q);
    let check_multilingual = automatic && q.chars().any(han) && !terms.is_empty();
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in raw {
        let Some(hit) = native::clean_hit(raw, domain) else {
            continue;
        };
        let Some((key, host)) = canonical(&hit) else {
            continue;
        };
        let (score, overlap) = relevance(&terms, &hit);
        if check_multilingual
            && matches!(
                engine,
                Engine::BingCn
                    | Engine::Bing
                    | Engine::So360
                    | Engine::Baidu
                    | Engine::Sogou
                    | Engine::Ddg
                    | Engine::Lite
                    | Engine::Yahoo
                    | Engine::Mojeek
            )
            && !useful_multilingual(&terms, &han_groups, &hit, overlap)
        {
            continue;
        }
        // Narrow fallback indexes can return loosely related/dated entries.
        // In automatic mode, never present purely unrelated hits as evidence;
        // general search and user-chosen vertical indexes keep native ranking.
        if automatic
            && matches!(
                engine,
                Engine::Wiby | Engine::Wiki | Engine::Crossref | Engine::Github | Engine::Crates
            )
            && !terms.is_empty()
            && (overlap == 0 || (engine == Engine::Wiby && terms.len() >= 3 && overlap < 2))
        {
            continue;
        }
        if seen.insert(key.clone()) {
            rows.push(Candidate {
                hit,
                engine,
                key,
                host,
                score,
            });
        }
    }
    // Stable sort with coarse score bands preserves native ranking amongst
    // similarly relevant hits (lexical overlap is not a factual quality score).
    rows.sort_by_key(|r| std::cmp::Reverse(r.score));
    rows
}

#[derive(Default)]
pub(super) struct Group {
    pub query: String,
    pub candidates: Vec<Candidate>,
    pub attempts: Vec<String>,
    pub provider_ok: bool,
    pub general_request: bool,
    pub cap: usize,
}
impl Group {
    pub fn append(&mut self, rows: Vec<Candidate>) -> usize {
        let mut existing = self
            .candidates
            .iter()
            .map(|r| r.key.clone())
            .collect::<BTreeSet<_>>();
        let old = self.candidates.len();
        self.candidates
            .extend(rows.into_iter().filter(|r| existing.insert(r.key.clone())));
        self.candidates.len() - old
    }
}

fn coverage(engine: Engine) -> &'static str {
    match engine {
        Engine::BingCn
        | Engine::Bing
        | Engine::So360
        | Engine::Baidu
        | Engine::Sogou
        | Engine::Ddg
        | Engine::Lite
        | Engine::Yahoo
        | Engine::Mojeek => "general_web",
        Engine::Wiby => "independent_web",
        Engine::Searxng | Engine::Tavily | Engine::Brave => "configured",
        _ => "specialized_index",
    }
}

pub(super) fn allocate(
    groups: Vec<Group>,
    limit: usize,
) -> (Vec<Value>, usize, usize, usize, usize, &'static str) {
    let mut chosen: Vec<Vec<Candidate>> = vec![Vec::new(); groups.len()];
    let mut used = BTreeSet::new();
    let mut domains: Vec<BTreeMap<String, usize>> = vec![BTreeMap::new(); groups.len()];
    // Round-robin gives every query its own results before allocating extra
    // slots. Prefer a second domain only amongst similarly ranked candidates.
    loop {
        let mut progress = false;
        for (i, group) in groups.iter().enumerate() {
            if used.len() >= limit {
                break;
            }
            let best = group.candidates.iter().find(|r| !used.contains(&r.key));
            let Some(best) = best else { continue };
            let chosen_row = if domains[i].get(&best.host).copied().unwrap_or(0) >= 2 {
                group
                    .candidates
                    .iter()
                    .find(|r| {
                        !used.contains(&r.key)
                            && r.engine == best.engine
                            && r.score.saturating_add(2) >= best.score
                            && domains[i].get(&r.host).copied().unwrap_or(0) == 0
                    })
                    .unwrap_or(best)
            } else {
                best
            };
            used.insert(chosen_row.key.clone());
            *domains[i].entry(chosen_row.host.clone()).or_default() += 1;
            chosen[i].push(chosen_row.clone());
            progress = true;
        }
        if !progress || used.len() >= limit {
            break;
        }
    }
    let mut success = 0;
    let mut partial = 0;
    let mut failed = 0;
    let mut out = Vec::new();
    for (group, rows) in groups.into_iter().zip(chosen) {
        let selected = rows.iter().map(|r| &r.key).collect::<BTreeSet<_>>();
        let shared = group
            .candidates
            .iter()
            .filter(|r| used.contains(&r.key) && !selected.contains(&r.key))
            .map(|r| json!({"url":r.hit.url,"source":r.engine.label()}))
            .take(limit)
            .collect::<Vec<_>>();
        let mut source_names = Vec::new();
        let mut coverage_names = BTreeSet::new();
        let results = rows
            .iter()
            .map(|r| {
                if !source_names.contains(&r.engine.label()) {
                    source_names.push(r.engine.label());
                }
                coverage_names.insert(coverage(r.engine));
                json!({"title":r.hit.title,"url":r.hit.url,"snippet":r.hit.snippet,
                "source":r.engine.label(),"coverage":coverage(r.engine),"evidence":"search_reference_not_page_verification"})
            })
            .collect::<Vec<_>>();
        let status = if !results.is_empty() {
            if results.len() < group.cap
                || group.general_request && !coverage_names.contains("general_web")
            {
                partial += 1;
                "partial"
            } else {
                success += 1;
                "ok"
            }
        } else if !shared.is_empty() {
            partial += 1;
            "partial"
        } else {
            failed += 1;
            if group.provider_ok {
                "no_results"
            } else {
                "unavailable"
            }
        };
        let mut value = json!({"query":group.query,"source":source_names.first(),"sources":source_names,
            "coverage":if coverage_names.len() > 1 { Some("mixed") } else { coverage_names.first().copied() },
            "status":status,"results":results,"attempts":group.attempts});
        if !shared.is_empty() {
            value["shared_results"] = json!(shared);
        }
        if rows.iter().any(|r| r.engine == Engine::Wiby) {
            value["source_link"] = json!("https://wiby.me/");
        }
        out.push(value);
    }
    let status = if used.is_empty() {
        if out.iter().any(|v| v["status"] == "no_results") {
            "no_results"
        } else {
            "unavailable"
        }
    } else if failed > 0 || partial > 0 {
        "partial"
    } else {
        "ok"
    };
    (out, used.len(), success, partial, failed, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hit(title: &str, url: &str) -> WebSearchHit {
        WebSearchHit {
            title: title.into(),
            url: url.into(),
            snippet: String::new(),
        }
    }
    #[test]
    fn mixed_product_queries_preserve_entities_and_local_constraints() {
        assert_eq!(
            segmented_query("请查询ExampleCorp云主机2GB新加坡月价").unwrap(),
            "ExampleCorp 云主机 2GB 新加坡月价"
        );
        assert!(segmented_query("ExampleCorp -测试").is_none());
        assert!(segmented_query("云主机 \"指定词\"").is_none());
        let rows = rank(
            "ExampleCorp 新加坡 VPS 月付价格",
            Engine::Ddg,
            vec![
                hit("另一家 VPS 新加坡 月付价格", "https://other.example.com/"),
                hit(
                    "ExampleCorp VPS plans",
                    "https://examplecorp.example.org/pricing",
                ),
            ],
            None,
            true,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hit.title, "ExampleCorp VPS plans");
        assert!(
            rank(
                "新加坡 云主机 价格",
                Engine::Ddg,
                vec![hit("新加坡城市旅游", "https://noise.example.org/")],
                None,
                true
            )
            .is_empty()
        );
        assert!(
            rank(
                "新加坡 云服务器 月付价格",
                Engine::Ddg,
                vec![hit("郁金香的价格", "https://noise.example.org/")],
                None,
                true
            )
            .is_empty()
        );
    }

    #[test]
    fn lexical_ranking_deduplicates_tracks_and_keeps_distinct_query_values() {
        let rows = rank(
            "rust tokio",
            Engine::Ddg,
            vec![
                hit("Trust nothing", "https://noise.example.com/"),
                hit(
                    "Tokio Rust documentation",
                    "https://docs.example.com/doc?id=1&utm_source=x#f",
                ),
                hit(
                    "duplicate title",
                    "http://docs.example.com/doc?id=1&gclid=x",
                ),
                hit("Tokio Rust tutorial", "https://docs.example.com/doc?id=2"),
            ],
            None,
            true,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].hit.title, "Tokio Rust documentation");
        assert_eq!(rows[0].hit.url, "https://docs.example.com/doc?id=1");
        assert_eq!(rows[1].hit.url, "https://docs.example.com/doc?id=2");
    }

    #[test]
    fn allocation_keeps_independent_partial_batches_attributed_and_fair() {
        let group = |q: &str, raw: Vec<WebSearchHit>| Group {
            query: q.into(),
            candidates: rank(q, Engine::Ddg, raw, None, true),
            provider_ok: true,
            general_request: true,
            cap: 2,
            ..Default::default()
        };
        let shared = hit(
            "shared",
            "https://example.com/shared?utm_campaign=foo#fragment",
        );
        let (out, total, ok, partial, failed, status) = allocate(
            vec![
                group(
                    "first",
                    vec![
                        hit("first", "https://example.com/one"),
                        shared.clone(),
                        hit("first more", "https://example.com/more"),
                    ],
                ),
                group(
                    "second",
                    vec![
                        shared.clone(),
                        hit("second", "https://second.example.org/result"),
                    ],
                ),
                Group {
                    query: "third".into(),
                    cap: 2,
                    attempts: vec!["DuckDuckGo HTML: temporarily unavailable".into()],
                    ..Default::default()
                },
            ],
            4,
        );
        assert_eq!(
            (total, ok, partial, failed, status),
            (4, 2, 0, 1, "partial")
        );
        assert_eq!(out[0]["query"], "first");
        assert_eq!(out[1]["query"], "second");
        assert_eq!(out[1]["results"][0]["source"], "DuckDuckGo HTML");
        assert_eq!(out[2]["status"], "unavailable");
        assert!(out.iter().filter_map(|g| g.get("shared_results")).count() >= 1);
    }
}
