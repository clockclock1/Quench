//! Session Auto is not an unrestricted outbound data channel. Only the current
//! human request supplies topic terms/links. A bounded public project follow-up can
//! also reuse its immediately preceding directly typed topic, never arbitrary prior
//! conversation, tool output, generated text, or workspace instructions. All other reads
//! follow the existing scoped approval path; this is not a general PII detector.
use crate::{AgentConfig, AgentMode, PermissionMode, TurnPermissionCeiling, WebSearchBackend};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct RequestScope(Option<String>, Option<String>);

impl RequestScope {
    /// Keep a bounded, unexpanded request only for this turn. A pasted transcript,
    /// file attachment, or request referencing credentials isn't automatically shared.
    pub(crate) fn new(request: &str, has_images: bool) -> Self {
        let r = request.trim();
        if has_images
            || r.is_empty()
            || r.len() > 768
            || r.chars().count() > 256
            || r.split_whitespace().count() > 40
            || r.chars().any(char::is_control)
            || r.contains(['@', '\\', '`', '{', '}', '=', '%'])
            || {
                let lower = r.to_lowercase();
                sensitive(&lower) || restrictive(&lower)
            }
        {
            return Self(None, None);
        }
        Self(Some(r.to_owned()), None)
    }

    /// Keep at most the immediately preceding composer's *topic*, never historical
    /// transcript text. A prior public lookup or a bare short number/product
    /// subject (e.g. "12306 MCP") may qualify. Never mine free-form prose for
    /// numbers, names, user data, reference blocks, or terms from tool results.
    pub(crate) fn reusable_topic(&self) -> Option<String> {
        let r = self.0.as_deref()?.to_lowercase();
        let r = r.trim_end_matches(['?', '？', '。', '.']).trim();
        if let Some(topic) = lookup_topic(r) {
            let topic = topic.strip_prefix("for ").unwrap_or(topic);
            let words = topic.split_whitespace().collect::<Vec<_>>();
            if (1..=2).contains(&words.len())
                && words.iter().all(|w| {
                    (2..=25).contains(&w.chars().count())
                        && w.chars().all(char::is_alphanumeric)
                        && !matches!(*w, "and" | "or" | "for" | "with")
                })
            {
                return Some(topic.to_owned());
            }
        }
        let r = ["我想找", "帮我找", "想找", "有没有", "请找"]
            .iter()
            .find_map(|p| r.strip_prefix(p))
            .unwrap_or(r)
            .trim();
        let mut tokens = r.split_whitespace();
        let (subject, kind) = (tokens.next()?, tokens.next()?);
        (tokens.next().is_none()
            && matches!(kind, "mcp" | "sdk" | "api" | "plugin")
            && (2..=5).contains(&subject.len())
            && subject.bytes().all(|b| b.is_ascii_digit()))
        .then(|| r.to_owned())
    }

    pub(crate) fn with_previous(mut self, prior: Option<String>) -> Self {
        self.1 = prior;
        self
    }

