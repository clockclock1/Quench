//! GUI-free contract for the embedded browser panel.
//!
//! The panel itself lives in `quench-ui` (it needs a real window handle), but every
//! piece of policy that can be tested without a window lives here: address
//! normalisation, host-window geometry math and the navigation history stack.
//!
//! Splitting it this way keeps the desktop crate free of untested branch logic and
//! honours the `AGENTS.md` topology — `quench-core` never depends on a GUI crate.

use std::fmt;
use std::path::Path;

/// Scheme assumed when the user types a bare host such as `example.com`.
pub const DEFAULT_BROWSER_SCHEME: &str = "https://";

/// Longest address the panel accepts before refusing to navigate.
pub const MAX_BROWSER_ADDRESS_CHARS: usize = 8_192;

/// Smallest host rectangle the embedded web view will be laid out into.
///
/// WebView2 refuses (or renders uselessly) below a few pixels, so the panel keeps a
/// floor instead of collapsing to zero while the drawer animates open.
pub const MIN_BROWSER_HOST_EDGE_PX: i32 = 1;

/// Navigation history for one browser panel.
///
/// Back/forward semantics match a browser: pushing a new entry drops the forward
/// branch, and the current entry is always the last one on the back stack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserHistory {
    back: Vec<String>,
    forward: Vec<String>,
    current: Option<String>,
}

impl BrowserHistory {
    /// Creates an empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// The address currently shown, if the panel has ever navigated.
    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// Records a navigation to `address`, dropping any forward entries.
    pub fn push(&mut self, address: impl Into<String>) {
        self.forward.clear();
        if let Some(previous) = self.current.replace(address.into()) {
            self.back.push(previous);
        }
    }

    /// Whether {@link Self::back} would move anywhere.
    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// Whether {@link Self::forward} would move anywhere.
    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Steps back one entry, returning the address to load.
    pub fn back(&mut self) -> Option<String> {
        let previous = self.back.pop()?;
        if let Some(current) = self.current.replace(previous.clone()) {
            self.forward.push(current);
        }
        Some(previous)
    }

    /// Steps forward one entry, returning the address to load.
    pub fn forward(&mut self) -> Option<String> {
        let next = self.forward.pop()?;
        if let Some(current) = self.current.replace(next.clone()) {
            self.back.push(current);
        }
        Some(next)
    }

    /// Number of entries behind the current one (test/diagnostic helper).
    pub fn back_len(&self) -> usize {
        self.back.len()
    }

    /// Number of entries ahead of the current one (test/diagnostic helper).
    pub fn forward_len(&self) -> usize {
        self.forward.len()
    }
}

/// Why an address could not be turned into a navigable URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserAddressError {
    /// The address was blank once trimmed.
    Empty,
    /// The address exceeded [`MAX_BROWSER_ADDRESS_CHARS`].
    TooLong,
    /// The scheme is present but not one the panel will load.
    UnsupportedScheme(String),
}

impl fmt::Display for BrowserAddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the address bar is empty"),
            Self::TooLong => write!(
                f,
                "the address is longer than {MAX_BROWSER_ADDRESS_CHARS} characters"
            ),
            Self::UnsupportedScheme(scheme) => write!(
                f,
                "the `{scheme}` scheme cannot be loaded in the browser panel; use http, https, or local file:///"
            ),
        }
    }
}

impl std::error::Error for BrowserAddressError {}

/// Turns user input from the address bar into a URL the panel can load.
///
/// Accepts `https://…`, `http://…`, local `file:///…` URLs, direct local file paths such as
/// `C:\vibecode\pelican-bike.html`, `about:blank`, and bare hosts such as `example.com/docs` or
/// `localhost:3000` (which get [`DEFAULT_BROWSER_SCHEME`] prepended).
/// Dangerous or remote schemes (`javascript:`, `data:`, `file://remote-host/...`, slashless
/// `file:C:/...`, …) are rejected rather than silently rewritten.
pub fn normalize_browser_address(raw: &str) -> Result<String, BrowserAddressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BrowserAddressError::Empty);
    }
    if trimmed.chars().count() > MAX_BROWSER_ADDRESS_CHARS {
        return Err(BrowserAddressError::TooLong);
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".to_string());
    }
    if let Some(file_url) = windows_drive_path_to_file_url(trimmed) {
        return Ok(file_url);
    }

    match scheme_of(trimmed) {
        Some(scheme) => {
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
                Ok(trimmed.to_string())
            } else if scheme.eq_ignore_ascii_case("file") {
                normalize_local_file_url(trimmed)
                    .ok_or(BrowserAddressError::UnsupportedScheme(scheme))
            } else {
                Err(BrowserAddressError::UnsupportedScheme(scheme))
            }
        }
        None => Ok(format!("{DEFAULT_BROWSER_SCHEME}{trimmed}")),
    }
}

