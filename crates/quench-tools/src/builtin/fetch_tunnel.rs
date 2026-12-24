//! Explicitly address-pinned tunnel through a trusted, configured proxy.
//! Never send a hostname as a CONNECT/SOCKS destination. Proxy credentials are
//! used only on the proxy hop. The origin TLS handshake validates the original
//! hostname against the same public trust roots as the ordinary reader.
use super::{error, host, public_address, route_error};
use crate::error::ToolError;
use hyper_util::{client::proxy::matcher::Intercept, rt::TokioIo};
use reqwest::{Response, Url};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}
type Stream = Box<dyn Transport>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

async fn tls(stream: Stream, hostname: &str) -> Result<Stream, ToolError> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Match the reader's reqwest/rustls Ring TLS stack and trust roots; Ring does not
    // yet offer a post-quantum key exchange. Keep this allowance local.
    #[allow(deprecated)]
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| error("Unable to configure TLS."))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(hostname.to_owned())
        .map_err(|_| error("Invalid TLS server name."))?;
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await
        .map_err(|_| {
            route_error(
                "web_fetch_proxy_tls",
                "TLS verification on the pinned proxy route failed.",
            )
        })?;
    Ok(Box::new(stream))
}

async fn http_connect(
    stream: &mut Stream,
    destination: SocketAddr,
    proxy: &Intercept,
) -> Result<(), ToolError> {
    let authority = destination.to_string();
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    let failed = || {
        route_error(
            "web_fetch_proxy_connection",
            "The configured proxy connection failed.",
        )
    };
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| failed())?;
    if let Some(auth) = proxy.basic_auth() {
        stream
            .write_all(b"Proxy-Authorization: ")
            .await
            .map_err(|_| failed())?;
        stream
            .write_all(auth.as_bytes())
            .await
            .map_err(|_| failed())?;
        stream.write_all(b"\r\n").await.map_err(|_| failed())?;
    }
    stream.write_all(b"\r\n").await.map_err(|_| failed())?;
    stream.flush().await.map_err(|_| failed())?;
    // Deliberately do not read beyond the proxy headers into the tunneled
    // transport. A bounded single-byte parser is appropriate for this one
    // narrow handshake; the origin uses Hyper's hardened HTTP parser.
    let mut headers = Vec::with_capacity(512);
    while !headers.ends_with(b"\r\n\r\n") {
        if headers.len() >= 16 * 1024 {
            return Err(route_error(
                "web_fetch_proxy_refused",
                "The proxy returned oversized CONNECT headers.",
            ));
        }
        headers.push(stream.read_u8().await.map_err(|_| failed())?);
    }
    let status = headers.split(|b| *b == b'\n').next().unwrap_or_default();
    let code = std::str::from_utf8(status).ok().and_then(|line| {
        let mut parts = line.split_ascii_whitespace();
        if !matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
            return None;
        }
        parts.next()?.parse::<u16>().ok()
    });
    match code {
        Some(200..=299) => Ok(()),
        Some(407) => Err(route_error(
            "web_fetch_proxy_auth",
            "The configured proxy requires authentication or rejected its saved credentials.",
        )),
        _ => Err(route_error(
            "web_fetch_proxy_refused",
            "The configured proxy did not accept a numeric-address CONNECT tunnel.",
        )),
    }
}

async fn connect(proxy: &Intercept, destination: SocketAddr) -> Result<Stream, ToolError> {
    if !public_address(destination.ip()) || destination.port() == 0 {
        return Err(error(
            "The tunnel destination is not a validated public address.",
        ));
    }
    let uri = proxy.uri();
    let scheme = uri.scheme_str().unwrap_or_default();
    let hostname = uri
        .host()
        .ok_or_else(|| {
            route_error(
                "web_fetch_proxy_unsupported",
                "The configured proxy endpoint is invalid.",
            )
        })?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let port = uri.port_u16().unwrap_or(match scheme {
        "http" => 80,
        "https" => 443,
        "socks5" => 1080,
        _ => {
            return Err(route_error(
                "web_fetch_proxy_unsupported",
                "This proxy protocol cannot enforce locally validated public addresses.",
            ));
        }
    });
    let failed = || {
        route_error(
            "web_fetch_proxy_connection",
            "The configured proxy connection failed.",
        )
    };
    let tcp = tokio::net::TcpStream::connect((hostname, port))
        .await
        .map_err(|_| failed())?;
    if scheme == "socks5" {
        let result = if let Some((user, pass)) = proxy.raw_auth() {
            tokio_socks::tcp::Socks5Stream::connect_with_password_and_socket(
                tcp,
                destination,
                user,
                pass,
            )
            .await
        } else {
            tokio_socks::tcp::Socks5Stream::connect_with_socket(tcp, destination).await
        };
        let socks = result.map_err(|_| {
            route_error(
                "web_fetch_proxy_refused",
                "The SOCKS5 proxy rejected the numeric-address connection or its authentication.",
            )
        })?;
        return Ok(Box::new(socks.into_inner()));
    }
    let mut socket: Stream = Box::new(tcp);
    if scheme == "https" {
        socket = tls(socket, hostname).await?;
    }
    http_connect(&mut socket, destination, proxy).await?;
    Ok(socket)
}

// Both pre-header cancellation and dropping a response/body close its driver.
// No idle pooled proxied connections or orphaned stalled readers remain.
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn origin_response(stream: Stream, url: &Url) -> Result<Response, ToolError> {
    let mut builder = hyper::client::conn::http1::Builder::new();
    builder.max_buf_size(64 * 1024);
    let (mut sender, conn) = builder
        .handshake::<_, reqwest::Body>(TokioIo::new(stream))
        .await
        .map_err(|_| error("Unable to open HTTP over the pinned tunnel."))?;
    let driver = Arc::new(Driver(tokio::spawn(async move {
        let _ = conn.await;
    })));
    let authority = url.origin().ascii_serialization();
    let authority = authority
        .split_once("://")
        .ok_or_else(|| error("Invalid request authority."))?
        .1;
    let mut path = url.path().to_owned();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let request = http::Request::builder()
        .method(http::Method::GET)
        .uri(path)
        .header(http::header::HOST, authority)
        .header(http::header::ACCEPT_ENCODING, "identity")
        .header(
            http::header::USER_AGENT,
            concat!("Quench-public-reader/", env!("CARGO_PKG_VERSION")),
        )
        .header(http::header::CONNECTION, "close")
        .body(reqwest::Body::default())
        .map_err(|_| error("Invalid public-reader request."))?;
    let response = sender.send_request(request).await.map_err(|_| {
        error("The approved origin did not return a valid HTTP response through the pinned tunnel.")
    })?;
    let (mut parts, body) = response.into_parts();
    parts.extensions.insert(driver);
    Ok(Response::from(http::Response::from_parts(
        parts,
        reqwest::Body::wrap(body),
    )))
}

pub(super) async fn send(
    url: Url,
    addrs: &[SocketAddr],
    proxy: Intercept,
) -> Result<Response, ToolError> {
    // A bounded choice from the checked set, never a fresh DNS lookup or direct
    // fallback. Prefer IPv4 when present for compatibility with local proxies.
    let destination = addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.first())
        .copied()
        .ok_or_else(|| error("No pinned public address."))?;
    let socket = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let socket = connect(&proxy, destination).await?;
        if url.scheme() == "https" {
            tls(socket, host(&url)?).await
        } else {
            Ok(socket)
        }
    })
    .await
    .map_err(|_| {
        route_error(
            "web_fetch_proxy_connection",
            "The configured proxy route timed out before reaching the approved origin.",
        )
    })??;
    origin_response(socket, &url).await
}