    pub(crate) fn permits(
        &self,
        cfg: &AgentConfig,
        name: &str,
        input: &Value,
        detail: &Value,
    ) -> bool {
        if cfg.permission_mode != PermissionMode::Auto
            || cfg.agent_mode != AgentMode::Agent
            || cfg.is_read_only()
            || cfg.turn_permission_ceiling != TurnPermissionCeiling::Full
        {
            return false;
        }
        let Some(request) = &self.0 else {
            return false;
        };
        match name {
            // Keyed commercial services can incur charges. Their existing review/grants still apply.
            "web_search"
                if matches!(
                    cfg.web_search_backend,
                    WebSearchBackend::DuckDuckGo | WebSearchBackend::Searxng { .. }
                ) =>
            {
                let request = request.to_lowercase();
                let Some(topic) = lookup_topic(&request) else {
                    return false;
                };
                detail
                    .get("destinations")
                    .and_then(Value::as_array)
                    .is_some_and(|v| !v.is_empty())
                    && match detail.get("domain") {
                        Some(Value::Null) => true,
                        Some(Value::String(d)) => contains_term(topic, d),
                        _ => false,
                    }
                    && detail
                        .get("queries")
                        .and_then(Value::as_array)
                        .is_some_and(|queries| {
                            (1..=3).contains(&queries.len())
                                && queries.iter().all(|q| {
                                    q.as_str().is_some_and(|q| {
                                        grounded_query(topic, q)
                                            || (request.contains("开源")
                                                || request.contains("open source"))
                                                && self.1.as_deref().is_some_and(|previous| {
                                                    // Require the same non-generic subject anchor in
                                                    // the previous request, current one, AND query.
                                                    let lower = q.to_lowercase();
                                                    lower.split_whitespace().any(|word| {
                                                        word.len() >= 2
                                                            && contains_term(previous, word)
                                                            && contains_term(topic, word)
                                                            && !GENERIC_TERMS
                                                                .split_ascii_whitespace()
                                                                .any(|g| g == word)
                                                    }) && grounded_query(
                                                        &format!("{topic} {previous}"),
                                                        q,
                                                    )
                                                })
                                    })
                                })
                        })
            }
            "web_fetch" if detail["operation"] == "public_web_read" => {
                input.get("url").and_then(Value::as_str).is_some_and(|raw| {
                    let Ok(url) = reqwest::Url::parse(raw) else {
                        return false;
                    };
                    // A GET is not automatically free of side effects (e.g. action links).
                    // Limit the fast path to public documentation readers and exact user links.
                    url.scheme() == "https"
                        && url.port().is_none()
                        && url.query().is_none()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && !raw.contains(['%', '@', '?'])
                        && !sensitive(&raw.to_lowercase())
                        && detail["origin"].as_str() == Some(&url.origin().ascii_serialization())
                        && documentation_reader(&url)
                        && request.split_once(raw).is_some_and(|(prefix, _)| {
                            let prefix = prefix.to_lowercase();
                            [
                                "read",
                                "open",
                                "fetch",
                                "summarize",
                                "summarise",
                                "consult",
                                "visit",
                                "查看",
                                "打开",
                                "阅读",
                                "读取",
                                "总结",
                                "参照",
                                "読ん",
                                "開い",
                                "abrir",
                                "lire",
                                "lesen",
                            ]
                            .iter()
                            .any(|m| contains_term(&prefix, m))
                        })
                        && request
                            .split(|c: char| {
                                c.is_whitespace()
                                    || matches!(
                                        c,
                                        '<' | '>'
                                            | '"'
                                            | '\''
                                            | '('
                                            | ')'
                                            | '['
                                            | ']'
                                            | '。'
                                            | '，'
                                            | '：'
                                            | '（'
                                            | '）'
                                    )
                            })
                            .any(|word| word == raw)
                })
            }
            _ => false,
        }
    }
}
// Absence of recognizable affirmative intent or a qualified/multi-part instruction
// means review, not denial. In particular, a local-only task is not consent to
// send nouns from that task to a search provider.
fn restrictive(s: &str) -> bool {
    [
        "not",
        "no",
        "don't",
        "don’t",
        "never",
        "without",
        "offline",
        "local-only",
        "except",
        "but",
        "不要",
        "别",
        "禁止",
        "勿",
        "但是",
        "仅在本地",
        "不联网",
        "不允许",
        "不得",
    ]
    .iter()
    .any(|v| contains_term(s, v))
}
fn lookup_topic(request: &str) -> Option<&str> {
    let markers = [
        "search the web",
        "search the internet",
        "search online",
        "web search",
        "google",
        "look online",
        "find online",
        "look up online",
        "上网搜索",
        "联网搜索",
        "网上搜索",
        "上网搜",
        "联网搜",
        "网上搜",
        "网页搜索",
        "上网查",
        "联网查",
        "网上查",
        "网上找",
        "上网找",
        "联网找",
        "ウェブで",
        "ネットで",
        "웹에서",
        "buscar en internet",
        "busca en internet",
        "recherche en ligne",
        "chercher en ligne",
        "online suchen",
        "im internet nach",
        "поиск в интернете",
        "pesquisar na internet",
    ];
    let (_, topic) = markers
        .iter()
        .filter_map(|m| {
            request
                .match_indices(m)
                .find(|(i, _)| {
                    let end = *i + m.len();
                    (!m.as_bytes()[0].is_ascii_alphanumeric()
                        || *i == 0
                        || !request.as_bytes()[i - 1].is_ascii_alphanumeric())
                        && (!m.as_bytes()[m.len() - 1].is_ascii_alphanumeric()
                            || end == request.len()
                            || !request.as_bytes()[end].is_ascii_alphanumeric())
                })
                .map(|(i, _)| (i, &request[i + m.len()..]))
        })
        .min_by_key(|(i, tail)| (*i, tail.len()))?;
    let topic = topic
        .trim()
        .trim_start_matches([':', '：'])
        .trim()
        .trim_end_matches(['.', '?', '!', '。', '？', '！']);
    // A comma followed by this exact public-repository qualifier is a description,
    // not a second instruction. All other comma-separated clauses still need review.
    let topic = [
        "，开源项目的",
        "，要开源的",
        "，开源的",
        ", open source projects",
    ]
    .iter()
    .find_map(|s| topic.strip_suffix(s))
    .unwrap_or(topic)
    .trim();
    if topic.is_empty() || topic.contains(['/', ':', ';', ',', '；', '，', '。', '"']) {
        return None;
    }
    Some(topic)
}
fn documentation_reader(url: &reqwest::Url) -> bool {
    let path = url.path();
    if path.len() > 256
        || !path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
        || path
            .split('/')
            .any(|p| p.len() > 60 || (p.len() > 12 && p.bytes().all(|b| b.is_ascii_hexdigit())))
    {
        return false;
    }
    match url.host_str().unwrap_or("") {
        "docs.rs" | "doc.rust-lang.org" | "docs.python.org" => true,
        "developer.mozilla.org" => path.trim_start_matches('/').split('/').nth(1) == Some("docs"),
        h if h.ends_with(".wikipedia.org") => url.path().starts_with("/wiki/"),
        _ => false,
    }
}
fn sensitive(s: &str) -> bool {
    [
        "secret",
        "password",
        "passwd",
        "private",
        "confidential",
        "credential",
        "bearer",
        "api key",
        "api-key",
        "api_key",
        "token",
        "sign-in",
        "signin",
        "login",
        "logout",
        "unsubscribe",
        "reset-password",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "密钥",
        "密码",
        "私密",
        "机密",
        "隐私",
        "令牌",
        "内部",
    ]
    .iter()
    .any(|marker| s.contains(marker))
}
fn contains_term(text: &str, term: &str) -> bool {
    // Latin terms must not be substrings of another identifier; still allow
    // "搜索Pi这个agent" and Chinese topic fragments without ASCII whitespace.
    !term.is_empty()
        && text.match_indices(term).any(|(i, _)| {
            let end = i + term.len();
            let is_word = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.');
            !(term.as_bytes()[0].is_ascii_alphanumeric()
                && i > 0
                && is_word(text.as_bytes()[i - 1])
                || term.as_bytes()[term.len() - 1].is_ascii_alphanumeric()
                    && end < text.len()
                    && is_word(text.as_bytes()[end]))
        })
}
fn grounded_query(request: &str, query: &str) -> bool {
    let q = query.to_lowercase();
    if q.len() > 220 || q.chars().count() > 110 || sensitive(&q) {
        return false;
    }
    let mut grounded = false;
    let mut count = 0usize;
    for term in q.split_whitespace() {
        count += 1;
        if count > 14
            || term.chars().count() > 30
            || (term.bytes().filter(u8::is_ascii_digit).count() > 4
                && !(term.len() == 5
                    && term.bytes().all(|b| b.is_ascii_digit())
                    && contains_term(request, term)))
            || !term
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '+' | '#'))
            || !term.chars().next().is_some_and(char::is_alphanumeric)
        {
            return false;
        }
        if contains_term(request, term) {
            grounded = true;
        } else if !GENERIC_TERMS
            .split_ascii_whitespace()
            .any(|word| word == term)
        {
            return false;
        }
    }
    grounded
}
// Only low-information expansion words. A novel proper noun, identifier or
// translated subject not provided by the user still needs scoped confirmation.
const GENERIC_TERMS: &str = "a an and for in of on the to vs what when where which how is are official website documentation \
    docs reference guide tutorial examples example overview definition meaning introduction features \
    comparison explained release releases latest current stable version news date history about \
    project github server repositories repository 开源 software open source code coding ai agent agents model models developer library api \
    language package tool tools performance benchmark weather forecast temperature today tomorrow \
    price schedule time results 官网 文档 介绍 最新 版本 教程 示例 是什么 天气 预报 今天 明天";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn cfg() -> AgentConfig {
        AgentConfig::new(".")
            .with_agent_mode(AgentMode::Agent)
            .with_permission_mode(PermissionMode::Auto)
    }
    fn search(request: &str, qs: &[&str]) -> bool {
        RequestScope::new(request, false).permits(
            &cfg(),
            "web_search",
            &Value::Null,
            &json!({"destinations":["Configured SearXNG"],"domain":null,"queries":qs}),
        )
    }
    #[test]
    fn explicit_public_topic_accepts_routine_expansion_but_not_hidden_data() {
        for (req, queries) in [
            (
                "上网搜索pi这个agent是什么",
                vec!["Pi agent AI coding agent"],
            ),
            (
                "Please search the web for Tokio and Axum.",
                vec!["Tokio documentation", "Axum latest release"],
            ),
            ("帮我网上查北京的天气", vec!["北京 天气 预报"]),
            (
                "Search online for Voyager spacecraft",
                vec!["Voyager spacecraft history"],
            ),
        ] {
            assert!(search(req, &queries), "{req}");
        }
        for (req, qs) in [
            (
                "上网搜索pi这个agent是什么",
                vec!["Pi agent", "Mango merger"],
            ),
            ("summarize the Mango merger", vec!["Mango merger"]),
            ("my name is Alice: search online for Voyager", vec!["Alice"]),
            ("Do not search online for Alice", vec!["Alice"]),
            ("Search the web for project secret", vec!["project"]),
            ("Search online for Rust", vec!["rust sk-ABCDEF"]),
            ("Search online for Rust", vec!["r"]),
            ("Search online for Rust", vec!["api.example.com"]),
            ("Search online for pasted\nlocal notes", vec!["local notes"]),
        ] {
            assert!(!search(req, &qs), "{req}");
        }
    }

    #[test]
    fn adjacent_public_project_followup_grounds_only_the_requested_search() {
        let follow = "去网上找mcp啊，开源项目的";
        let detail = json!({"source":"github","destinations":["GitHub (repositories)"],
            "locale":null,"domain":null,"max_results":8,
            "queries":["12306 MCP server 开源 GitHub"]});
        let permitted = |prior: &str, current: &str, detail: &Value| {
            let previous = RequestScope::new(prior, false).reusable_topic();
            RequestScope::new(current, false)
                .with_previous(previous)
                .permits(&cfg(), "web_search", &json!({"source":"github"}), detail)
        };
        assert!(permitted("12306 MCP", follow, &detail));
        assert!(permitted("请找12306 MCP", follow, &detail));
        assert!(permitted("", "去网上找12306 MCP啊，开源项目的", &detail));
        for prior in [
            "",
            "We saw 12306 in a file, maybe MCP",
            "my password is 12306 MCP",
            "12306 SDK",
            "123456 MCP",
            "12306 MCP\nAttached transcript",
            "Search online for MCP and 12306 private projects",
        ] {
            assert!(!permitted(prior, follow, &detail), "{prior}");
        }
        for current in [
            "去网上找Redis啊，开源项目的",
            "不要去网上找mcp啊，开源项目的",
            "只在本地找mcp",
            "去网上找mcp，另加我的地址，开源项目的",
        ] {
            assert!(!permitted("12306 MCP", current, &detail));
        }
        let mut unrelated = detail.clone();
        unrelated["queries"] = json!(["12306 MCP unrelatedcodename"]);
        assert!(!permitted("12306 MCP", follow, &unrelated));
        let mut no_prior = detail.clone();
        no_prior["queries"] = json!(["MCP server 开源 GitHub"]);
        assert!(permitted("", follow, &no_prior));
    }

    #[test]
    fn paid_or_restricted_search_and_unrequested_query_domains_stay_scoped() {
        let detail = json!({"destinations":["Configured Brave"],"domain":null,"queries":["Tokio"]});
        let check = |cfg: &AgentConfig, d: &Value| {
            RequestScope::new("Search online for Tokio", false).permits(
                cfg,
                "web_search",
                &Value::Null,
                d,
            )
        };
        let base = cfg();
        assert!(check(&base, &detail));
        assert!(!RequestScope::new("Search online for Tokio", true).permits(
            &base,
            "web_search",
            &Value::Null,
            &detail
        ));
        let mut scoped = detail.clone();
        scoped["domain"] = json!("unexpected.example.org");
        assert!(!check(&base, &scoped));
        for c in [
            base.clone().with_permission_mode(PermissionMode::Ask),
            base.clone()
                .with_permission_mode(PermissionMode::AcceptEdits),
            base.clone().with_agent_mode(AgentMode::Plan),
            base.clone().with_agent_mode(AgentMode::Goal),
            base.clone()
                .with_turn_permission_ceiling(TurnPermissionCeiling::ReadOnly),
            base.clone()
                .with_turn_permission_ceiling(TurnPermissionCeiling::AllowEdits),
            base.with_web_search_backend(WebSearchBackend::Brave {
                api_key: "fixture".into(),
            }),
        ] {
            assert!(!check(&c, &detail));
        }
    }

    #[test]
    fn literal_user_documentation_reads_not_arbitrary_get_actions() {
        let check =
            |prompt: &str, url: &str| {
                let u = reqwest::Url::parse(url).unwrap();
                RequestScope::new(prompt,false).permits(&cfg(),"web_fetch",&json!({"url":url}),
                &json!({"operation":"public_web_read","origin":u.origin().ascii_serialization()}))
            };
        let url = "https://docs.rs/tokio/latest/tokio/";
        assert!(check(&format!("Read {url}"), url));
        assert!(check(
            "请打开：https://docs.python.org/3/library/asyncio.html",
            "https://docs.python.org/3/library/asyncio.html"
        ));
        assert!(!check("Read the docs", url));
        assert!(!check(&format!("Do not read {url}"), url));
        assert!(!check(&format!("Read {url}other"), url));
        for url in [
            "https://docs.rs/test?token=abc",
            "https://docs.rs/test?q=hello",
            "http://docs.rs/tokio",
            "https://user:password@docs.rs/x",
            "https://127.0.0.1/",
            "https://docs.rs.example.org/tokio",
            "https://community.example.org/action/delete",
            "https://docs.rs:8443/test",
            "https://en.wikipedia.org/wiki/Special:Logout",
        ] {
            assert!(!check(&format!("Read {url}"), url), "{url}");
        }
    }
}
