//! HTML result parsers and redirect decoders for mainstream keyless web search engines.
//!
//! Uses `html5ever`'s tokenizer (same approach as `parse_duckduckgo_html`) so parsing never
//! depends on attribute order, quoting style, or entity spelling.

use super::{WebSearchHit, collapse_inline_whitespace};
use base64::Engine as _;
use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, EndTag, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer,
        states::RawKind,
    },
};

fn attr<'a>(attrs: &'a [html5ever::Attribute], name: &str) -> &'a str {
    attrs
        .iter()
        .find(|a| a.name.local.as_ref().eq_ignore_ascii_case(name))
        .map(|a| a.value.as_ref())
        .unwrap_or("")
}

fn has_class(class_attr: &str, needle: &str) -> bool {
    class_attr.split_whitespace().any(|c| c == needle)
}

/// Decodes Bing click-tracking links (`https://www.bing.com/ck/a?...&u=a1<base64url>`).
pub(super) fn decode_bing_redirect(href: &str) -> String {
    let trimmed = href.trim();
    if let Ok(parsed) = reqwest::Url::parse(trimmed)
        && parsed
            .host_str()
            .is_some_and(|h| h == "www.bing.com" || h == "cn.bing.com" || h == "bing.com")
        && parsed.path().starts_with("/ck/a")
        && let Some((_, u)) = parsed.query_pairs().find(|(k, _)| k == "u")
        && let Some(b64) = u.strip_prefix("a1")
        && let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(b64)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(b64))
        && let Ok(url) = String::from_utf8(bytes)
        && (url.starts_with("http://") || url.starts_with("https://"))
    {
        return url;
    }
    trimmed.to_string()
}

/// Decodes Yahoo redirect wrappers containing `/RU=<percent-encoded-url>/`.
pub(super) fn decode_yahoo_redirect(href: &str) -> String {
    let trimmed = href.trim();
    if let Some(pos) = trimmed.find("/RU=") {
        let rest = &trimmed[pos + 4..];
        let encoded = rest.split('/').next().unwrap_or(rest);
        if let Ok(decoded) = url_percent_decode(encoded)
            && (decoded.starts_with("http://") || decoded.starts_with("https://"))
        {
            return decoded;
        }
    }
    trimmed.to_string()
}

fn url_percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1]).ok_or(())?;
            let lo = hex_val(bytes[i + 2]).ok_or(())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Generic card-based HTML search parser using `html5ever`.
struct CardParser {
    hits: Vec<WebSearchHit>,
    max: usize,
    skip_raw: bool,
    /// Depth tracking inside one result card.
    card_tag: &'static str,
    card_depth: usize,
    /// Whether we are currently inside a heading (`h2` / `h3`) for title extraction.
    heading_tag: Option<&'static str>,
    heading_depth: usize,
    /// Capturing anchor text inside the heading (or explicit title class).
    in_title: bool,
    title_depth: usize,
    title_url: String,
    title_text: String,
    /// Capturing snippet text.
    in_snippet: bool,
    snippet_tag: String,
    snippet_depth: usize,
    snippet_text: String,
    /// Per-card accumulated values.
    cur_title: String,
    cur_url: String,
    cur_snippet: String,
    kind: CardKind,
}

#[derive(Clone, Copy)]
enum CardKind {
    Bing,
    So360,
    Baidu,
    Sogou,
    Mojeek,
    Yahoo,
}

impl CardParser {
    fn new(kind: CardKind, max: usize) -> Self {
        let card_tag = match kind {
            CardKind::Bing | CardKind::So360 | CardKind::Mojeek => "li",
            CardKind::Baidu | CardKind::Sogou | CardKind::Yahoo => "div",
        };
        Self {
            hits: Vec::new(),
            max,
            skip_raw: false,
            card_tag,
            card_depth: 0,
            heading_tag: None,
            heading_depth: 0,
            in_title: false,
            title_depth: 0,
            title_url: String::new(),
            title_text: String::new(),
            in_snippet: false,
            snippet_tag: String::new(),
            snippet_depth: 0,
            snippet_text: String::new(),
            cur_title: String::new(),
            cur_url: String::new(),
            cur_snippet: String::new(),
            kind,
        }
    }

    fn flush_card(&mut self) {
        self.finish_title();
        self.finish_snippet();
        let title = collapse_inline_whitespace(&self.cur_title);
        let url = self.cur_url.trim().to_string();
        let snippet = collapse_inline_whitespace(&self.cur_snippet);
        self.cur_title.clear();
        self.cur_url.clear();
        self.cur_snippet.clear();
        if !title.is_empty() && !url.is_empty() && self.hits.len() < self.max {
            self.hits.push(WebSearchHit {
                title,
                url,
                snippet,
            });
        }
    }

