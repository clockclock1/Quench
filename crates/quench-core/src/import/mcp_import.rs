//! Additive, disabled-by-default MCP import. Discovery never executes or contacts a server.
use quench_tools::{McpServerConfig, mcp::is_valid_server_name};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 4 * 1024 * 1024;

/// Inactive candidates and safe diagnostics, suitable for review before persistence.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ExternalConfigImport {
    /// Valid servers. Review and explicit activation are separate actions.
    pub mcp_servers: Vec<McpServerConfig>,
    /// Files encountered, including files containing errors.
    pub sources: Vec<String>,
    /// Diagnostics omit commands, URL, header and environment values.
    pub issues: Vec<String>,
}

impl std::fmt::Debug for ExternalConfigImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalConfigImport")
            .field("servers", &self.mcp_servers.len())
            .field("sources", &self.sources.len())
            .field("issues", &self.issues.len())
            .finish()
    }
}
impl ExternalConfigImport {
    /// Never replace an existing server or a higher-priority candidate on name collision.
    pub fn retain_new(&mut self, existing: &[McpServerConfig]) {
        let mut seen: HashSet<_> = existing
            .iter()
            .map(|s| s.name.to_ascii_lowercase())
            .collect();
        self.mcp_servers.retain(|s| {
            let new = seen.insert(s.name.to_ascii_lowercase());
            if !new {
                self.issues.push(format!(
                    "{}: duplicate name; first configuration kept",
                    s.name
                ));
            }
            new
        });
    }
    fn failed(message: String) -> Self {
        Self {
            issues: vec![message],
            ..Default::default()
        }
    }
}

// Do not permit serde_json's implicit last-one-wins handling of duplicate keys.
fn unique_json(raw: &str) -> Result<Value, String> {
    use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
    #[derive(Clone, Copy)]
    struct Unique;
    impl<'de> DeserializeSeed<'de> for Unique {
        type Value = ();
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Unique {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "unique JSON keys")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
            let mut seen = HashSet::new();
            while let Some(k) = a.next_key::<String>()? {
                if !seen.insert(k) {
                    return Err(A::Error::custom("duplicate key"));
                }
                a.next_value_seed(self)?;
            }
            Ok(())
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
            while a.next_element_seed(self)?.is_some() {}
            Ok(())
        }
        fn visit_str<E: Error>(self, _: &str) -> Result<(), E> {
            Ok(())
        }
        fn visit_bool<E: Error>(self, _: bool) -> Result<(), E> {
            Ok(())
        }
        fn visit_i64<E: Error>(self, _: i64) -> Result<(), E> {
            Ok(())
        }
        fn visit_u64<E: Error>(self, _: u64) -> Result<(), E> {
            Ok(())
        }
        fn visit_f64<E: Error>(self, _: f64) -> Result<(), E> {
            Ok(())
        }
        fn visit_unit<E: Error>(self) -> Result<(), E> {
            Ok(())
        }
    }
    if raw.len() > MAX_BYTES {
        return Err("MCP file exceeds 4 MiB".into());
    }
    let raw = raw.trim().trim_start_matches('\u{feff}').trim();
    let err = |e: serde_json::Error| {
        let kind = if e.to_string().starts_with("duplicate key") {
            "duplicate key"
        } else {
            "invalid JSON"
        };
        format!("{kind} at line {}, column {}", e.line(), e.column())
    };
    let mut d = serde_json::Deserializer::from_str(raw);
    Unique
        .deserialize(&mut d)
        .and_then(|()| d.end())
        .map_err(err)?;
    serde_json::from_str(raw).map_err(err)
}

