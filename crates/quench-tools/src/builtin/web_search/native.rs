//! Fixed provider transports and parsers, independent of any external search-provider package.
use super::*;
use reqwest::{RequestBuilder, Url};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Instant, SystemTime},
};

pub(super) const SOURCE_NAMES: &[&str] = &[
    "auto",
    "web",
    "bing-cn",
    "bing",
    "so360",
    "baidu",
    "sogou",
    "ddg-html",
    "ddg-lite",
    "yahoo",
    "mojeek",
    "wiby",
    "wikipedia",
    "crossref",
    "github",
    "hackernews",
    "crates",
    "stackexchange",
];
const MAX_RESPONSE: usize = 1536 * 1024;
const HEALTHY_TTL: Duration = Duration::from_secs(600);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Engine {
    BingCn,
    Bing,
    So360,
    Baidu,
    Sogou,
    Ddg,
    Lite,
    Yahoo,
    Mojeek,
    Wiby,
    Wiki,
    Crossref,
    Github,
    Hn,
    Crates,
    Stack,
    Searxng,
    Tavily,
    Brave,
}
impl Engine {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::BingCn => "Bing CN (必应国内)",
            Self::Bing => "Bing (必应国际)",
            Self::So360 => "360 Search (360搜索)",
            Self::Baidu => "Baidu (百度)",
            Self::Sogou => "Sogou (搜狗)",
            Self::Ddg => "DuckDuckGo HTML",
            Self::Lite => "DuckDuckGo Lite",
            Self::Yahoo => "Yahoo Search",
            Self::Mojeek => "Mojeek",
            Self::Wiby => "Wiby (independent web)",
            Self::Wiki => "Wikipedia",
            Self::Crossref => "Crossref (research)",
            Self::Github => "GitHub (repositories)",
            Self::Hn => "Hacker News (stories)",
            Self::Crates => "crates.io (Rust packages)",
            Self::Stack => "Stack Overflow (questions)",
            Self::Searxng => "Configured SearXNG",
            Self::Tavily => "Configured Tavily",
            Self::Brave => "Configured Brave",
        }
    }
    fn key(self) -> Self {
        if self == Self::Lite { Self::Ddg } else { self }
    }
    fn paid(self) -> bool {
        matches!(self, Self::Tavily | Self::Brave)
    }
    fn is_html_web(self) -> bool {
        matches!(
            self,
            Self::BingCn
                | Self::Bing
                | Self::So360
                | Self::Baidu
                | Self::Sogou
                | Self::Ddg
                | Self::Lite
                | Self::Yahoo
                | Self::Mojeek
        )
    }
}
#[derive(Default, Debug)]
pub(super) struct Ledger {
    until: BTreeMap<Engine, Instant>,
    pacing: BTreeMap<Engine, Instant>,
    healthy: BTreeMap<Engine, (Instant, Duration)>,
    failures: BTreeMap<Engine, u32>,
    recent_stack_queries: BTreeMap<u64, Instant>,
    stack_salt: std::collections::hash_map::RandomState,
}
impl Ledger {
    fn prevent_repeat(&mut self, query: &str) -> Result<(), Problem> {
        use std::hash::BuildHasher;
        let now = Instant::now();
        self.recent_stack_queries.retain(|_, until| *until > now);
        let k = self.stack_salt.hash_one(query.to_lowercase());
        if self.recent_stack_queries.len() >= 64 || self.recent_stack_queries.contains_key(&k) {
            return Err(Problem::Cooling);
        }
        self.recent_stack_queries
            .insert(k, now + Duration::from_secs(60));
        Ok(())
    }
    fn check_cooldown(&self, e: Engine) -> Result<(), Problem> {
        if self
            .until
            .get(&e.key())
            .is_some_and(|t| *t > Instant::now())
        {
            return Err(Problem::Cooling);
        }
        Ok(())
    }
    pub(super) fn order_and_filter(&self, candidates: &[Engine]) -> (Vec<Engine>, Vec<Engine>) {
        let now = Instant::now();
        let mut available = Vec::new();
        let mut skipped = Vec::new();
        for (idx, &e) in candidates.iter().enumerate() {
            if self.until.get(&e.key()).is_some_and(|t| *t > now) {
                skipped.push(e);
                continue;
            }
            let latency = self
                .healthy
                .get(&e.key())
                .filter(|(exp, _)| *exp > now)
                .map(|(_, d)| *d);
            available.push((e, latency, idx));
        }
        // Prefer recently healthy engines (fastest first), then unprobed in regional order.
        available.sort_by_key(|&(_, latency, idx)| {
            (latency.is_none(), latency.unwrap_or_default(), idx)
        });
        (available.into_iter().map(|(e, _, _)| e).collect(), skipped)
    }
    fn record_success(&mut self, e: Engine, elapsed: Duration) {
        let key = e.key();
        self.failures.remove(&key);
        self.until.remove(&key);
        self.healthy
            .insert(key, (Instant::now() + HEALTHY_TTL, elapsed));
    }
    fn record_failure(&mut self, e: Engine, err: &Problem) {
        let key = e.key();
        self.healthy.remove(&key);
        let base = match err {
            Problem::Rate(d) => Some((*d).max(Duration::from_secs(60))),
            Problem::Denied => Some(Duration::from_secs(600)),
            Problem::Temporary | Problem::Transport => {
                let count = self.failures.entry(key).or_insert(0);
                *count = count.saturating_add(1);
                let secs = match *count {
                    1 => 60,
                    2 => 180,
                    _ => 600,
                };
                Some(Duration::from_secs(secs))
            }
            Problem::Status(301 | 302 | 303 | 307 | 308 | 404 | 410 | 451) => {
                Some(Duration::from_secs(600))
            }
            Problem::Status(_) => Some(Duration::from_secs(60)),
            _ => None,
        };
        if let Some(d) = base {
            self.cool(e, d);
        }
    }
    fn delay(&mut self, e: Engine) -> Result<Duration, Problem> {
        self.check_cooldown(e)?;
        let key = e.key();
        let now = Instant::now();
        let spacing = if matches!(
            e,
            Engine::Crates | Engine::Stack | Engine::Crossref | Engine::Wiby
        ) {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(100)
        };
        let start = self.pacing.get(&key).copied().unwrap_or(now).max(now);
        if start.duration_since(now) > Duration::from_secs(3) {
            return Err(Problem::Cooling);
        }
        self.pacing.insert(key, start + spacing);
        Ok(start.duration_since(now))
    }
    fn cool(&mut self, e: Engine, delay: Duration) {
        // Duration overflow means keep the route disabled for the life of this process, not retry now.
        let now = Instant::now();
        let until = now
            .checked_add(delay)
            .unwrap_or_else(|| now + Duration::from_secs(10 * 365 * 86_400));
        self.until
            .entry(e.key())
            .and_modify(|old| *old = (*old).max(until))
            .or_insert(until);
    }
}
pub(super) struct Request {
    pub queries: Vec<String>,
    pub domain: Option<String>,
    pub locale: Option<String>,
    pub source: String,
    pub limit: usize,
}
fn invalid(reason: &str) -> ToolError {
    ToolError::InvalidInput(reason.into())
}
pub(super) fn searx_endpoint(raw: &str) -> Option<Url> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.path_segments_mut().ok()?.pop_if_empty().push("search");
    Some(url)
}
fn domain(raw: &str) -> Result<String, ToolError> {
    let input = raw.trim();
    let rest = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))
        .unwrap_or(input)
        .trim_end_matches('/');
    if rest.is_empty()
        || rest.contains(['/', ':', '@', '?', '#', '*', '\\'])
        || rest.chars().any(char::is_whitespace)
    {
        return Err(invalid(
            "domain must be a public DNS hostname, not a path or pattern",
        ));
    }
    let u = super::super::web_fetch::validate_url(&format!("https://{rest}"))?;
    let host = u
        .host_str()
        .ok_or_else(|| invalid("Invalid domain"))?
        .trim_end_matches('.');
    if !host.contains('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return Err(invalid("Invalid public domain"));
    }
    Ok(host.into())
}
fn locale(raw: &str) -> Result<String, ToolError> {
    let parts: Vec<_> = raw.trim().split('-').collect();
    if parts.len() > 2
        || !(2..=3).contains(&parts[0].len())
        || !parts[0].bytes().all(|c| c.is_ascii_alphabetic())
        || parts
            .get(1)
            .is_some_and(|reg| reg.len() != 2 || !reg.bytes().all(|c| c.is_ascii_alphabetic()))
    {
        return Err(invalid(
            "locale must be a language or language-region such as zh-CN",
        ));
    }
    Ok(match parts.get(1) {
        Some(reg) => format!(
            "{}-{}",
            parts[0].to_ascii_lowercase(),
            reg.to_ascii_uppercase()
        ),
        None => parts[0].to_ascii_lowercase(),
    })
}
impl Request {
    pub(super) fn parse(input: &Value, backend: &WebSearchBackend) -> Result<Self, ToolError> {
        let obj = input
            .as_object()
            .ok_or_else(|| invalid("Expected a search object"))?;
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "query" | "queries" | "source" | "domain" | "locale" | "max_results"
            )
        }) {
            return Err(invalid("Unknown search option"));
        }
        if !backend.is_configured() {
            return Err(invalid("Selected search provider is not configured"));
        }
        let domain = optional_str(input, "domain")?.map(domain).transpose()?;
        let locale = optional_str(input, "locale")?.map(locale).transpose()?;
        let values = match (input.get("query"), input.get("queries")) {
            (Some(q), None) => vec![q],
            (None, Some(Value::Array(a))) if (1..=3).contains(&a.len()) => a.iter().collect(),
            _ => return Err(invalid("Supply either query or 1–3 queries, not both")),
        };
        let mut queries = Vec::new();
        let mut used = BTreeSet::new();
        for v in values {
            let q = v
                .as_str()
                .ok_or_else(|| invalid("Each query must be a string"))?;
            if q.chars().any(|c| c.is_control() && !c.is_whitespace()) {
                return Err(invalid("Control characters are not accepted"));
            }
            let q = q.split_whitespace().collect::<Vec<_>>().join(" ");
            build_effective_query(&q, domain.as_deref())?;
            if used.insert(q.to_lowercase()) {
                queries.push(q);
            }
        }
        let limit =
            optional_u64(input, "max_results")?.unwrap_or(WEB_SEARCH_DEFAULT_RESULTS as u64);
        if !(1..=WEB_SEARCH_MAX_RESULTS as u64).contains(&limit) || limit < queries.len() as u64 {
            return Err(invalid(
                "max_results must allow one hit per query and be at most 15",
            ));
        }
        let source = optional_str(input, "source")?.unwrap_or("auto");
        if !SOURCE_NAMES.contains(&source) {
            return Err(invalid("Unknown native search source"));
        }
        if !matches!(backend, WebSearchBackend::DuckDuckGo) && !matches!(source, "auto" | "web") {
            return Err(invalid(
                "Other sources are disabled while an explicit private or keyed provider is selected",
            ));
        }
        Ok(Self {
            queries,
            domain,
            locale,
            source: source.into(),
            limit: limit as usize,
        })
    }
}
pub(super) fn routing(
    backend: &WebSearchBackend,
    source: &str,
    q: &str,
    site: bool,
) -> Vec<Engine> {
    use Engine::*;
    if !matches!(backend, WebSearchBackend::DuckDuckGo) {
        return vec![backend.engine()];
    }
    let needs_current_web = q.split(|ch: char| !ch.is_alphanumeric()).any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "pricing"
                | "price"
                | "prices"
                | "coupon"
                | "coupons"
                | "discount"
                | "discounts"
                | "today"
                | "latest"
                | "news"
        ) || word.len() == 4 && word.starts_with("20") && word.bytes().all(|b| b.is_ascii_digit())
    }) || [
        "价格", "價格", "优惠", "優惠", "折扣", "最新", "今日", "实时", "即時",
    ]
    .iter()
    .any(|s| q.contains(*s));
    match source {
        "auto" if !site => {
            let tokens: BTreeSet<_> = q
                .split(|c: char| !c.is_alphanumeric())
                .map(str::to_ascii_lowercase)
                .collect();
            let has = |words: &[&str]| words.iter().any(|s| tokens.contains(*s));
            let repo = has(&["github", "repository", "repositories", "opensource"])
                || ["开源", "開源", "仓库", "倉庫"]
                    .iter()
                    .any(|s| q.contains(*s));
            let research = has(&["paper", "doi", "research", "journal", "publication"])
                || ["论文", "論文", "期刊", "学术", "學術"]
                    .iter()
                    .any(|s| q.contains(*s));
            let package = has(&["crate", "crates", "cratesio"]);
            let is_zh = matches!(inferred_locale(q), Some("zh-CN" | "zh-TW" | "zh-HK"));
            // Broad domestic + international keyless pool. Health tracking promotes
            // the fastest reachable engine automatically and skips unavailable ones.
            // Both DDG formats share one denial/rate-limit ledger.
            let mut engines = if is_zh {
                vec![BingCn, So360, Bing, Baidu, Sogou, Ddg, Lite, Yahoo, Mojeek]
            } else {
                vec![Bing, Ddg, Lite, BingCn, Yahoo, Mojeek, So360]
            };
            if repo {
                engines.push(Github);
            }
            if package {
                engines.push(Crates);
            }
            if research {
                engines.push(Crossref);
            }
            // Wiby is a small classic-web index, not a general/current search.
            // It is a poor automatic fallback for non-Latin search terms.
            if !needs_current_web {
                if inferred_locale(q).is_none() {
                    engines.push(Wiby);
                }
                engines.push(Wiki);
            }
            engines
        }
        "web" if !site => {
            let is_zh = matches!(inferred_locale(q), Some("zh-CN" | "zh-TW" | "zh-HK"));
            let mut engines = if is_zh {
                vec![BingCn, So360, Bing, Baidu, Sogou, Ddg, Lite, Yahoo, Mojeek]
            } else {
                vec![Bing, Ddg, Lite, BingCn, Yahoo, Mojeek, So360]
            };
            if !needs_current_web && inferred_locale(q).is_none() {
                engines.push(Wiby);
            }
            engines
        }
        "auto" | "web" => {
            if matches!(inferred_locale(q), Some("zh-CN" | "zh-TW" | "zh-HK")) {
                vec![BingCn, So360, Bing, Baidu, Sogou, Ddg, Lite]
            } else {
                vec![Bing, Ddg, Lite, BingCn, So360]
            }
        }
        "bing-cn" => vec![BingCn],
        "bing" => vec![Bing],
        "so360" => vec![So360],
        "baidu" => vec![Baidu],
        "sogou" => vec![Sogou],
        "yahoo" => vec![Yahoo],
        "mojeek" => vec![Mojeek],
        "ddg-html" => vec![Ddg],
        "wiby" => vec![Wiby],
        "ddg-lite" => vec![Lite],
        "wikipedia" => vec![Wiki],
        "crossref" => vec![Crossref],
        "github" => vec![Github],
        "hackernews" => vec![Hn],
        "crates" => vec![Crates],
        "stackexchange" => vec![Stack],
        _ => vec![],
    }
}
#[derive(Debug)]
pub(super) enum Problem {
    Cooling,
    Rate(Duration),
    Denied,
    Temporary,
    Status(u16),
    Size,
    Invalid,
    Transport,
}
impl Problem {
    pub fn label(&self) -> String {
        match self {
            Self::Cooling => "cooldown in effect".into(),
            Self::Rate(_) => "rate limited; no immediate retry".into(),
            Self::Denied => "provider refused access; not bypassed".into(),
            Self::Temporary => "temporarily unavailable".into(),
            Self::Status(s) => format!("HTTP {s}"),
            Self::Size => "response exceeds size limit".into(),
            Self::Invalid => "unsupported response".into(),
            Self::Transport => "network or timeout failure".into(),
        }
    }
}
pub(super) fn inferred_locale(q: &str) -> Option<&'static str> {
    let kana = q.chars().any(|c| matches!(c as u32, 0x3040..=0x30ff));
    let hangul = q.chars().any(|c| matches!(c as u32, 0xac00..=0xd7af));
    let han = q
        .chars()
        .any(|c| matches!(c as u32, 0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af));
    if kana {
        Some("ja-JP")
    } else if hangul {
        Some("ko-KR")
    } else if han {
        Some("zh-CN")
    } else {
        None
    }
}
fn effective_locale<'a>(req: &'a Request, query: &str) -> Option<&'a str> {
    req.locale.as_deref().or_else(|| inferred_locale(query))
}
fn wiki_lang(locale: Option<&str>) -> &str {
    locale.unwrap_or("en").split('-').next().unwrap_or("en")
}
fn ddg_locale(locale: &str) -> Option<String> {
    match locale {
        "zh" | "zh-CN" => Some("cn-zh".into()),
        "zh-TW" => Some("tw-tzh".into()),
        "zh-HK" => Some("hk-tzh".into()),
        "ja" | "ja-JP" => Some("jp-jp".into()),
        "ko" | "ko-KR" => Some("kr-kr".into()),
        "en-GB" => Some("uk-en".into()),
        _ => {
            let (lang, reg) = locale.split_once('-')?;
            Some(format!("{}-{}", reg.to_ascii_lowercase(), lang))
        }
    }
}
fn make_request(
    c: &reqwest::Client,
    e: Engine,
    backend: &WebSearchBackend,
    q: &str,
    req: &Request,
    n: usize,
) -> Result<RequestBuilder, Problem> {
    let count = n.to_string();
    let locale = effective_locale(req, q);
    let lang = wiki_lang(locale);
    let webq = build_effective_query(q, req.domain.as_deref()).map_err(|_| Problem::Invalid)?;
    let b = match e {
        Engine::BingCn => c
            .get("https://cn.bing.com/search")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("q", webq.as_str()), ("ensearch", "0")]),
        Engine::Bing => c
            .get("https://www.bing.com/search")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("q", webq.as_str())]),
        Engine::So360 => c
            .get("https://www.so.com/s")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("q", webq.as_str())]),
        Engine::Baidu => c
            .get("https://www.baidu.com/s")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("wd", webq.as_str()), ("rn", &count)]),
        Engine::Sogou => c
            .get("https://www.sogou.com/web")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("query", webq.as_str())]),
        Engine::Yahoo => c
            .get("https://search.yahoo.com/search")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("p", webq.as_str())]),
        Engine::Mojeek => c
            .get("https://www.mojeek.com/search")
            .header("Accept", "text/html,application/xhtml+xml")
            .query(&[("q", webq.as_str())]),
        Engine::Ddg | Engine::Lite => {
            let mut b = c
                .get(if e == Engine::Lite {
                    "https://lite.duckduckgo.com/lite/"
                } else {
                    "https://html.duckduckgo.com/html/"
                })
                .query(&[("q", &webq)]);
            if let Some(kl) = locale.and_then(ddg_locale) {
                b = b.query(&[("kl", kl)]);
            }
            b
        }
        Engine::Wiby => c.get("https://wiby.me/json/").query(&[("q", &webq)]),
        Engine::Wiki => c
            .get(format!("https://{lang}.wikipedia.org/w/api.php"))
            .query(&[
                ("action", "query"),
                ("list", "search"),
                ("format", "json"),
                ("srsearch", q),
                ("srlimit", &count),
                ("srnamespace", "0"),
                ("srprop", "snippet"),
            ]),
        Engine::Crossref => c.get("https://api.crossref.org/works").query(&[
            ("query.bibliographic", q),
            ("rows", &count),
            ("select", "title,URL,publisher,container-title"),
        ]),
        Engine::Github => c
            .get("https://api.github.com/search/repositories")
            .header("Accept", "application/vnd.github+json")
            .query(&[("q", q), ("per_page", &count)]),
        Engine::Hn => c.get("https://hn.algolia.com/api/v1/search").query(&[
            ("query", q),
            ("tags", "story"),
            ("hitsPerPage", &count),
        ]),
        Engine::Crates => c
            .get("https://crates.io/api/v1/crates")
            .query(&[("q", q), ("per_page", &count)]),
        Engine::Stack => c.get("https://api.stackexchange.com/2.3/search").query(&[
            ("intitle", q),
            ("site", "stackoverflow"),
            ("sort", "relevance"),
            ("pagesize", &count),
        ]),
        Engine::Searxng => {
            let WebSearchBackend::Searxng { base_url } = backend else {
                return Err(Problem::Invalid);
            };
            let mut b = c
                .get(searx_endpoint(base_url).ok_or(Problem::Invalid)?)
                .query(&[("q", webq.as_str()), ("format", "json")]);
            if let Some(l) = locale {
                b = b.query(&[("language", l)]);
            }
            b
        }
        Engine::Tavily => {
            let WebSearchBackend::Tavily { api_key } = backend else {
                return Err(Problem::Invalid);
            };
            let mut payload = json!({"query":q,"max_results":n,"search_depth":"basic","include_raw_content":false});
            if let Some(d) = &req.domain {
                payload["include_domains"] = json!([d]);
            }
            c.post("https://api.tavily.com/search")
                .bearer_auth(api_key.trim())
                .json(&payload)
        }
        Engine::Brave => {
            let WebSearchBackend::Brave { api_key } = backend else {
                return Err(Problem::Invalid);
            };
            c.get("https://api.search.brave.com/res/v1/web/search")
                .header("X-Subscription-Token", api_key.trim())
                .header("Accept", "application/json")
                .query(&[("q", &webq), ("count", &count)])
        }
    };
    Ok(if let Some(l) = locale {
        b.header("Accept-Language", l)
    } else {
        b
    })
}