/// Converts a local filesystem path into a canonical `file:///` URL suitable for WebView2 / WRY.
///
/// Strips Windows extended-length `\\?\` prefixes and percent-encodes spaces and non-ASCII
/// characters so local HTML/SVG files open directly without needing an HTTP server.
pub fn path_to_file_url(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    if raw.contains('\0') {
        return None;
    }
    let simplified = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    if let Some(url) = windows_drive_path_to_file_url(simplified) {
        return Some(url);
    }
    reqwest::Url::from_file_path(Path::new(simplified))
        .ok()
        .map(String::from)
}

/// Returns `true` when `address` is a well-formed local `file:///` (or `file://localhost/...`)
/// URL without remote UNC hosts, empty paths, or control characters.
pub fn is_safe_local_file_url(address: &str) -> bool {
    if address.is_empty()
        || address.chars().count() > MAX_BROWSER_ADDRESS_CHARS
        || address.chars().any(char::is_control)
    {
        return false;
    }
    let Some((scheme, rest)) = address.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("file") || rest.is_empty() {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(address) else {
        return false;
    };
    let local_host = matches!(parsed.host_str(), None | Some("") | Some("localhost"));
    local_host && parsed.path().len() > 1
}

fn normalize_local_file_url(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("file") || rest.is_empty() {
        return None;
    }
    let normalized = format!("file://{}", rest.replace('\\', "/"));
    let parsed = reqwest::Url::parse(&normalized).ok()?;
    let result = parsed.to_string();
    is_safe_local_file_url(&result).then_some(result)
}

fn windows_drive_path_to_file_url(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) {
        return None;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        let slashed = path.replace('\\', "/");
        let candidate = format!("file:///{slashed}");
        let parsed = reqwest::Url::parse(&candidate).ok()?;
        let result = parsed.to_string();
        return is_safe_local_file_url(&result).then_some(result);
    }
    None
}

/// Validate an explicitly linked web URL without converting relative links,
/// local paths, browser schemes, or embedded credentials into navigation.
pub fn explicit_web_link(raw: &str) -> Option<String> {
    if raw.len() > MAX_BROWSER_ADDRESS_CHARS || raw.chars().any(char::is_control) {
        return None;
    }
    let (scheme, _) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let url = reqwest::Url::parse(raw).ok()?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url.into())
}

/// Returns the URL scheme (`https`, `file`, …) when `text` opens with one.
///
/// Two shapes are deliberately *not* schemes:
///
/// * a Windows drive letter such as `C:\src`, because rewriting it would silently turn a
///   path into a `c:` URL; and
/// * `host:port` such as `localhost:3425`, which shares the `word:` shape but is really a
///   bare host with a port number. Only `scheme://…` is treated as an explicit scheme.
fn scheme_of(text: &str) -> Option<String> {
    let colon = text.find(':')?;
    if colon == 0 || colon > 32 {
        return None;
    }
    let candidate = &text[..colon];
    let mut chars = candidate.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    let rest = &text[colon + 1..];
    // A single letter immediately followed by a path separator is a drive letter.
    if candidate.len() == 1 && rest.starts_with(['\\', '/']) {
        return None;
    }
    // `host:port` is a bare address, not a scheme; a scheme is either followed by `//` or
    // is one we recognise as dangerous and must refuse rather than prefix with https.
    if !rest.starts_with("//") && !is_refused_scheme(candidate) {
        return None;
    }
    Some(candidate.to_string())
}