fn server(name: &str, spec: &Value) -> Result<McpServerConfig, &'static str> {
    if !is_valid_server_name(name) {
        return Err("rename using 1–32 ASCII letters, digits, '-' or '_'");
    }
    let o = spec.as_object().ok_or("entry must be an object")?;
    let local = o.contains_key("command");
    let remote = o.contains_key("url");
    if local == remote {
        return Err("provide exactly one of command or url");
    }
    let transports: Vec<_> = ["type", "transport", "transportType"]
        .iter()
        .filter_map(|k| o.get(*k))
        .collect();
    if transports.windows(2).any(|v| v[0] != v[1]) {
        return Err("conflicting transport selectors");
    }
    match transports.first().map(|v| v.as_str()) {
        None => {}
        Some(Some("stdio")) if local => {}
        Some(Some("http" | "streamable-http" | "streamableHttp" | "streamable_http")) if remote => {
        }
        Some(Some("sse")) => {
            return Err("legacy SSE is unsupported; supply a Streamable HTTP endpoint");
        }
        _ => return Err("type does not match stdio or Streamable HTTP"),
    }
    if o.keys().any(|k| {
        !matches!(
            k.as_str(),
            "type"
                | "transport"
                | "transportType"
                | "command"
                | "url"
                | "args"
                | "env"
                | "headers"
                | "enabled"
                | "disabled"
                | "description"
                | "disabled_tools"
                | "disabledTools"
                | "oauth_enabled"
                | "oauth_client_id"
                | "autoApprove"
                | "alwaysAllow"
                | "timeout"
        )
    }) {
        return Err("unsupported server options; remove or convert them before importing");
    }
    if ["enabled", "disabled", "oauth_enabled"]
        .iter()
        .any(|&k| o.get(k).is_some_and(|v| !v.is_boolean()))
    {
        return Err("enabled, disabled and oauth_enabled must be booleans");
    }
    let list = |k: &str| -> Result<Vec<String>, _> {
        o.get(k)
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|_| "args/disabled_tools must be an array of strings")
    };
    let map = |k: &str| -> Result<BTreeMap<String, String>, _> {
        o.get(k)
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|_| "env/headers must be an object of strings")
    };
    let mut cfg = if local {
        if o.contains_key("headers")
            || o.contains_key("oauth_client_id")
            || o.get("oauth_enabled") == Some(&Value::Bool(true))
        {
            return Err("HTTP credentials cannot be used for stdio");
        }
        let cmd = o["command"]
            .as_str()
            .map(str::trim)
            .ok_or("command must be a single executable name or path; pass arguments in args")?;
        let cmd = cmd
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(cmd);
        let mut c = McpServerConfig::new(name, cmd, list("args")?);
        c.env = map("env")?;
        if cmd.contains(['\0', '\n', '\r', '"'])
            || c.args.iter().any(|s| s.contains('\0'))
            || c.env
                .iter()
                .any(|(k, v)| k.is_empty() || k.contains(['\0', '=']) || v.contains('\0'))
        {
            return Err("invalid executable, argv or environment key/value");
        }
        c
    } else {
        if o.contains_key("args") || o.contains_key("env") {
            return Err("use headers, not args or env, for HTTP");
        }
        let url = o["url"]
            .as_str()
            .map(str::trim)
            .ok_or("url must be an absolute HTTP(S) URL")?;
        let headers = map("headers")?;
        let mut seen = HashSet::new();
        for (k, v) in &headers {
            if reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_err()
                || reqwest::header::HeaderValue::from_str(v).is_err()
                || !seen.insert(k.to_ascii_lowercase())
            {
                return Err("invalid or duplicate HTTP header");
            }
        }
        let mut c = McpServerConfig::http(name, url, headers);
        c.oauth_enabled = o
            .get("oauth_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        c.oauth_client_id = o
            .get("oauth_client_id")
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or("oauth_client_id must be a string")
            })
            .transpose()?;
        c
    };
    let unresolved = |s: &str| s.contains("\x24{");
    if unresolved(&cfg.command)
        || cfg.args.iter().any(|s| unresolved(s))
        || cfg.url.as_deref().is_some_and(unresolved)
        || cfg
            .env
            .values()
            .chain(cfg.headers.values())
            .any(|s| unresolved(s))
    {
        return Err("resolve external-client variable placeholders before importing");
    }
    if o.contains_key("disabled_tools") && o.contains_key("disabledTools") {
        return Err("specify disabled tools only once");
    }
    cfg.disabled_tools = list(if o.contains_key("disabledTools") {
        "disabledTools"
    } else {
        "disabled_tools"
    })?;
    cfg.disabled = true;
    cfg.validate()
        .map_err(|_| "invalid endpoint or executable")?;
    Ok(cfg)
}

/// Parses the MCP editor's argv field without invoking a shell or expanding variables.
/// A JSON string array is lossless on every platform. The short form treats double quotes
/// as grouping and follows the Windows backslash-before-quote rules; other backslashes
/// remain literal so pasted Windows paths are not corrupted.
pub fn parse_mcp_editor_args(raw: &str) -> Result<Vec<String>, &'static str> {
    let raw = raw.trim();
    if raw.starts_with('[') {
        return serde_json::from_str::<Vec<String>>(raw)
            .map_err(|_| "expected a JSON string array");
    }
    let mut args = Vec::new();
    let mut token = String::new();
    let mut chars = raw.chars().peekable();
    let (mut quoted, mut started) = (false, false);
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let count = 1 + std::iter::from_fn(|| chars.next_if_eq(&'\\')).count();
            if chars.peek() == Some(&'"') {
                chars.next();
                token.extend(std::iter::repeat_n('\\', count / 2));
                if count % 2 == 0 {
                    quoted = !quoted;
                } else {
                    token.push('"');
                }
            } else {
                token.extend(std::iter::repeat_n('\\', count));
            }
            started = true;
        } else if ch == '"' {
            quoted = !quoted;
            started = true;
        } else if ch.is_whitespace() && !quoted {
            if started {
                args.push(std::mem::take(&mut token));
                started = false;
            }
        } else {
            token.push(ch);
            started = true;
        }
    }
    if quoted {
        return Err("unmatched quote; use a JSON string array for literal quotes");
    }
    if started {
        args.push(token);
    }
    Ok(args)
}

