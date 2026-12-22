//! Let WinHTTP evaluate the current user's explicit PAC or WPAD settings. The
//! script never runs inside Quench. Environment and user overrides take priority.
use super::*;
use reqwest::Url;
use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, Mutex, OnceLock},
};
use tokio::sync::Semaphore;
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree},
    Networking::WinHttp::*,
};

/// WinHTTP allocates NUL-terminated UTF-16 strings with GlobalAlloc.
unsafe fn take_string(p: *mut u16) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut n = 0usize;
    // SAFETY: WinHTTP guarantees a terminated, readable string on success.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
    }
    let owned = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p, n)) };
    // SAFETY: This out parameter is uniquely owned and freed exactly once.
    unsafe {
        GlobalFree(p.cast());
    }
    Some(owned)
}
struct Session(*mut core::ffi::c_void);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

type Decision = Option<NetworkProxyConfig>;
pub(super) struct Resolver {
    script: Option<String>,
    cache: Mutex<HashMap<String, Decision>>,
    no_wpad: std::sync::atomic::AtomicBool,
}
impl Resolver {
    pub(super) fn discover() -> Option<Self> {
        if ["HTTPS_PROXY", "ALL_PROXY"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
        {
            return None;
        }
        let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
        // Reads local preferences; PAC discovery and evaluation below are blocking tasks.
        if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } == 0 {
            return None;
        }
        let script = unsafe { take_string(config.lpszAutoConfigUrl) }.filter(|s| !s.is_empty());
        unsafe {
            take_string(config.lpszProxy);
            take_string(config.lpszProxyBypass);
        }
        if script.is_none() && config.fAutoDetect == 0 {
            return None;
        }
        Some(Self {
            script,
            cache: Mutex::new(HashMap::new()),
            no_wpad: false.into(),
        })
    }
    pub(super) async fn route(&self, url: &Url) -> Result<Decision, CoreError> {
        // Route by destination and path; GitHub asset-CDN queries can contain
        // ephemeral signatures. Never disclose those tokens to an enterprise PAC.
        let mut url = url.clone();
        url.set_query(None);
        url.set_fragment(None);
        if self.no_wpad.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(None);
        }
        if let Ok(cache) = self.cache.lock()
            && let Some(r) = cache.get(url.as_str())
        {
            return Ok(r.clone());
        }
        static LIMIT: OnceLock<Arc<Semaphore>> = OnceLock::new();
        let limit = LIMIT.get_or_init(|| Arc::new(Semaphore::new(4))).clone();
        let script = self.script.clone();
        let target = url.to_string();
        let work = async move {
            let permit = limit
                .acquire_owned()
                .await
                .map_err(|_| update_error("system proxy resolver unavailable"))?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                resolve(&target, script.as_deref())
            })
            .await
            .map_err(|_| update_error("system proxy resolver stopped"))?
        };
        let decision = match tokio::time::timeout(Duration::from_secs(5), work).await {
            Ok(result) => result?,
            // No explicit PAC was configured; fall back to the OS manual proxy / bypass
            // preferences when an optional WPAD discovery cannot complete in time.
            Err(_) if self.script.is_none() => None,
            Err(_) => return Err(update_error("Windows automatic proxy lookup timed out")),
        };
        if decision.is_none() && self.script.is_none() {
            self.no_wpad
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(url.to_string(), decision.clone());
        }
        Ok(decision)
    }
}
fn proxy_from_list(list: &str) -> Result<String, CoreError> {
    let values = list
        .split([';', ' '])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let raw = values
        .iter()
        .find_map(|s| {
            s.split_once('=')
                .and_then(|(k, v)| k.eq_ignore_ascii_case("https").then_some(v))
        })
        .or_else(|| values.iter().copied().find(|s| !s.contains('=')))
        .ok_or_else(|| update_error("Windows returned no HTTPS-capable proxy address"))?;
    let normalized = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let url = Url::parse(&normalized)
        .map_err(|_| update_error("Windows returned an invalid proxy address"))?;
    if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        || url.host_str().is_none()
        || url.path() != "/" && !url.path().is_empty()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(update_error(
            "Windows returned an unsupported proxy address",
        ));
    }
    Ok(url.to_string())
}
fn resolve(target: &str, pac: Option<&str>) -> Result<Decision, CoreError> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let url = wide(target);
    let script = pac.map(wide);
    let h = unsafe {
        WinHttpOpen(
            ptr::null(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if h.is_null() {
        return Err(update_error("Windows could not initialize proxy detection"));
    }
    let session = Session(h);
    unsafe {
        WinHttpSetTimeouts(session.0, 3000, 3000, 3000, 3000);
    }
    let mut settings = WINHTTP_AUTOPROXY_OPTIONS::default();
    if let Some(script) = &script {
        settings.dwFlags = WINHTTP_AUTOPROXY_CONFIG_URL;
        settings.lpszAutoConfigUrl = script.as_ptr();
    } else {
        settings.dwFlags = WINHTTP_AUTOPROXY_AUTO_DETECT;
        settings.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    // Leave fAutoLogonIfChallenged false: do not send Windows login credentials to PAC hosts.
    let mut info = WINHTTP_PROXY_INFO::default();
    if unsafe { WinHttpGetProxyForUrl(session.0, url.as_ptr(), &mut settings, &mut info) } == 0 {
        let code = unsafe { GetLastError() };
        if pac.is_none() && code == ERROR_WINHTTP_AUTODETECTION_FAILED {
            return Ok(None);
        }
        return Err(update_error(format!(
            "Windows automatic proxy lookup failed ({code})"
        )));
    }
    let proxy = unsafe { take_string(info.lpszProxy) };
    let bypass = unsafe { take_string(info.lpszProxyBypass) };
    match info.dwAccessType {
        WINHTTP_ACCESS_TYPE_NO_PROXY => Ok(Some(NetworkProxyConfig {
            direct: true,
            ..Default::default()
        })),
        WINHTTP_ACCESS_TYPE_NAMED_PROXY => {
            let proxy = proxy_from_list(proxy.as_deref().unwrap_or_default())?;
            let mut bypass = bypass.unwrap_or_default().replace(';', ",");
            if let Ok(env) = std::env::var("NO_PROXY") {
                bypass.push(',');
                bypass.push_str(&env);
            }
            Ok(Some(NetworkProxyConfig {
                enabled: true,
                url: proxy,
                no_proxy: bypass,
                direct: false,
            }))
        }
        _ => Err(update_error("unsupported Windows automatic proxy decision")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Exercises the actual Windows resolver. Optional on build hosts that disable
    /// the WinHTTP AutoProxy service; never contacts a public URL or changes OS settings.
    #[tokio::test]
    #[ignore = "requires Windows WinHTTP AutoProxy service"]
    async fn loopback_pac_uses_os_resolver() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/proxy.pac", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let script = "function FindProxyForURL(url, host) { return 'PROXY 127.0.0.1:34567'; }";
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}",
                    script.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        let answer = tokio::time::timeout(
            Duration::from_secs(15),
            tokio::task::spawn_blocking(move || {
                resolve("https://quench-proxy-test.invalid/path", Some(&url))
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap();
        server.abort();
        assert_eq!(answer.url, "http://127.0.0.1:34567/");
    }
    #[test]
    fn extracts_https_proxy_from_winhttp_response() {
        assert_eq!(
            proxy_from_list("http=p1:80;https=p2:8080").unwrap(),
            "http://p2:8080/"
        );
        assert_eq!(
            proxy_from_list("proxy.local:3128").unwrap(),
            "http://proxy.local:3128/"
        );
        assert!(proxy_from_list("file:///etc").is_err());
    }
}