/// Schemes the panel refuses even without the `//` that a real URL would carry.
///
/// `javascript:alert(1)` has the same `word:` shape as `localhost:3425`, so without this
/// list the scheme guard would be bypassed by simply omitting the slashes.
fn is_refused_scheme(candidate: &str) -> bool {
    const REFUSED: &[&str] = &[
        "javascript",
        "data",
        "vbscript",
        "file",
        "blob",
        "filesystem",
        "chrome",
        "edge",
        "about",
        "ms-appx",
    ];
    REFUSED
        .iter()
        .any(|known| candidate.eq_ignore_ascii_case(known))
}
/// Screen-space rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BrowserHostRect {
    /// Left edge in screen coordinates.
    pub x: i32,
    /// Top edge in screen coordinates.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

impl BrowserHostRect {
    /// Builds a rect, clamping width/height to [`MIN_BROWSER_HOST_EDGE_PX`].
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width: width.max(MIN_BROWSER_HOST_EDGE_PX),
            height: height.max(MIN_BROWSER_HOST_EDGE_PX),
        }
    }

    /// Whether the rect covers at least one usable pixel of area.
    pub fn is_usable(&self) -> bool {
        self.width >= MIN_BROWSER_HOST_EDGE_PX && self.height >= MIN_BROWSER_HOST_EDGE_PX
    }
}