/// Parses mcpServers/servers envelopes. Invalid entries never silently disappear.
pub fn preview_external_mcp_json(raw: &str) -> ExternalConfigImport {
    let root = match unique_json(raw) {
        Ok(v) => v,
        Err(e) => return ExternalConfigImport::failed(e),
    };
    let mut out = ExternalConfigImport::default();
    if let Some(entries) = root.as_array() {
        for (index, value) in entries.iter().enumerate() {
            match serde_json::from_value::<McpServerConfig>(value.clone()) {
                Ok(mut cfg) if cfg.validate().is_ok() => {
                    cfg.disabled = true;
                    out.mcp_servers.push(cfg);
                }
                _ => out
                    .issues
                    .push(format!("entry #{}: invalid MCP configuration", index + 1)),
            }
        }
        out.retain_new(&[]);
        return out;
    }
    let mut found = false;
    for key in ["mcpServers", "servers"] {
        let Some(v) = root.get(key) else { continue };
        found = true;
        let Some(table) = v.as_object() else {
            out.issues
                .push(format!("{key} must be an object of named servers"));
            continue;
        };
        for (i, (name, spec)) in table.iter().enumerate() {
            match server(name, spec) {
                Ok(c) => {
                    if spec.get("autoApprove").is_some() || spec.get("alwaysAllow").is_some() {
                        out.issues.push(format!("{name}: external approval grants not imported; Quench approvals still apply"));
                    }
                    if spec.get("timeout").is_some() {
                        out.issues.push(format!(
                            "{name}: using Quench transport timeout instead of external timeout"
                        ));
                    }
                    out.mcp_servers.push(c)
                }
                Err(err) => {
                    let label = if is_valid_server_name(name) {
                        name.to_owned()
                    } else {
                        format!("entry #{}", i + 1)
                    };
                    out.issues.push(format!("{label}: {err}"));
                }
            }
        }
    }
    if !found {
        out.issues
            .push("expected an object containing mcpServers or servers".into());
    }
    out.retain_new(&[]);
    out
}

/// Compatibility helper for callers needing only valid, inactive server configs.
pub fn parse_external_mcp_json(raw: &str) -> Vec<McpServerConfig> {
    preview_external_mcp_json(raw).mcp_servers
}

fn scan(paths: impl IntoIterator<Item = PathBuf>, explicit: bool) -> ExternalConfigImport {
    let mut out = ExternalConfigImport::default();
    for path in paths {
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("MCP JSON")
            .to_owned();
        let file = match std::fs::File::open(&path) {
            Err(e) if !explicit && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                out.issues.push(format!("{label}: cannot open file"));
                continue;
            }
            Ok(f) => f,
        };
        out.sources.push(path.display().to_string());
        let mut raw = String::new();
        if file
            .take(MAX_BYTES as u64 + 1)
            .read_to_string(&mut raw)
            .is_err()
        {
            out.issues.push(format!("{label}: cannot read UTF-8 JSON"));
            continue;
        }
        let mut next = preview_external_mcp_json(&raw);
        next.retain_new(&out.mcp_servers);
        out.mcp_servers.extend(next.mcp_servers);
        out.issues
            .extend(next.issues.into_iter().map(|i| format!("{label}: {i}")));
    }
    out
}

/// Preview one explicitly selected JSON file.
pub fn import_mcp_file(path: &Path) -> ExternalConfigImport {
    scan([path.to_owned()], true)
}

/// Preview workspace and user-level configurations in deterministic precedence order.
pub fn import_external_tool_configs(workspace: &Path) -> ExternalConfigImport {
    let mut paths = vec![
        workspace.join(".mcp.json"),
        workspace.join(".cursor/mcp.json"),
        workspace.join(".vscode/mcp.json"),
    ];
    if let Some(base) = directories::BaseDirs::new() {
        let home = base.home_dir();
        paths.extend([
            home.join(".claude.json"),
            home.join(".claude/settings.json"),
            home.join(".cursor/mcp.json"),
        ]);
        #[cfg(windows)]
        paths.extend([
            base.config_dir().join("Claude/claude_desktop_config.json"),
            base.config_dir().join("Code/User/mcp.json"),
        ]);
    }
    scan(paths, false)
}
