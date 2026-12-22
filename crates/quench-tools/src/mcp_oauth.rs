//! Authorization-code PKCE for user-configured HTTP MCP resources.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::{Client, Response, Url, header::HeaderValue, redirect::Policy};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Mutex,
    time::timeout,
};

use crate::{
    ToolError,
    mcp::{McpServerConfig, derive_pkce_s256},
};

const CALLBACK: &str = "/quench/oauth/callback";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_DOCUMENT: usize = 128 * 1024;

fn fail(message: &str) -> ToolError {
    ToolError::Execution(message.to_owned())
}

fn endpoint(url: &str, allow_local_http: bool) -> Result<Url, ToolError> {
    let url = Url::parse(url).map_err(|_| fail("Invalid MCP OAuth endpoint URL"))?;
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let local = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let private_literal = host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
        std::net::IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
        }
        std::net::IpAddr::V6(ip) => {
            ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.to_ipv4_mapped().is_some()
        }
    });
    if host.is_empty()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (!allow_local_http && (local || private_literal))
        || !(url.scheme() == "https" || (allow_local_http && local && url.scheme() == "http"))
    {
        return Err(fail(
            "MCP OAuth requires HTTPS, except on the loopback interface",
        ));
    }
    Ok(url)
}

fn well_known(base: &Url, name: &str, oidc: bool) -> Result<Url, ToolError> {
    let suffix = base.path().trim_end_matches('/');
    let path = if oidc {
        format!("{suffix}/.well-known/{name}")
    } else {
        format!("/.well-known/{name}{suffix}")
    };
    let mut result = base.clone();
    result.set_path(&path);
    result.set_query(None);
    Ok(result)
}

#[derive(Deserialize)]
struct ResourceMetadata {
    resource: String,
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Deserialize)]
struct ServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Registration {
    client_id: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    token_type: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

/// One browser sign-in, bound to a random loopback port and a one-time state.
pub struct McpOAuthLogin {
    listener: TcpListener,
    authorize: Url,
    redirect: Url,
    issuer: Url,
    resource: Url,
    token_endpoint: Url,
    client: Client,
    client_id: String,
    verifier: String,
    state: String,
}

/// An OAuth grant held only in memory. Callers must not serialize it to settings.
pub struct McpOAuthGrant {
    client: Client,
    client_id: String,
    resource: Url,
    token_endpoint: Url,
    tokens: Mutex<Tokens>,
    revoked: AtomicBool,
}

struct Tokens {
    bearer: HeaderValue,
    refresh: Option<String>,
    expires: Option<Instant>,
}

impl Tokens {
    fn fresh(response: TokenResponse, previous_refresh: Option<String>) -> Result<Self, ToolError> {
        if !response.token_type.eq_ignore_ascii_case("bearer") || response.access_token.is_empty() {
            return Err(fail("MCP OAuth returned an unsupported or missing token"));
        }
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", response.access_token))
            .map_err(|_| fail("MCP OAuth returned an invalid bearer token"))?;
        bearer.set_sensitive(true);
        Ok(Self {
            bearer,
            refresh: response
                .refresh_token
                .filter(|value| !value.is_empty())
                .or(previous_refresh),
            expires: response.expires_in.and_then(|seconds| {
                Instant::now().checked_add(Duration::from_secs(
                    seconds.saturating_sub(seconds.min(30) / 2),
                ))
            }),
        })
    }
}

fn random_secret() -> Result<String, ToolError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| fail("Could not generate secure MCP OAuth randomness"))?;
    Ok(hex::encode(bytes))
}

fn challenge_param(header: &str, key: &str) -> Option<String> {
    let (_, params) = header.split_once(' ')?;
    if !header[..header.find(' ')?].eq_ignore_ascii_case("bearer") {
        return None;
    }
    for pair in params.split(',') {
        let Some((name, value)) = pair.trim().split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(key) {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|inner| inner.strip_suffix('"'))
                .unwrap_or(value);
            if !value.is_empty() && !value.contains(['"', '\\']) {
                return Some(value.to_owned());
            }
        }
    }
    None
}