/// Converts a panel rectangle measured in logical points inside the app window into
/// the physical screen rectangle the child web-view window must occupy.
///
/// * `window_origin` — the app window's top-left corner in physical screen pixels.
/// * `panel_origin` / `panel_size` — the panel slot in logical points, relative to the
///   window's client area.
/// * `scale` — the window's scale factor (`2.0` at 200 %).
///
/// Rounds outward so a fractional panel never leaves a transparent seam, and floors the
/// result at [`MIN_BROWSER_HOST_EDGE_PX`].
pub fn browser_host_rect(
    window_origin: (i32, i32),
    panel_origin: (f32, f32),
    panel_size: (f32, f32),
    scale: f32,
) -> BrowserHostRect {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let to_px = |point: f32| -> i32 {
        if point.is_finite() {
            (point * scale).round() as i32
        } else {
            0
        }
    };
    BrowserHostRect::new(
        window_origin
            .0
            .saturating_add(to_px(panel_origin.0.max(0.0))),
        window_origin
            .1
            .saturating_add(to_px(panel_origin.1.max(0.0))),
        to_px(panel_size.0.max(0.0)),
        to_px(panel_size.1.max(0.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicked_web_links_are_explicit_and_credential_free() {
        assert_eq!(
            explicit_web_link("https://example.test/a#b").as_deref(),
            Some("https://example.test/a#b")
        );
        assert_eq!(
            explicit_web_link("http://127.0.0.1:3456/").as_deref(),
            Some("http://127.0.0.1:3456/")
        );
        for address in [
            "README.md",
            "//example.test",
            "about:blank",
            "file:///tmp/report",
            "javascript:alert(1)",
            "https://user:secret@example.test/",
            "https://a.test/\n",
        ] {
            assert!(
                explicit_web_link(address).is_none(),
                "unexpected web link: {address:?}"
            );
        }
    }

    #[test]
    fn bare_hosts_get_https() {
        assert_eq!(
            normalize_browser_address("example.com").as_deref(),
            Ok("https://example.com")
        );
        assert_eq!(
            normalize_browser_address("  localhost:3425/v1  ").as_deref(),
            Ok("https://localhost:3425/v1")
        );
    }

    #[test]
    fn explicit_http_and_https_survive_untouched() {
        assert_eq!(
            normalize_browser_address("http://127.0.0.1:3425/").as_deref(),
            Ok("http://127.0.0.1:3425/")
        );
        assert_eq!(
            normalize_browser_address("HTTPS://Example.COM/A").as_deref(),
            Ok("HTTPS://Example.COM/A")
        );
        assert_eq!(
            normalize_browser_address("about:blank").as_deref(),
            Ok("about:blank")
        );
    }

    #[test]
    fn blank_and_oversized_addresses_are_refused() {
        assert_eq!(
            normalize_browser_address("   "),
            Err(BrowserAddressError::Empty)
        );
        let long = "a".repeat(MAX_BROWSER_ADDRESS_CHARS + 1);
        assert_eq!(
            normalize_browser_address(&long),
            Err(BrowserAddressError::TooLong)
        );
    }

    #[test]
    fn unsafe_schemes_are_refused_instead_of_rewritten() {
        assert_eq!(
            normalize_browser_address("javascript:alert(1)"),
            Err(BrowserAddressError::UnsupportedScheme("javascript".into()))
        );
        assert_eq!(
            normalize_browser_address("file://evil.example/share/a.html"),
            Err(BrowserAddressError::UnsupportedScheme("file".into()))
        );
        assert_eq!(
            normalize_browser_address("file:///"),
            Err(BrowserAddressError::UnsupportedScheme("file".into()))
        );
    }

    #[test]
    fn local_file_urls_and_windows_drive_paths_open_directly() {
        assert_eq!(
            normalize_browser_address("file:///C:/vibecode/pelican-bike.html").as_deref(),
            Ok("file:///C:/vibecode/pelican-bike.html")
        );
        assert_eq!(
            normalize_browser_address("file:///C:\\vibecode\\pelican-bike.html").as_deref(),
            Ok("file:///C:/vibecode/pelican-bike.html")
        );
        assert_eq!(
            normalize_browser_address("C:\\vibecode\\pelican-bike.html").as_deref(),
            Ok("file:///C:/vibecode/pelican-bike.html")
        );
        assert_eq!(
            normalize_browser_address("file:///tmp/demo.html").as_deref(),
            Ok("file:///tmp/demo.html")
        );
        assert!(is_safe_local_file_url(
            "file:///C:/vibecode/pelican-bike.html"
        ));
        assert!(!is_safe_local_file_url("file://remote-host/share/a.html"));
        assert!(!is_safe_local_file_url("file:C:/Windows/win.ini"));
    }

    #[test]
    fn slashless_dangerous_schemes_stay_refused() {
        // Regression: relaxing `host:port` to a bare address must not reopen this bypass.
        assert_eq!(
            normalize_browser_address("javascript:alert(1)"),
            Err(BrowserAddressError::UnsupportedScheme("javascript".into()))
        );
        assert_eq!(
            normalize_browser_address("DATA:text/html,<script>1</script>"),
            Err(BrowserAddressError::UnsupportedScheme("DATA".into()))
        );
        assert_eq!(
            normalize_browser_address("file:C:/Windows/win.ini"),
            Err(BrowserAddressError::UnsupportedScheme("file".into()))
        );
        // …while a genuine host:port still navigates.
        assert_eq!(
            normalize_browser_address("127.0.0.1:3425/v1").as_deref(),
            Ok("https://127.0.0.1:3425/v1")
        );
    }

    #[test]
    fn history_back_forward_matches_browser_semantics() {
        let mut history = BrowserHistory::new();
        assert!(!history.can_go_back());
        history.push("https://a.test");
        assert_eq!(history.current(), Some("https://a.test"));
        history.push("https://b.test");
        assert_eq!(history.current(), Some("https://b.test"));
        assert_eq!(history.back().as_deref(), Some("https://a.test"));
        assert!(history.can_go_forward());
        assert_eq!(history.forward().as_deref(), Some("https://b.test"));
        assert!(!history.can_go_forward());
    }

    #[test]
    fn pushing_after_back_drops_the_forward_branch() {
        let mut history = BrowserHistory::new();
        history.push("https://a.test");
        history.push("https://b.test");
        let _ = history.back();
        history.push("https://c.test");
        assert_eq!(history.forward_len(), 0);
        assert!(!history.can_go_forward());
        assert_eq!(history.back().as_deref(), Some("https://a.test"));
    }

    #[test]
    fn host_rect_converts_points_to_screen_pixels() {
        let rect = browser_host_rect((100, 50), (12.5, 8.0), (360.0, 640.0), 2.0);
        assert_eq!(
            rect,
            BrowserHostRect {
                x: 125,
                y: 66,
                width: 720,
                height: 1280
            }
        );
    }

    #[test]
    fn host_rect_keeps_a_minimum_edge_and_rejects_nonsense_scale() {
        let rect = browser_host_rect((0, 0), (0.0, 0.0), (0.0, 0.0), 1.0);
        assert_eq!(rect.width, MIN_BROWSER_HOST_EDGE_PX);
        assert_eq!(rect.height, MIN_BROWSER_HOST_EDGE_PX);
        assert!(rect.is_usable());

        // A NaN/zero scale falls back to 1.0 instead of producing a garbage rect.
        let fallback = browser_host_rect((0, 0), (10.0, 10.0), (20.0, 30.0), 0.0);
        assert_eq!((fallback.width, fallback.height), (20, 30));
    }
}
