//! Updater-scoped routing: automatic Windows proxy resolution is done for the
//! actual URL, including every redirect. No credentials are sent to mirrors.
use super::*;
use reqwest::{
    Client as HttpClient, StatusCode, Url,
    header::{ACCEPT, ACCEPT_ENCODING, IF_RANGE, LOCATION, RANGE},
};

pub(super) struct Client {
    base: HttpClient,
    /// Direct (`no_proxy`) client used first for public unauthenticated mirror hosts in `System`
    /// proxy mode so domestic mirrors bypass slow foreign proxy relays, falling back to the
    /// system proxy automatically if direct connection fails.
    direct_base: Option<HttpClient>,
    #[cfg(windows)]
    auto: Option<super::windows_proxy::Resolver>,
}
#[cfg(test)]
impl From<HttpClient> for Client {
    fn from(base: HttpClient) -> Self {
        Self {
            base,
            direct_base: None,
            #[cfg(windows)]
            auto: None,
        }
    }
}

fn build(proxy: Option<&NetworkProxyConfig>, timeout: Duration) -> Result<HttpClient, CoreError> {
    build_http_client_builder(proxy, Some(timeout))
        .map_err(|e| update_error(e.to_string()))?
        .connect_timeout(Duration::from_secs(6))
        .read_timeout(Duration::from_secs(12))
        .pool_max_idle_per_host(super::transfer::MAX_PARALLEL_WORKERS)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| update_error(e.without_url().to_string()))
}

pub(super) fn update_http_client(
    proxy: Option<&NetworkProxyConfig>,
    timeout: Duration,
) -> Result<Client, CoreError> {
    let system_mode = proxy.is_none_or(|p| p.mode() == crate::config::NetworkProxyMode::System);
    let direct_base = if system_mode {
        let direct_cfg = NetworkProxyConfig {
            direct: true,
            ..Default::default()
        };
        build(Some(&direct_cfg), timeout).ok()
    } else {
        None
    };
    Ok(Client {
        base: build(proxy, timeout)?,
        direct_base,
        #[cfg(windows)]
        auto: if system_mode {
            super::windows_proxy::Resolver::discover()
        } else {
            None
        },
    })
}

impl Client {
    async fn get_inner(
        &self,
        target: &str,
        range: Option<&str>,
        validator: Option<(&str, &str)>,
        metadata: bool,
        timeout: Duration,
    ) -> Result<Response, CoreError> {
        let source = Url::parse(target).map_err(|_| update_error("invalid update URL"))?;
        let mut url = source.clone();
        for _ in 0..=5 {
            let is_mirror = routes::MIRRORS.contains(&url.host_str().unwrap_or_default());
            let req_builder = |client: &HttpClient| {
                let mut req = client
                    .get(url.clone())
                    .header(ACCEPT_ENCODING, "identity")
                    .timeout(timeout);
                if metadata {
                    req = req.header(ACCEPT, "application/vnd.github+json");
                }
                if let Some(value) = range {
                    req = req.header(RANGE, value);
                    if let Some((origin, tag)) = validator
                        && origin == url.origin().ascii_serialization()
                    {
                        req = req.header(IF_RANGE, tag);
                    }
                }
                req
            };
            let direct_resp = if is_mirror && let Some(direct) = &self.direct_base {
                let direct_cap = if timeout <= Duration::from_secs(4) {
                    Duration::from_millis(1_800)
                } else {
                    Duration::from_secs(3)
                };
                tokio::time::timeout(direct_cap, req_builder(direct).send())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .filter(|r| r.status().is_success() || r.status().is_redirection())
            } else {
                None
            };
            let resp = if let Some(resp) = direct_resp {
                resp
            } else {
                #[cfg(not(windows))]
                let client = self.base.clone();
                #[cfg(windows)]
                let client = if let Some(resolver) = &self.auto
                    && let Some(route) = resolver.route(&url).await?
                {
                    build(Some(&route), timeout)?
                } else {
                    self.base.clone()
                };
                req_builder(&client)
                    .send()
                    .await
                    .map_err(|e| update_error(e.without_url().to_string()))?
            };
            if !matches!(
                resp.status(),
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            ) {
                return Ok(resp);
            }
            let next = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| url.join(v).ok())
                .ok_or_else(|| update_error("invalid update redirect"))?;
            if !routes::redirect_allowed(&source, &next) || !routes::redirect_allowed(&url, &next) {
                return Err(update_error("untrusted GitHub update redirect"));
            }
            url = next;
        }
        Err(update_error("too many update redirects"))
    }
    pub(super) async fn fetch_range(
        &self,
        url: &str,
        range: Option<&str>,
        validator: Option<(&str, &str)>,
        timeout: Duration,
    ) -> Result<Response, CoreError> {
        tokio::time::timeout(
            timeout,
            self.get_inner(url, range, validator, false, timeout),
        )
        .await
        .map_err(|_| update_error("update connection timed out"))?
    }
    pub(super) async fn fetch(
        &self,
        url: &str,
        range: Option<&str>,
        metadata: bool,
        timeout: Duration,
    ) -> Result<Response, CoreError> {
        tokio::time::timeout(timeout, self.get_inner(url, range, None, metadata, timeout))
            .await
            .map_err(|_| update_error("update connection timed out"))?
    }
}
