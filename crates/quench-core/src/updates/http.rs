//! Updater-scoped routing: automatic Windows proxy resolution is done for the
//! actual URL, including every redirect. No credentials are sent to mirrors.
use super::*;
use reqwest::{
    Client as HttpClient, StatusCode, Url,
    header::{ACCEPT, ACCEPT_ENCODING, IF_RANGE, LOCATION, RANGE},
};

pub(super) struct Client {
    base: HttpClient,
    #[cfg(windows)]
    auto: Option<super::windows_proxy::Resolver>,
}
#[cfg(test)]
impl From<HttpClient> for Client {
    fn from(base: HttpClient) -> Self {
        Self {
            base,
            #[cfg(windows)]
            auto: None,
        }
    }
}

fn build(proxy: Option<&NetworkProxyConfig>, timeout: Duration) -> Result<HttpClient, CoreError> {
    build_http_client_builder(proxy, Some(timeout))
        .map_err(|e| update_error(e.to_string()))?
        .connect_timeout(Duration::from_secs(6))
        .read_timeout(Duration::from_secs(20))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| update_error(e.without_url().to_string()))
}

pub(super) fn update_http_client(
    proxy: Option<&NetworkProxyConfig>,
    timeout: Duration,
) -> Result<Client, CoreError> {
    Ok(Client {
        base: build(proxy, timeout)?,
        #[cfg(windows)]
        auto: if proxy.is_none_or(|p| p.mode() == crate::config::NetworkProxyMode::System) {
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
            let resp = req
                .send()
                .await
                .map_err(|e| update_error(e.without_url().to_string()))?;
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