fn clean_text(raw: &str, cap: usize) -> String {
    let x = decode_html_entities(&strip_html_tags(raw));
    x.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(cap)
        .collect()
}
fn tracking_param(k: &str) -> bool {
    let key = k.to_ascii_lowercase();
    key.starts_with("utm_")
        || matches!(
            key.as_str(),
            "fbclid" | "gclid" | "dclid" | "msclkid" | "mc_cid" | "mc_eid" | "igshid"
        )
}
pub(super) fn clean_hit(h: WebSearchHit, domain: Option<&str>) -> Option<WebSearchHit> {
    if h.url.len() > 2048 {
        return None;
    }
    let mut u = super::super::web_fetch::validate_url(&h.url).ok()?;
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let host = u.host_str()?.trim_end_matches('.');
    if domain.is_some_and(|d| host != d && !host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    {
        return None;
    }
    u.set_fragment(None);
    if u.query_pairs().any(|(k, _)| tracking_param(&k)) {
        let pairs: Vec<_> = u
            .query_pairs()
            .filter(|(k, _)| !tracking_param(k))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        u.set_query(None);
        if !pairs.is_empty() {
            u.query_pairs_mut().extend_pairs(pairs);
        }
    }
    let title = clean_text(&h.title, 180);
    if title.is_empty() {
        return None;
    }
    Some(WebSearchHit {
        title,
        url: u.to_string(),
        snippet: clean_text(&h.snippet, 420),
    })
}
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    value
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            httpdate::parse_http_date(value)
                .ok()
                .map(|t| t.duration_since(SystemTime::now()).unwrap_or_default())
        })
}
async fn response(mut resp: reqwest::Response) -> Result<String, Problem> {
    let status = resp.status().as_u16();
    let encoding = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let charset = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';').skip(1).find_map(|p| {
                let (key, label) = p.trim().split_once('=')?;
                key.eq_ignore_ascii_case("charset")
                    .then(|| label.trim().trim_matches(['"', '\'']).to_owned())
            })
        });
    if let Some(d) = retry_after(resp.headers())
        && matches!(status, 403 | 429 | 503)
    {
        return Err(Problem::Rate(d));
    }
    if status == 403
        && resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            == Some("0")
    {
        let delay = resp
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .and_then(|v| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(v)))
            .and_then(|t| t.duration_since(SystemTime::now()).ok())
            .unwrap_or(Duration::from_secs(3600));
        return Err(Problem::Rate(delay));
    }
    match status {
        200..=299 => {}
        429 => return Err(Problem::Rate(Duration::from_secs(60))),
        401 | 403 => return Err(Problem::Denied),
        502..=504 => return Err(Problem::Temporary),
        s => return Err(Problem::Status(s)),
    }
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE as u64)
    {
        return Err(Problem::Size);
    }
    let mut buf = Vec::new();
    while let Some(piece) = resp.chunk().await.map_err(|_| Problem::Transport)? {
        if piece.len() > MAX_RESPONSE - buf.len() {
            return Err(Problem::Size);
        }
        buf.extend_from_slice(&piece);
    }
    decode_body_charset(buf, &encoding, charset.as_deref())
}
#[cfg(test)]
fn decode_body(bytes: Vec<u8>, encoding: &str) -> Result<String, Problem> {
    decode_body_charset(bytes, encoding, None)
}
fn decode_body_charset(
    bytes: Vec<u8>,
    encoding: &str,
    charset: Option<&str>,
) -> Result<String, Problem> {
    fn decode(bytes: Vec<u8>, charset: Option<&str>) -> Result<String, Problem> {
        if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(&bytes) {
            let text = encoding
                .decode_without_bom_handling_and_without_replacement(&bytes[bom..])
                .ok_or(Problem::Invalid)?;
            return Ok(text.into_owned());
        }
        if let Some(charset) = charset {
            let encoding =
                encoding_rs::Encoding::for_label(charset.as_bytes()).ok_or(Problem::Invalid)?;
            return encoding
                .decode_without_bom_handling_and_without_replacement(&bytes)
                .map(|text| text.into_owned())
                .ok_or(Problem::Invalid);
        }
        String::from_utf8(bytes).map_err(|_| Problem::Invalid)
    }
    use std::io::Read;
    let mut reader: Box<dyn Read> = match encoding {
        "" | "identity" if !bytes.starts_with(&[0x1f, 0x8b]) => {
            return decode(bytes, charset);
        }
        "gzip" | "x-gzip" | "" | "identity" => {
            Box::new(flate2::read::MultiGzDecoder::new(bytes.as_slice()))
        }
        "deflate" => Box::new(flate2::read::ZlibDecoder::new(bytes.as_slice())),
        _ => return Err(Problem::Invalid),
    };
    let mut out = Vec::new();
    (&mut reader)
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| Problem::Invalid)?;
    if out.len() > MAX_RESPONSE {
        return Err(Problem::Size);
    }
    decode(out, charset)
}
fn per_engine_backoff(e: Engine, v: &Value) -> Option<Duration> {
    if e != Engine::Stack {
        return None;
    }
    let wait = v["backoff"].as_u64().unwrap_or(0);
    let limit = if v["quota_remaining"].as_u64() == Some(0) {
        86400
    } else {
        0
    };
    let wait = wait.max(limit);
    (wait > 0).then_some(Duration::from_secs(wait))
}
fn parse(
    e: Engine,
    s: &str,
    locale: Option<&str>,
    n: usize,
) -> Result<(Vec<WebSearchHit>, Option<Duration>), Problem> {
    let low = s.to_ascii_lowercase();
    if (e.is_html_web() || s.trim_start().starts_with('<'))
        && (low.contains("anomaly-modal")
            || low.contains("challenge-form")
            || low.contains("verify you are human")
            || low.contains("cf-chl-")
            || low.contains("g-recaptcha")
            || low.contains("wappass.baidu.com")
            || low.contains("sec-captcha")
            || low.contains("antispider")
            || low.contains("seccode")
            || s.contains("百度安全验证"))
    {
        return Err(Problem::Denied);
    }
    if matches!(e, Engine::Ddg | Engine::Lite) {
        let hits = parse_duckduckgo_html(s, n);
        if hits.is_empty() && !low.contains("no results") && !low.contains("no-results") {
            return Err(Problem::Invalid);
        }
        return Ok((hits, None));
    }
    if e.is_html_web() {
        let hits = match e {
            Engine::BingCn | Engine::Bing => html_engines::parse_bing_html(s, n),
            Engine::So360 => html_engines::parse_so360_html(s, n),
            Engine::Baidu => html_engines::parse_baidu_html(s, n),
            Engine::Sogou => html_engines::parse_sogou_html(s, n),
            Engine::Yahoo => html_engines::parse_yahoo_html(s, n),
            Engine::Mojeek => html_engines::parse_mojeek_html(s, n),
            _ => Vec::new(),
        };
        if hits.is_empty() {
            return Err(Problem::Invalid);
        }
        return Ok((hits, None));
    }
    let v: Value = serde_json::from_str(s).map_err(|_| Problem::Invalid)?;
    if v.get("error").is_some() || v.get("error_id").is_some() {
        if let Some(d) = per_engine_backoff(e, &v) {
            return Err(Problem::Rate(d));
        }
        return Err(Problem::Invalid);
    }
    let (path, title, url, snippet) = match e {
        Engine::Wiby => ("", "Title", "URL", "Snippet"),
        Engine::Wiki => ("/query/search", "title", "", "snippet"),
        Engine::Crossref => ("/message/items", "title", "URL", "publisher"),
        Engine::Github => ("/items", "full_name", "html_url", "description"),
        Engine::Hn => ("/hits", "title", "url", "story_text"),
        Engine::Crates => ("/crates", "id", "", "description"),
        Engine::Stack => ("/items", "title", "link", ""),
        Engine::Searxng | Engine::Tavily => ("/results", "title", "url", "content"),
        Engine::Brave => ("/web/results", "title", "url", "description"),
        _ => return Err(Problem::Invalid),
    };
    // Brave may omit the web block entirely on an otherwise valid empty search.
    if e == Engine::Brave && v.get("web").is_none() && v.get("query").is_some() {
        return Ok((Vec::new(), None));
    }
    let items = v
        .pointer(path)
        .and_then(Value::as_array)
        .ok_or(Problem::Invalid)?;
    let mut hits = Vec::new();
    for item in items.iter().take(n) {
        let title = item[title]
            .as_str()
            .or_else(|| item[title].as_array()?.first()?.as_str())
            .unwrap_or("");
        let mut url = item[url].as_str().unwrap_or("").to_owned();
        match e {
            Engine::Wiki => {
                if let Some(id) = item["pageid"].as_u64() {
                    url = format!("https://{}.wikipedia.org/?curid={id}", wiki_lang(locale));
                }
            }
            Engine::Hn if url.is_empty() => {
                if let Some(id) = item["objectID"]
                    .as_str()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    url = format!("https://news.ycombinator.com/item?id={id}");
                }
            }
            Engine::Crates
                if title
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) =>
            {
                url = format!("https://crates.io/crates/{title}");
            }
            _ => {}
        }
        if !title.trim().is_empty() && !url.is_empty() {
            hits.push(WebSearchHit {
                title: title.into(),
                url,
                snippet: item[snippet].as_str().unwrap_or("").into(),
            });
        }
    }
    if hits.is_empty() && !items.is_empty() {
        return Err(Problem::Invalid);
    }
    if e == Engine::Searxng
        && hits.is_empty()
        && v["unresponsive_engines"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    {
        return Err(Problem::Temporary);
    }
    Ok((hits, per_engine_backoff(e, &v)))
}
pub(super) async fn attempt(
    c: &reqwest::Client,
    e: Engine,
    tool: &WebSearchTool,
    q: &str,
    req: &Request,
    n: usize,
) -> Result<Vec<WebSearchHit>, Problem> {
    let guard = || {
        tool.ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let n = n.min(WEB_SEARCH_MAX_RESULTS);
    if e == Engine::Stack {
        guard().prevent_repeat(q)?;
    }
    // Bound sockets/memory even when multiple read batches/sessions overlap.
    // Acquiring before reserving a pacing slot avoids releasing a burst of
    // delayed requests when a busy slot finally becomes available.
    static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    for i in 0..2 {
        let slot = IN_FLIGHT.acquire().await.map_err(|_| Problem::Transport)?;
        let wait = guard().delay(e)?;
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
            // A different turn may have received Retry-After while this one queued.
            guard().check_cooldown(e)?;
        }
        let b = make_request(c, e, &tool.backend, q, req, n)?;
        let mut_request = b.build().map_err(|_| Problem::Invalid)?;
        #[cfg(test)]
        let mut_request = {
            let mut r = mut_request;
            if !tool.fixtures.is_empty() {
                let base = tool.fixtures.get(&e).ok_or(Problem::Invalid)?;
                let mut url = base.clone();
                url.set_query(r.url().query());
                *r.url_mut() = url;
            }
            r
        };
        let started = Instant::now();
        let r = match c.execute(mut_request).await {
            Ok(resp) => response(resp).await,
            Err(_) => Err(Problem::Transport),
        };
        let elapsed = started.elapsed();
        // Some services return a fixed page regardless of the requested count.
        // Filter and deduplicate that page before applying the per-query hit cap.
        let result = r.and_then(|body| parse(e, &body, effective_locale(req, q), 48));
        drop(slot);
        match result {
            Ok((hits, backoff)) => {
                if let Some(d) = backoff {
                    guard().cool(e, d);
                } else {
                    guard().record_success(e, elapsed);
                }
                return Ok(hits);
            }
            Err(Problem::Temporary) if i == 0 && !e.paid() && e != Engine::Stack => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(err) => {
                guard().record_failure(e, &err);
                return Err(err);
            }
        }
    }
    Err(Problem::Temporary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use crate::tool::Tool;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::sync::CancellationToken;
    fn context(path: &std::path::Path) -> ToolContext {
        ToolContext {
            workspace: WorkspaceRoot::new(path).unwrap(),
            call_id: "search-fixture".into(),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }
    // Each handler is fixed, loopback-only and receives no real settings or credentials.
    async fn server(
        serves: Vec<(&'static str, String)>,
    ) -> (Url, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/test", listener.local_addr().unwrap())).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0; 8192];
                let _ = stream.read(&mut buf).await;
                let i = seen.fetch_add(1, Ordering::SeqCst);
                let (status, body) = &serves[i.min(serves.len() - 1)];
                if status == &"hang" {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                if status.starts_with("chunk") {
                    let _=stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await;
                    let block = vec![b'x'; 8192];
                    for _ in 0..205 {
                        if stream.write_all(b"2000\r\n").await.is_err()
                            || stream.write_all(&block).await.is_err()
                            || stream.write_all(b"\r\n").await.is_err()
                        {
                            break;
                        }
                    }
                    let _ = stream.write_all(b"0\r\n\r\n").await;
                } else {
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            }
        });
        (url, count, task)
    }
    fn fixture(backend: WebSearchBackend, routes: &[(Engine, Url)]) -> WebSearchTool {
        let mut tool =
            WebSearchTool::with_client_builder(backend, reqwest::Client::builder().no_proxy())
                .unwrap();
        tool.ledger = Arc::default();
        tool.fixtures = routes.iter().cloned().collect();
        tool
    }
    #[test]
    fn strict_scope_limits_locales_and_credentials() {
        let key = "not-a-real-key-001";
        for conf in [
            WebSearchBackend::Tavily {
                api_key: key.into(),
            },
            WebSearchBackend::Brave {
                api_key: key.into(),
            },
            WebSearchBackend::Searxng {
                base_url: "http://127.0.0.1:8888/base".into(),
            },
        ] {
            assert!(conf.is_configured());
            assert!(!format!("{conf:?}").contains(key));
            assert!(!format!("{:?}", WebSearchTool::with_backend(conf.clone())).contains(key));
            assert!(Request::parse(&json!({"query":"q","source":"wikipedia"}), &conf).is_err());
            assert_eq!(routing(&conf, "auto", "rust", false), [conf.engine()]);
        }
        assert!(
            !WebSearchBackend::Searxng {
                base_url: "https://user:password@example.org/?key=private".into()
            }
            .is_configured()
        );
        let b = WebSearchBackend::DuckDuckGo;
        let r = Request::parse(
            &json!({"queries":["Blue Sky"," BLUE   SKY ","wind"],"locale":"zh-cn","max_results":2}),
            &b,
        )
        .unwrap();
        assert_eq!(r.queries, ["Blue Sky", "wind"]);
        assert_eq!(r.locale.as_deref(), Some("zh-CN"));
        for v in [
            json!({"query":"q","queries":["a"]}),
            json!({"queries":["1","2","3","4"]}),
            json!({"query":"q","locale":"zh.example"}),
            json!({"query":"q","domain":"docs.rs/path"}),
            json!({"query":"q","max_results":16}),
        ] {
            assert!(Request::parse(&v, &b).is_err());
        }
        assert_eq!(
            routing(&b, "auto", "rust", true),
            [
                Engine::Bing,
                Engine::Ddg,
                Engine::Lite,
                Engine::BingCn,
                Engine::So360
            ]
        );
        let zh_route = routing(&b, "auto", "绿色 史莱姆 表情", false);
        assert_eq!(zh_route[0], Engine::BingCn);
        assert!(zh_route.contains(&Engine::So360));
        assert!(zh_route.contains(&Engine::Baidu));
        assert!(zh_route.contains(&Engine::Sogou));
        assert!(zh_route.contains(&Engine::Bing));
        assert!(zh_route.contains(&Engine::Ddg));
        assert!(zh_route.contains(&Engine::Yahoo));
        assert!(zh_route.contains(&Engine::Mojeek));

        // Health tracker promotes fastest reachable engine and skips unavailable ones.
        let mut ledger = Ledger::default();
        ledger.record_failure(Engine::BingCn, &Problem::Transport);
        ledger.record_success(Engine::So360, Duration::from_millis(120));
        ledger.record_success(Engine::Bing, Duration::from_millis(60));
        let (ordered, skipped) =
            ledger.order_and_filter(&[Engine::BingCn, Engine::So360, Engine::Bing, Engine::Ddg]);
        assert_eq!(ordered, [Engine::Bing, Engine::So360, Engine::Ddg]);
        assert_eq!(skipped, [Engine::BingCn]);
        assert_eq!(
            searx_endpoint("http://localhost:8811/root").unwrap().path(),
            "/root/search"
        );
    }
    #[test]
    fn rebuilding_registry_keeps_provider_and_operator_origin_timing() {
        let provider = || WebSearchBackend::Searxng {
            base_url: "http://127.0.0.1:18816/service".into(),
        };
        let a = WebSearchTool::with_backend(provider());
        a.ledger
            .lock()
            .unwrap()
            .cool(Engine::Searxng, Duration::from_secs(10));
        let b = WebSearchTool::with_backend(provider());
        assert!(matches!(
            b.ledger.lock().unwrap().delay(Engine::Searxng),
            Err(Problem::Cooling)
        ));
        let elsewhere = WebSearchTool::with_backend(WebSearchBackend::Searxng {
            base_url: "http://127.0.0.1:18817".into(),
        });
        assert!(!Arc::ptr_eq(&a.ledger, &elsewhere.ledger));
        let keyed = || {
            WebSearchTool::with_backend(WebSearchBackend::Brave {
                api_key: "test-key".into(),
            })
        };
        assert!(Arc::ptr_eq(&keyed().ledger, &keyed().ledger));
    }
    #[test]
    fn bounded_compressed_responses_and_shared_backoff() {
        use std::io::Write;
        for (s, good) in [
            (b"valid".to_vec(), true),
            (vec![b'x'; MAX_RESPONSE + 2], false),
        ] {
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(&s).unwrap();
            let data = z.finish().unwrap();
            let got = decode_body(data, "gzip");
            if good {
                assert_eq!(got.unwrap(), "valid");
            } else {
                assert!(matches!(got, Err(Problem::Size)));
            }
        }
        let mut ledger = Ledger::default();
        assert!(ledger.prevent_repeat("same").is_ok());
        assert!(ledger.prevent_repeat("SAME").is_err());
        assert_eq!(
            per_engine_backoff(Engine::Stack, &json!({"quota_remaining":0})),
            Some(Duration::from_secs(86400))
        );
    }
    #[test]
    fn typed_source_adapters_and_url_scope() {
        let fixtures = [
            (
                Engine::Wiby,
                r#"[{"Title":"Test", "URL":"https://example.com/", "Snippet":"A snippet", "Description":"A site"}]"#,
                "https://example.com/",
            ),
            (
                Engine::Lite,
                r#"<a class='result-link' href='https://example.com/r'>Example</a><td class='result-snippet'>Hi</td>"#,
                "https://example.com/r",
            ),
            (
                Engine::Wiki,
                r#"{"query":{"search":[{"title":"星","pageid":123,"snippet":"明亮"}]}}"#,
                "https://zh.wikipedia.org/?curid=123",
            ),
            (
                Engine::Crossref,
                r#"{"message":{"items":[{"title":["Ocean"],"URL":"https://doi.org/10.example/1","publisher":"Publisher"}]}}"#,
                "https://doi.org/10.example/1",
            ),
            (
                Engine::Github,
                r#"{"items":[{"full_name":"demo/repo","html_url":"https://github.com/demo/repo"}]}"#,
                "https://github.com/demo/repo",
            ),
            (
                Engine::Hn,
                r#"{"hits":[{"title":"Discussion","objectID":"42"}]}"#,
                "https://news.ycombinator.com/item?id=42",
            ),
            (
                Engine::Crates,
                r#"{"crates":[{"id":"example-crate","description":"A crate"}]}"#,
                "https://crates.io/crates/example-crate",
            ),
            (
                Engine::Stack,
                r#"{"items":[{"title":"Question","link":"https://stackoverflow.com/q/5"}],"backoff":7}"#,
                "https://stackoverflow.com/q/5",
            ),
        ];
        for (e, raw, url) in fixtures {
            let (h, backoff) = parse(e, raw, Some("zh-CN"), 4).unwrap();
            assert_eq!(h[0].url, url);
            if e == Engine::Stack {
                assert_eq!(backoff, Some(Duration::from_secs(7)));
            }
        }
        for e in [Engine::Ddg, Engine::Lite] {
            assert!(matches!(
                parse(e, "<form id='challenge-form'>", None, 6),
                Err(Problem::Denied)
            ));
        }
        let mk = |u: &str| WebSearchHit {
            url: u.into(),
            title: "title".into(),
            snippet: "x".repeat(600),
        };
        let hit = clean_hit(
            mk("https://sub.example.com/a?p=1&utm_source=x#f"),
            Some("example.com"),
        )
        .unwrap();
        assert_eq!(hit.url, "https://sub.example.com/a?p=1");
        assert_eq!(hit.snippet.chars().count(), 420);
        assert!(clean_hit(mk("https://notexample.com/a"), Some("example.com")).is_none());
        assert!(clean_hit(mk("file:///x"), None).is_none());
    }
    #[tokio::test]
    async fn approved_search_falls_back_labels_deduplicates_and_stops_at_first_success() {
        let (u, c1, t1) = server(vec![("403 Forbidden", "blocked".into())]).await;
        let (v,c2,t2)=server(vec![("200 OK",r#"{"query":{"search":[{"title":"Ocean tides","pageid":1},{"title":"Ocean duplicate tides","pageid":1},{"title":"Tides on Earth","pageid":2}]}}"#.into())]).await;
        let (z, c3, t3) = server(vec![("500 Error", "never needed".into())]).await;
        let tool = fixture(
            WebSearchBackend::DuckDuckGo,
            &[(Engine::Ddg, u), (Engine::Wiki, v), (Engine::Crossref, z)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let args = json!({"query":"Ocean tides","locale":"en-US"});
        let approval = tool.prepare(&args, &ctx).await.unwrap();
        assert!(matches!(
            approval,
            ToolPreparation::NeedsExecutionApproval { .. }
        ));
        assert_eq!(c1.load(Ordering::SeqCst), 0);
        let out = tool.execute(args.clone(), approval, &ctx).await.unwrap();
        assert!(
            !out.is_error
                && out.content.contains("Wikipedia")
                && out.content.contains("refused access")
        );
        assert_eq!(out.metadata.unwrap()["count"], 2);
        assert_eq!(
            (
                c1.load(Ordering::SeqCst),
                c2.load(Ordering::SeqCst),
                c3.load(Ordering::SeqCst)
            ),
            (1, 1, 0)
        );
        let approval = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args, approval, &ctx).await.unwrap();
        assert!(out.content.contains("cooldown"));
        assert_eq!(c1.load(Ordering::SeqCst), 1);
        assert_eq!(c3.load(Ordering::SeqCst), 0);
        for h in [t1, t2, t3] {
            h.abort();
        }
    }
    #[tokio::test]
    async fn queued_search_respects_another_turns_cooldown() {
        let (url, count, task) = server(vec![("429 Too Many Requests", String::new())]).await;
        let tool = fixture(WebSearchBackend::DuckDuckGo, &[(Engine::Wiby, url)]);
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let args = json!({"query":"Ocean tides", "source":"wiby"});
        let first = tool.prepare(&args, &ctx).await.unwrap();
        let second = tool.prepare(&args, &ctx).await.unwrap();
        let (first, second) = tokio::join!(
            biased;
            tool.execute(args.clone(), first, &ctx),
            tool.execute(args, second, &ctx)
        );
        assert!(first.unwrap().content.contains("rate limited"));
        assert!(second.unwrap().content.contains("cooldown"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        task.abort();
    }
    #[tokio::test]
    async fn fixed_page_results_are_filtered_before_the_batch_limit() {
        let (url, count, task) = server(vec![(
            "200 OK",
            json!({"results":[
                {"title":"Outside domain","url":"https://elsewhere.org/a"},
                {"title":"First","url":"https://example.org/one?utm_medium=link"},
                {"title":"Duplicate","url":"https://example.org/one#fragment"},
                {"title":"Second","url":"https://docs.example.org/two"}
            ]})
            .to_string(),
        )])
        .await;
        let tool = fixture(
            WebSearchBackend::Searxng {
                base_url: url.to_string(),
            },
            &[(Engine::Searxng, url)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let args = json!({"queries":["one","two"],"domain":"example.org","max_results":2});
        let prep = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args, prep, &ctx).await.unwrap();
        let groups: Value = serde_json::from_str(out.content.split_once('\n').unwrap().1).unwrap();
        assert_eq!(groups[0]["results"][0]["title"], "First");
        assert_eq!(groups[1]["results"][0]["title"], "Second");
        assert_eq!(out.metadata.unwrap()["count"], 2);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        task.abort();
    }
    #[tokio::test]
    async fn batched_queries_overlap_without_changing_result_order_or_contacting_fallbacks() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base =
            Url::parse(&format!("http://{}/search", listener.local_addr().unwrap())).unwrap();
        let peak = Arc::new(AtomicUsize::new(0));
        let seen_peak = peak.clone();
        let server = tokio::spawn(async move {
            let active = Arc::new(AtomicUsize::new(0));
            let mut handlers = tokio::task::JoinSet::new();
            for _ in 0..6 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let peak = seen_peak.clone();
                let active = active.clone();
                handlers.spawn(async move {
                    let mut buf=[0;8192]; let n=sock.read(&mut buf).await.unwrap();
                    let header=String::from_utf8_lossy(&buf[..n]);
                    let (q,delay)= if header.contains("first") {("first",500)} else if header.contains("second") {("second",280)} else {("third",240)};
                    peak.fetch_max(active.fetch_add(1,Ordering::SeqCst)+1,Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    let body=json!({"results":[{"title":q,"url":format!("https://example.org/{q}")}]}).to_string();
                    let response=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                    active.fetch_sub(1,Ordering::SeqCst);
                    sock.write_all(response.as_bytes()).await.unwrap();
                });
            }
            while let Some(r) = handlers.join_next().await {
                r.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let ctx = context(dir.path());
        let tool = fixture(
            WebSearchBackend::Searxng {
                base_url: base.to_string(),
            },
            &[(Engine::Searxng, base)],
        );
        let qs = ["first", "second", "third"];
        let now = std::time::Instant::now();
        for q in qs {
            let input = json!({"query":q});
            let prep = tool.prepare(&input, &ctx).await.unwrap();
            assert!(!tool.execute(input, prep, &ctx).await.unwrap().is_error);
        }
        let serial = now.elapsed();
        assert_eq!(peak.swap(0, Ordering::SeqCst), 1);
        let now = std::time::Instant::now();
        let input = json!({"queries":qs,"max_results":3});
        let prep = tool.prepare(&input, &ctx).await.unwrap();
        let out = tool.execute(input, prep, &ctx).await.unwrap();
        let parallel = now.elapsed();
        let results: Value = serde_json::from_str(out.content.split_once('\n').unwrap().1).unwrap();
        for (i, q) in qs.into_iter().enumerate() {
            assert_eq!(results[i]["query"], q);
            assert_eq!(results[i]["results"][0]["title"], q);
        }
        server.await.unwrap();
        assert!(peak.load(Ordering::SeqCst) >= 2);
        eprintln!(
            "three fixture queries: serial={serial:?}, batched={parallel:?}, peak={}",
            peak.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn independent_web_fallback_is_attributed_before_verticals() {
        let (u, c1, t1) = server(vec![("403 Forbidden", "no".into())]).await;
        let (v, c2, t2) = server(vec![(
            "200 OK",
            r#"[{"URL":"https://example.com/tides","Title":"Tides","Snippet":"About waves"}]"#
                .into(),
        )])
        .await;
        let (w, c3, t3) = server(vec![("500 Error", "must not be contacted".into())]).await;
        let t = fixture(
            WebSearchBackend::DuckDuckGo,
            &[(Engine::Ddg, u), (Engine::Wiby, v), (Engine::Wiki, w)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let args = json!({"query":"Ocean tides","max_results":2});
        let prep = t.prepare(&args, &ctx).await.unwrap();
        let out = t.execute(args, prep, &ctx).await.unwrap();
        assert!(
            !out.is_error
                && out.content.contains("Wiby (independent web)")
                && out.content.contains("https://wiby.me/")
        );
        assert_eq!(
            (
                c1.load(Ordering::SeqCst),
                c2.load(Ordering::SeqCst),
                c3.load(Ordering::SeqCst)
            ),
            (1, 1, 0)
        );
        for h in [t1, t2, t3] {
            h.abort();
        }
    }
    #[tokio::test]
    async fn search_retries_only_transient_free_requests_limits_stream_and_cancels() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let (u, count, h) = server(vec![
            ("503 Service Unavailable", "retry".into()),
            (
                "200 OK",
                r#"{"results":[{"title":"Example","url":"https://example.org/"}]}"#.into(),
            ),
        ])
        .await;
        let b = WebSearchBackend::Searxng {
            base_url: u.to_string(),
        };
        let tool = fixture(b, &[(Engine::Searxng, u)]);
        let args = json!({"query":"q"});
        let prep = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args.clone(), prep, &ctx).await.unwrap();
        assert!(!out.is_error);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        h.abort();
        for (status, cancel) in [
            ("chunk-too-large", false),
            ("hang", true),
            ("429 Too Many Requests\r\nRetry-After: 120", false),
            ("503 Unavailable", false),
        ] {
            let (u, count, h) = server(vec![(status, String::new())]).await;
            let key = "dummy-test-key";
            let tool = fixture(
                WebSearchBackend::Brave {
                    api_key: key.into(),
                },
                &[(Engine::Brave, u)],
            );
            let ctx = context(tmp.path());
            if cancel {
                let cancel = ctx.cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    cancel.cancel();
                });
            }
            let prep = tool.prepare(&args, &ctx).await.unwrap();
            let result = tool.execute(args.clone(), prep, &ctx).await;
            if cancel {
                assert!(matches!(result, Err(ToolError::Cancelled)));
            } else {
                let out = result.unwrap();
                assert!(out.is_error && !out.content.contains(key));
                if status.starts_with("chunk") {
                    assert!(out.content.contains("size limit"));
                }
                if status.starts_with("429") {
                    let prep = tool.prepare(&args, &ctx).await.unwrap();
                    let more = tool.execute(args.clone(), prep, &ctx).await.unwrap();
                    assert!(more.content.contains("cooldown"));
                }
            }
            assert_eq!(count.load(Ordering::SeqCst), 1);
            h.abort();
        }
    }
    #[test]
    fn multilingual_requests_and_narrow_indexes_use_real_scope() {
        let backend = WebSearchBackend::DuckDuckGo;
        let req = Request::parse(&json!({"query":"日本 VPS 廉价 价格"}), &backend).unwrap();
        let client = reqwest::Client::new();
        let q = &req.queries[0];
        let request = make_request(&client, Engine::Ddg, &backend, q, &req, 6)
            .unwrap()
            .build()
            .unwrap();
        let pairs = request.url().query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(pairs.get("q").unwrap().as_ref(), q.as_str());
        assert_eq!(pairs.get("kl").unwrap().as_ref(), "cn-zh");
        assert_eq!(ddg_locale("zh-TW").as_deref(), Some("tw-tzh"));
        assert_eq!(ddg_locale("ja-JP").as_deref(), Some("jp-jp"));
        assert_eq!(ddg_locale("en-GB").as_deref(), Some("uk-en"));
        assert!(!routing(&backend, "auto", q, false).contains(&Engine::Wiby));
        assert!(routing(&backend, "auto", "开源项目 GitHub", false).contains(&Engine::Github));
        assert!(!routing(&backend, "auto", "VPS pricing", false).contains(&Engine::Crossref));
        let (encoded, _, _) = encoding_rs::GBK.encode("搜索结果");
        assert_eq!(
            decode_body_charset(encoded.into_owned(), "identity", Some("gbk")).unwrap(),
            "搜索结果"
        );
    }

    #[tokio::test]
    async fn partial_batch_preserves_query_attribution_and_other_successes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base =
            Url::parse(&format!("http://{}/search", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            let mut handlers = tokio::task::JoinSet::new();
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                handlers.spawn(async move {
                    let mut bytes=[0;8192];
                    let n=sock.read(&mut bytes).await.unwrap();
                    let req=String::from_utf8_lossy(&bytes[..n]);
                    let body=if req.contains("q=missing") { r#"{"results":[]}"# }
                        else if req.contains("q=broken") { "not JSON" }
                        else { r#"{"results":[{"title":"Working reference","url":"https://example.org/ref"}]}"# };
                    let response=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                    sock.write_all(response.as_bytes()).await.unwrap();
                });
            }
            while let Some(result) = handlers.join_next().await {
                result.unwrap();
            }
        });
        let tool = fixture(
            WebSearchBackend::Searxng {
                base_url: base.to_string(),
            },
            &[(Engine::Searxng, base)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let input = json!({"queries":["missing","broken","working"],"max_results":3});
        let prep = tool.prepare(&input, &ctx).await.unwrap();
        let out = tool.execute(input, prep, &ctx).await.unwrap();
        let groups: Value = serde_json::from_str(out.content.split_once('\n').unwrap().1).unwrap();
        assert!(!out.is_error);
        assert_eq!(out.metadata.as_ref().unwrap()["status"], "partial");
        assert_eq!(out.metadata.as_ref().unwrap()["count"], 1);
        assert_eq!(groups[0]["status"], "no_results");
        assert_eq!(groups[1]["status"], "unavailable");
        assert_eq!(groups[2]["status"], "ok");
        assert_eq!(groups[2]["results"][0]["source"], "Configured SearXNG");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn empty_and_malformed_responses_are_not_success() {
        for (body, status) in [
            (r#"{"results":[]}"#, "no_results"),
            (r#"{"results":[{"unknown":"bad"}]}"#, "unavailable"),
            (
                "<html><form id='challenge-form'>verify you are human</form></html>",
                "unavailable",
            ),
        ] {
            let (url, count, task) = server(vec![("200 OK", body.to_owned())]).await;
            let tool = fixture(
                WebSearchBackend::Searxng {
                    base_url: url.to_string(),
                },
                &[(Engine::Searxng, url)],
            );
            let tmp = tempfile::tempdir().unwrap();
            let ctx = context(tmp.path());
            let input = json!({"query":"synthetic fixture"});
            let prep = tool.prepare(&input, &ctx).await.unwrap();
            let out = tool.execute(input, prep, &ctx).await.unwrap();
            assert!(out.is_error);
            assert_eq!(out.metadata.as_ref().unwrap()["status"], status);
            assert_eq!(count.load(Ordering::SeqCst), 1);
            task.abort();
        }
    }

    #[tokio::test]
    async fn off_topic_mixed_search_tries_lite_and_does_not_verify_a_price_from_snippets() {
        let (ddg, a, t1) = server(vec![(
            "200 OK",
            r#"<a class='result__a' href='https://noise.example.org/'>VPS 新加坡 月付价格</a>"#
                .into(),
        )])
        .await;
        let (lite,b,t2)=server(vec![("200 OK",r#"<a class='result-link' href='https://examplecorp.example.org/plans'>ExampleCorp Cloud plans</a>"#.into())]).await;
        let tool = fixture(
            WebSearchBackend::DuckDuckGo,
            &[(Engine::Ddg, ddg), (Engine::Lite, lite)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let args = json!({"query":"ExampleCorp新加坡VPS月付价格","max_results":1});
        let prep = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args, prep, &ctx).await.unwrap();
        assert!(
            !out.is_error
                && out
                    .content
                    .contains("search_reference_not_page_verification")
        );
        assert!(
            out.content
                .contains("https://examplecorp.example.org/plans")
                && !out.content.contains("noise.example.org")
        );
        assert_eq!((a.load(Ordering::SeqCst), b.load(Ordering::SeqCst)), (1, 1));
        t1.abort();
        t2.abort();
    }
    #[tokio::test]
    async fn html_format_fallback_does_not_evade_denial_and_noise_is_discarded() {
        let (ddg, ddg_calls, t1) = server(vec![(
            "200 OK",
            "<html>unrecognized response</html>".into(),
        )])
        .await;
        let (lite,lite_calls,t2)=server(vec![("200 OK",r#"<a HREF = 'https://example.com/vps?UTM_source=x' CLASS = result-link>VPS &#x4ef7;&#26684;</a><td class=result-snippet>VPS 服务</td>"#.into())]).await;
        let tool = fixture(
            WebSearchBackend::DuckDuckGo,
            &[(Engine::Ddg, ddg), (Engine::Lite, lite)],
        );
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let input = json!({"query":"VPS 价格","max_results":1});
        let prep = tool.prepare(&input, &ctx).await.unwrap();
        let out = tool.execute(input, prep, &ctx).await.unwrap();
        assert!(!out.is_error);
        assert!(out.content.contains("VPS 价格") && out.content.contains("DuckDuckGo Lite"));
        assert!(!out.content.contains("UTM_source"));
        assert_eq!(
            (
                ddg_calls.load(Ordering::SeqCst),
                lite_calls.load(Ordering::SeqCst)
            ),
            (1, 1)
        );
        t1.abort();
        t2.abort();

        let (ddg, a, t1) = server(vec![("200 OK", "<form id='challenge-form'>".into())]).await;
        let (lite, b, t2) = server(vec![("200 OK", "must not contact".into())]).await;
        let (wiby,c,t3)=server(vec![("200 OK",r#"[{"Title":"Unrelated childhood homepage","URL":"https://example.org/noise","Snippet":"Old hobby page"}]"#.into())]).await;
        let (wiki,d,t4)=server(vec![("200 OK",r#"{"query":{"search":[{"title":"Virtual private server VPS","pageid":123,"snippet":"VPS hosting guide"}]}}"#.into())]).await;
        let tool = fixture(
            WebSearchBackend::DuckDuckGo,
            &[
                (Engine::Ddg, ddg),
                (Engine::Lite, lite),
                (Engine::Wiby, wiby),
                (Engine::Wiki, wiki),
            ],
        );
        let args = json!({"query":"VPS hosting guide","max_results":3});
        let prep = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args, prep, &ctx).await.unwrap();
        assert!(!out.is_error && out.content.contains("Wikipedia"));
        assert!(!out.content.contains("childhood homepage"));
        assert_eq!(
            (
                a.load(Ordering::SeqCst),
                b.load(Ordering::SeqCst),
                c.load(Ordering::SeqCst),
                d.load(Ordering::SeqCst)
            ),
            (1, 0, 1, 1)
        );
        for handle in [t1, t2, t3, t4] {
            handle.abort();
        }
    }

    #[tokio::test]
    #[ignore = "manual, benign public search; normal tests never contact real services"]
    async fn public_live_native_auto_search() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = context(tmp.path());
        let tool = WebSearchTool::new();
        let args = json!({"query":"Voyager","max_results":3,"locale":"en-US"});
        let prep = tool.prepare(&args, &ctx).await.unwrap();
        let out = tool.execute(args, prep, &ctx).await.unwrap();
        let block = out.content.split_once('\n').unwrap().1;
        let v: Value = serde_json::from_str(block).unwrap();
        println!(
            "live native route: source={}, refs={}, attempts={}",
            v[0]["source"],
            out.metadata.unwrap()["count"],
            v[0]["attempts"]
        );
        assert!(v[0]["results"].as_array().is_some_and(|x| !x.is_empty()));
    }
}