async fn document<T: DeserializeOwned>(mut response: Response) -> Result<T, ToolError> {
    let status = response.status();
    if !status.is_success() {
        return Err(fail(&format!(
            "MCP OAuth endpoint returned HTTP {}",
            status.as_u16()
        )));
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| fail("MCP OAuth response could not be read"))?
    {
        if data.len().saturating_add(chunk.len()) > MAX_DOCUMENT {
            return Err(fail("MCP OAuth response exceeded the size limit"));
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| fail("Invalid MCP OAuth response"))
}

async fn metadata<T: DeserializeOwned>(client: &Client, urls: &[Url]) -> Result<T, ToolError> {
    for url in urls {
        if let Ok(response) = client.get(url.clone()).send().await {
            if let Ok(value) = document(response).await {
                return Ok(value);
            }
        }
    }
    Err(fail("Could not discover MCP OAuth metadata"))
}

fn callback_code(redirect: &Url, issuer: &Url, state: &str, target: &str) -> Option<String> {
    if !target.starts_with('/') || target.starts_with("//") || target.contains('\\') {
        return None;
    }
    let received = redirect.join(target).ok()?;
    if received.origin() != redirect.origin()
        || received.path() != redirect.path()
        || received.fragment().is_some()
    {
        return None;
    }
    let mut actual_state = None;
    let mut code = None;
    let mut actual_issuer = None;
    for (key, value) in received.query_pairs() {
        match key.as_ref() {
            "state" if actual_state.is_none() => actual_state = Some(value),
            "code" if code.is_none() => code = Some(value),
            "iss" if actual_issuer.is_none() => actual_issuer = Some(value),
            "state" | "code" | "iss" | "error" => return None,
            _ => {}
        }
    }
    if actual_state.as_deref() != Some(state)
        || actual_issuer.is_some_and(|value| Url::parse(&value).ok().as_ref() != Some(issuer))
    {
        return None;
    }
    code.filter(|value| !value.is_empty() && value.len() <= 4096)
        .map(|v| v.into_owned())
}

impl McpOAuthLogin {
    /// Discovers the protected resource and opens a private loopback listener.
    /// With no configured client ID, dynamic registration is required.
    pub async fn begin(config: &McpServerConfig) -> Result<Self, ToolError> {
        let resource = config
            .url
            .as_deref()
            .ok_or_else(|| fail("OAuth requires an HTTP MCP server"))?;
        let initial = Url::parse(resource).map_err(|_| fail("Invalid MCP OAuth resource URL"))?;
        let local = initial.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        let resource = endpoint(resource, local)?;
        let client = Client::builder()
            .timeout(DISCOVERY_TIMEOUT)
            .redirect(Policy::none())
            .build()
            .map_err(|_| fail("Could not construct MCP OAuth HTTP client"))?;
        // Probe without configured headers, credentials, cookies, or a bearer token.
        let probe = client.post(resource.clone())
            .header("accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":crate::mcp::MCP_PROTOCOL_VERSION,
                "capabilities":{}, "clientInfo":{"name":"Quench","version":env!("CARGO_PKG_VERSION")}
            }}))
            .send().await.map_err(|_| fail("MCP OAuth resource could not be reached"))?;
        let challenges: Vec<_> = probe
            .headers()
            .get_all("www-authenticate")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        let advertised = challenges
            .iter()
            .find_map(|value| challenge_param(value, "resource_metadata"));
        let scope = challenges
            .iter()
            .find_map(|value| challenge_param(value, "scope"));
        let mut discovery = if let Some(advertised) = advertised {
            vec![endpoint(&advertised, local)?]
        } else {
            let scoped = well_known(&resource, "oauth-protected-resource", false)?;
            let root = Url::parse(&format!(
                "{}/.well-known/oauth-protected-resource",
                resource.origin().ascii_serialization()
            ))
            .map_err(|_| fail("Invalid MCP OAuth resource origin"))?;
            if scoped == root {
                vec![root]
            } else {
                vec![scoped, root]
            }
        };
        discovery.dedup();
        let metadata: ResourceMetadata = metadata(&client, &discovery).await?;
        if endpoint(&metadata.resource, local)? != resource {
            return Err(fail("MCP OAuth metadata refers to a different resource"));
        }
        let scope = scope.unwrap_or_else(|| metadata.scopes_supported.join(" "));
        let issuer = metadata
            .authorization_servers
            .first()
            .ok_or_else(|| fail("MCP OAuth resource did not declare an authorization server"))?;
        let issuer = endpoint(issuer, local)?;
        if issuer.query().is_some() {
            return Err(fail("MCP OAuth issuer URL cannot contain a query"));
        }
        let meta: ServerMetadata = self::metadata(
            &client,
            &[
                well_known(&issuer, "oauth-authorization-server", false)?,
                well_known(&issuer, "openid-configuration", false)?,
                well_known(&issuer, "openid-configuration", true)?,
            ],
        )
        .await?;
        if endpoint(&meta.issuer, local)? != issuer
            || !meta
                .code_challenge_methods_supported
                .as_ref()
                .is_some_and(|methods| methods.iter().any(|m| m == "S256"))
        {
            return Err(fail(
                "MCP OAuth issuer mismatch or missing PKCE S256 support",
            ));
        }
        let mut authorize = endpoint(&meta.authorization_endpoint, local)?;
        if authorize.query_pairs().any(|(name, _)| {
            matches!(
                name.as_ref(),
                "response_type"
                    | "client_id"
                    | "redirect_uri"
                    | "state"
                    | "code_challenge"
                    | "code_challenge_method"
                    | "resource"
                    | "scope"
            )
        }) {
            return Err(fail(
                "MCP OAuth authorize endpoint has conflicting parameters",
            ));
        }
        let token_endpoint = endpoint(&meta.token_endpoint, local)?;
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| fail("Could not open MCP OAuth loopback callback"))?;
        let port = listener
            .local_addr()
            .map_err(|_| fail("Could not read MCP OAuth callback port"))?
            .port();
        let redirect = Url::parse(&format!("http://127.0.0.1:{port}{CALLBACK}"))
            .map_err(|_| fail("Invalid MCP OAuth callback URL"))?;
        let client_id = if let Some(id) = config
            .oauth_client_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        {
            id.trim().to_owned()
        } else {
            let registration = meta.registration_endpoint.as_deref().ok_or_else(|| {
                fail("This server has no dynamic registration endpoint; set oauth_client_id in MCP settings")
            })?;
            let response = client.post(endpoint(registration, local)?).json(&json!({
                "client_name":"Quench", "redirect_uris":[redirect.as_str()],
                "token_endpoint_auth_method":"none", "grant_types":["authorization_code","refresh_token"],
                "response_types":["code"]
            })).send().await.map_err(|_| fail("MCP OAuth client registration failed"))?;
            document::<Registration>(response).await?.client_id
        };
        if client_id.is_empty() {
            return Err(fail("MCP OAuth registration returned no client ID"));
        }
        let pkce = derive_pkce_s256(&random_secret()?);
        let state = random_secret()?;
        authorize
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", redirect.as_str())
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", resource.as_str());
        if !scope.is_empty() {
            authorize.query_pairs_mut().append_pair("scope", &scope);
        }
        Ok(Self {
            listener,
            authorize,
            redirect,
            issuer,
            resource,
            token_endpoint,
            client,
            client_id,
            verifier: pkce.verifier,
            state,
        })
    }

    /// URL to open in the system browser, without logging it.
    pub fn authorization_url(&self) -> &str {
        self.authorize.as_str()
    }

    /// Waits for a matching authorization callback and exchanges its one-time code.
    pub async fn finish(self) -> Result<McpOAuthGrant, ToolError> {
        let code = timeout(LOGIN_TIMEOUT, self.wait_for_callback())
            .await
            .map_err(|_| fail("MCP OAuth sign-in timed out"))??;
        let response = self
            .client
            .post(self.token_endpoint.clone())
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &self.client_id),
                ("code", &code),
                ("redirect_uri", self.redirect.as_str()),
                ("code_verifier", &self.verifier),
                ("resource", self.resource.as_str()),
            ])
            .send()
            .await
            .map_err(|_| fail("MCP OAuth code exchange failed"))?;
        let tokens = Tokens::fresh(document(response).await?, None)?;
        Ok(McpOAuthGrant {
            client: self.client,
            client_id: self.client_id,
            resource: self.resource,
            token_endpoint: self.token_endpoint,
            tokens: Mutex::new(tokens),
            revoked: AtomicBool::new(false),
        })
    }

    async fn wait_for_callback(&self) -> Result<String, ToolError> {
        loop {
            let (mut browser, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| fail("MCP OAuth callback listener closed"))?;
            let result = timeout(Duration::from_secs(2), async {
                let mut line = Vec::new();
                // Drain the small header block so closing the socket does not reset the reply.
                let mut headers = Vec::new();
                while headers.len() < 8192 {
                    let byte = browser.read_u8().await.ok()?;
                    headers.push(byte);
                    if headers.ends_with(b"\r\n") && line.is_empty() {
                        line.extend_from_slice(&headers[..headers.len()-2]);
                    }
                    if headers.ends_with(b"\r\n\r\n") { break; }
                }
                let request = std::str::from_utf8(&line).ok()?;
                let mut fields = request.split_ascii_whitespace();
                let code = if fields.next() == Some("GET") {
                    fields.next().and_then(|target| callback_code(&self.redirect, &self.issuer, &self.state, target))
                } else { None };
                let (status, body) = if code.is_some() {
                    ("200 OK", "Authorization received. You can return to Quench.")
                } else {
                    ("400 Bad Request", "MCP authorization was not accepted. Return to Quench to retry.")
                };
                let message = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                let _ = browser.write_all(message.as_bytes()).await;
                code
            }).await;
            if let Ok(Some(code)) = result {
                return Ok(code);
            }
        }
    }
}