    fn finish_title(&mut self) {
        if self.in_title {
            self.in_title = false;
            let text = collapse_inline_whitespace(&self.title_text);
            if self.cur_title.is_empty() && !text.is_empty() && !self.title_url.is_empty() {
                self.cur_title = text;
                self.cur_url = std::mem::take(&mut self.title_url);
            }
            self.title_text.clear();
            self.title_url.clear();
        }
    }

    fn finish_snippet(&mut self) {
        if self.in_snippet {
            self.in_snippet = false;
            let text = collapse_inline_whitespace(&self.snippet_text);
            if self.cur_snippet.is_empty() && text.chars().count() >= 10 {
                self.cur_snippet = text;
            }
            self.snippet_text.clear();
            self.snippet_tag.clear();
        }
    }

    fn is_card_start(&self, name: &str, class: &str) -> bool {
        if name != self.card_tag {
            return false;
        }
        match self.kind {
            CardKind::Bing => has_class(class, "b_algo"),
            CardKind::So360 => has_class(class, "res-list"),
            CardKind::Baidu => has_class(class, "c-container") && has_class(class, "result"),
            CardKind::Sogou => has_class(class, "vrwrap") || has_class(class, "rb"),
            CardKind::Mojeek => has_class(class, "ob") || has_class(class, "result"),
            CardKind::Yahoo => has_class(class, "algo"),
        }
    }

    fn is_heading(&self, name: &str) -> bool {
        match self.kind {
            CardKind::Bing => name == "h2",
            CardKind::So360 | CardKind::Baidu | CardKind::Sogou | CardKind::Yahoo => name == "h3",
            CardKind::Mojeek => name == "h2",
        }
    }

    fn is_snippet_start(&self, name: &str, class: &str) -> bool {
        if !self.cur_snippet.is_empty() {
            return false;
        }
        match self.kind {
            CardKind::Bing => {
                name == "p"
                    && (has_class(class, "b_lineclamp2")
                        || has_class(class, "b_lineclamp3")
                        || has_class(class, "b_lineclamp4")
                        || class.is_empty())
            }
            CardKind::So360 => {
                has_class(class, "res-list-summary")
                    || has_class(class, "res-desc")
                    || (name == "p" && has_class(class, "res-desc"))
            }
            CardKind::Baidu => {
                has_class(class, "c-abstract")
                    || class.contains("content-right_")
                    || has_class(class, "c-span-last")
            }
            CardKind::Sogou => {
                has_class(class, "str-text-info")
                    || has_class(class, "ft")
                    || has_class(class, "space-txt")
            }
            CardKind::Mojeek => name == "p" && has_class(class, "s"),
            CardKind::Yahoo => has_class(class, "compText"),
        }
    }

    fn resolve_url(&self, attrs: &[html5ever::Attribute]) -> String {
        match self.kind {
            CardKind::Bing => decode_bing_redirect(attr(attrs, "href")),
            CardKind::So360 => {
                let direct = attr(attrs, "data-mdurl");
                if direct.starts_with("http://") || direct.starts_with("https://") {
                    direct.to_string()
                } else {
                    attr(attrs, "href").to_string()
                }
            }
            CardKind::Yahoo => decode_yahoo_redirect(attr(attrs, "href")),
            CardKind::Baidu | CardKind::Sogou | CardKind::Mojeek => attr(attrs, "href").to_string(),
        }
    }
}

impl TokenSink for CardParser {
    type Handle = ();
    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        match token {
            Token::TagToken(tag) => {
                let name = tag.name.as_ref();
                let start = tag.kind == StartTag;
                let end = tag.kind == EndTag;
                if matches!(name, "script" | "style" | "noscript") {
                    self.skip_raw = start;
                    if start {
                        return TokenSinkResult::RawData(if name == "script" {
                            RawKind::ScriptData
                        } else {
                            RawKind::Rawtext
                        });
                    }
                    return TokenSinkResult::Continue;
                }
                if self.skip_raw {
                    return TokenSinkResult::Continue;
                }
                if start {
                    let class = attr(&tag.attrs, "class");
                    if self.card_depth == 0 {
                        if self.is_card_start(name, class) {
                            self.card_depth = 1;
                        }
                        return TokenSinkResult::Continue;
                    }
                    if name == self.card_tag {
                        self.card_depth += 1;
                    }
                    if self.heading_tag.is_none() && self.is_heading(name) {
                        self.heading_tag = Some(match name {
                            "h2" => "h2",
                            _ => "h3",
                        });
                        self.heading_depth = 1;
                    } else if self.heading_tag == Some(name) {
                        self.heading_depth += 1;
                    }
                    if !self.in_title
                        && self.cur_title.is_empty()
                        && name == "a"
                        && (self.heading_tag.is_some()
                            || matches!(self.kind, CardKind::Mojeek) && has_class(class, "title"))
                    {
                        let url = self.resolve_url(&tag.attrs);
                        if url.starts_with("http://") || url.starts_with("https://") {
                            self.in_title = true;
                            self.title_depth = 1;
                            self.title_url = url;
                            self.title_text.clear();
                        }
                    } else if self.in_title && name == "a" {
                        self.title_depth += 1;
                    } else if !self.in_snippet
                        && self.heading_tag.is_none()
                        && !self.in_title
                        && self.is_snippet_start(name, class)
                    {
                        self.in_snippet = true;
                        self.snippet_tag = name.to_string();
                        self.snippet_depth = 1;
                        self.snippet_text.clear();
                    } else if self.in_snippet && name == self.snippet_tag {
                        self.snippet_depth += 1;
                    } else if self.in_snippet && name == "br" {
                        self.snippet_text.push(' ');
                    }
                } else if end && self.card_depth > 0 {
                    if self.in_title && name == "a" {
                        self.title_depth -= 1;
                        if self.title_depth == 0 {
                            self.finish_title();
                        }
                    }
                    if self.in_snippet && name == self.snippet_tag {
                        self.snippet_depth -= 1;
                        if self.snippet_depth == 0 {
                            self.finish_snippet();
                        }
                    }
                    if self.heading_tag == Some(name) {
                        self.heading_depth -= 1;
                        if self.heading_depth == 0 {
                            self.heading_tag = None;
                        }
                    }
                    if name == self.card_tag {
                        self.card_depth -= 1;
                        if self.card_depth == 0 {
                            self.flush_card();
                        }
                    }
                }
            }
            Token::CharacterTokens(text) if !self.skip_raw && self.card_depth > 0 => {
                if self.in_title {
                    self.title_text.push_str(&text);
                } else if self.in_snippet {
                    self.snippet_text.push_str(&text);
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn parse_cards(kind: CardKind, html: &str, max_results: usize) -> Vec<WebSearchHit> {
    let mut parser = CardParser::new(kind, max_results);
    let mut tok = Tokenizer::new(parser, Default::default());
    let mut input = BufferQueue::default();
    input.push_back(StrTendril::from(html));
    let _ = tok.feed(&mut input);
    tok.end();
    parser = tok.sink;
    if parser.card_depth > 0 {
        parser.flush_card();
    }
    parser.hits
}

pub(super) fn parse_bing_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::Bing, html, max_results)
}

pub(super) fn parse_so360_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::So360, html, max_results)
}

pub(super) fn parse_baidu_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::Baidu, html, max_results)
}

pub(super) fn parse_sogou_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::Sogou, html, max_results)
}

pub(super) fn parse_mojeek_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::Mojeek, html, max_results)
}

pub(super) fn parse_yahoo_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    parse_cards(CardKind::Yahoo, html, max_results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bing_so360_and_decodes_redirects() {
        let bing_html = r#"
            <ol id="b_results">
              <li class="b_algo">
                <h2><a href="https://rust-lang.org/zh-CN/"><strong>Rust</strong> 程序设计语言</a></h2>
                <div class="b_caption"><p class="b_lineclamp2">生产环境中的 Rust 快速、安全、跨平台。</p></div>
              </li>
              <li class="b_algo">
                <h2><a href="https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9kb2NzLnJzL3Rva2lvLw">Tokio Docs</a></h2>
                <div class="b_caption"><p>An asynchronous runtime for Rust programming.</p></div>
              </li>
            </ol>
        "#;
        let hits = parse_bing_html(bing_html, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Rust 程序设计语言");
        assert_eq!(hits[0].url, "https://rust-lang.org/zh-CN/");
        assert!(hits[0].snippet.contains("快速、安全"));
        assert_eq!(hits[1].url, "https://docs.rs/tokio/");

        let so_html = r#"
            <ul class="result">
              <li class="res-list" data-result-type="richsum">
                <h3 class="res-title"><a href="https://www.so.com/link?m=abc" data-mdurl="https://blog.csdn.net/example/1"><em>Rust</em>框架<em>Tokio</em></a></h3>
                <div class="res-rich"><span class="res-list-summary">Tokio是用Rust构建的高性能异步运行时。</span></div>
              </li>
            </ul>
        "#;
        let hits = parse_so360_html(so_html, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Rust框架Tokio");
        assert_eq!(hits[0].url, "https://blog.csdn.net/example/1");
        assert!(hits[0].snippet.contains("高性能异步运行时"));

        let yahoo_url = decode_yahoo_redirect(
            "https://r.search.yahoo.com/_ylt=123/RV=2/RE=1/RO=10/RU=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1/RK=2",
        );
        assert_eq!(yahoo_url, "https://example.com/a?b=1");
    }
}