impl McpOAuthGrant {
    /// Stops any further use, including by sessions that retain an older tool registry.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    /// Checks that a connection is for the exact resource that authorized this grant.
    pub(crate) fn matches(&self, config: &McpServerConfig) -> bool {
        config
            .url
            .as_deref()
            .and_then(|url| Url::parse(url).ok())
            .as_ref()
            == Some(&self.resource)
    }

    /// Returns a fresh bearer token, refreshing when expired or rejected.
    pub(crate) async fn authorization(
        &self,
        rejected: Option<&HeaderValue>,
    ) -> Result<HeaderValue, ToolError> {
        let mut tokens = self.tokens.lock().await;
        if self.revoked.load(Ordering::Acquire) {
            return Err(fail("MCP OAuth sign-in required"));
        }
        let expired = tokens.expires.is_some_and(|at| Instant::now() >= at);
        if !expired && rejected != Some(&tokens.bearer) {
            return Ok(tokens.bearer.clone());
        }
        let refresh = tokens
            .refresh
            .as_deref()
            .ok_or_else(|| fail("MCP OAuth authorization expired; sign in again"))?;
        let response = self
            .client
            .post(self.token_endpoint.clone())
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", &self.client_id),
                ("refresh_token", refresh),
                ("resource", self.resource.as_str()),
            ])
            .send()
            .await
            .map_err(|_| fail("MCP OAuth refresh failed"))?;
        let next = Tokens::fresh(document(response).await?, Some(refresh.to_owned()))?;
        if self.revoked.load(Ordering::Acquire) {
            return Err(fail("MCP OAuth sign-in required"));
        }
        *tokens = next;
        Ok(tokens.bearer.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn validates_callback_destination_state_issuer_and_single_code() {
        let redirect = Url::parse("http://127.0.0.1:8080/quench/oauth/callback").unwrap();
        let issuer = Url::parse("https://issuer.example/").unwrap();
        assert_eq!(
            callback_code(
                &redirect,
                &issuer,
                "state",
                "/quench/oauth/callback?code=valid&state=state"
            )
            .as_deref(),
            Some("valid"),
        );
        for bad in [
            "https://other.example/?code=valid&state=state",
            "//other.example/quench/oauth/callback?code=valid&state=state",
            "/other?code=valid&state=state",
            "/quench/oauth/callback?code=valid",
            "/quench/oauth/callback?code=valid&state=wrong",
            "/quench/oauth/callback?code=one&code=two&state=state",
            "/quench/oauth/callback?code=valid&state=state&iss=https://wrong.example/",
        ] {
            assert_eq!(callback_code(&redirect, &issuer, "state", bad), None);
        }
    }

    #[tokio::test]
    async fn discovery_registration_callback_refresh_and_mcp_bearer_are_wired() {
        let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", fake.local_addr().unwrap());
        let resource = format!("{origin}/mcp");
        let server_base = origin.clone();
        let target = resource.clone();
        let server = tokio::spawn(async move {
            let mut registration_redirect = None;
            let mut state_validated = false;
            loop {
                let (stream, _) = fake.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut header = String::new();
                reader.read_line(&mut header).await.unwrap();
                let route = header.split_whitespace().nth(1).unwrap().to_owned();
                let mut length = 0;
                let mut bearer = None;
                loop {
                    header.clear();
                    reader.read_line(&mut header).await.unwrap();
                    if header == "\r\n" || header.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = header.trim().split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                        if name.eq_ignore_ascii_case("authorization") {
                            bearer = Some(value.trim().to_owned());
                        }
                    }
                }
                let mut payload = vec![0; length];
                reader.read_exact(&mut payload).await.unwrap();
                let body = String::from_utf8(payload).unwrap();
                let mut extra = String::new();
                let (status, output) = match route.as_str() {
                    "/mcp" if bearer.is_none() => {
                        extra = format!(
                            "WWW-Authenticate: Bearer resource_metadata=\"{server_base}/metadata\", scope=\"read\"\r\n"
                        );
                        ("401 Unauthorized", json!({}))
                    }
                    "/metadata" => (
                        "200 OK",
                        json!({
                            "resource":target, "authorization_servers":[server_base]
                        }),
                    ),
                    "/.well-known/oauth-authorization-server" => (
                        "200 OK",
                        json!({
                            "issuer":server_base, "authorization_endpoint":format!("{server_base}/authorize"),
                            "token_endpoint":format!("{server_base}/token"),
                            "registration_endpoint":format!("{server_base}/register"),
                            "code_challenge_methods_supported":["S256"]
                        }),
                    ),
                    "/register" => {
                        let data: serde_json::Value = serde_json::from_str(&body).unwrap();
                        assert_eq!(data["token_endpoint_auth_method"], "none");
                        registration_redirect =
                            data["redirect_uris"][0].as_str().map(str::to_owned);
                        ("201 Created", json!({"client_id":"test-public"}))
                    }
                    "/token" => {
                        let parsed = Url::parse(&format!("http://localhost/?{body}")).unwrap();
                        let form: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
                        assert_eq!(form["resource"], target);
                        assert_eq!(form["client_id"], "test-public");
                        if form["grant_type"] == "authorization_code" {
                            assert_eq!(
                                form["redirect_uri"],
                                registration_redirect.as_deref().unwrap()
                            );
                            assert_eq!(form["code"], "test-code");
                            assert_eq!(form["code_verifier"].len(), 64);
                            state_validated = true;
                            (
                                "200 OK",
                                json!({
                                    "access_token":"initial-token","token_type":"Bearer","refresh_token":"test-refresh"
                                }),
                            )
                        } else {
                            assert!(state_validated);
                            assert_eq!(form["grant_type"], "refresh_token");
                            assert_eq!(form["refresh_token"], "test-refresh");
                            (
                                "200 OK",
                                json!({"access_token":"replacement-token","token_type":"Bearer","expires_in":300}),
                            )
                        }
                    }
                    "/mcp" if bearer.as_deref() == Some("Bearer initial-token") => {
                        ("401 Unauthorized", json!({}))
                    }
                    "/mcp" if bearer.as_deref() == Some("Bearer replacement-token") => {
                        let request: serde_json::Value = serde_json::from_str(&body).unwrap();
                        if request["method"] == "notifications/initialized" {
                            ("202 Accepted", json!({}))
                        } else if request["method"] == "initialize" {
                            (
                                "200 OK",
                                json!({"jsonrpc":"2.0","id":request["id"],"result":{
                                    "protocolVersion":crate::mcp::MCP_PROTOCOL_VERSION, "capabilities":{"tools":{}},
                                    "serverInfo":{"name":"auth-test","version":"1"}
                                }}),
                            )
                        } else {
                            (
                                "200 OK",
                                json!({"jsonrpc":"2.0","id":request["id"],"result":{"tools":[]}}),
                            )
                        }
                    }
                    _ => panic!("unexpected mock route"),
                };
                let payload = output.to_string();
                let message = format!(
                    "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                reader
                    .get_mut()
                    .write_all(message.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let mut config = McpServerConfig::http(
            "test",
            &resource,
            [("Authorization", "Bearer dont-use-static")],
        );
        config.oauth_enabled = true;
        let login = McpOAuthLogin::begin(&config).await.unwrap();
        let authorize = Url::parse(login.authorization_url()).unwrap();
        let fields: HashMap<_, _> = authorize.query_pairs().into_owned().collect();
        assert_eq!(fields["resource"], resource);
        assert_eq!(fields["scope"], "read");
        assert_eq!(fields["code_challenge_method"], "S256");
        let mut callback = Url::parse(&fields["redirect_uri"]).unwrap();
        callback
            .query_pairs_mut()
            .append_pair("code", "test-code")
            .append_pair("state", &fields["state"]);
        let browser =
            tokio::spawn(async move { Client::new().get(callback).send().await.unwrap() });
        let grant = Arc::new(login.finish().await.unwrap());
        assert!(browser.await.unwrap().status().is_success());
        let grants = HashMap::from([("test".to_string(), grant.clone())]);
        let (connections, _, errors) =
            crate::mcp::connect_all_authenticated(&[config], &grants).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(connections.len(), 1);
        grant.revoke();
        assert!(connections[0].list_tools().await.is_err());
        server.abort();
    }
}
