//! Fetching a source through the framework's HTTP client.

use std::time::Duration;

use futures_util::StreamExt;
use laravel::http::client::{self, reqwest::redirect::Policy};
use laravel_rust_disposable_domains_core::{FetchError, FetchFuture, FetchRequest, Fetcher};

/// Fetches sources through the framework's HTTP client, so timeouts, proxies and certificates come
/// from the application's client and `client::fake()` works in tests. PHP's
/// `Fetcher\DefaultFetcher`, which reads with `file_get_contents`.
///
/// - It follows no redirect: a source must answer with the list itself.
/// - It requires a `2xx` status.
/// - It stops at [`FetchRequest::max_bytes`], also when the body does not say its size.
/// - It bounds the whole request, body included, by [`FetchRequest::timeout`].
/// - Its errors never show the query of a source's URL, which may hold a token.
///
/// It runs inside a Laravel for Rust application, which supplies the HTTP client, on the Tokio
/// runtime the application runs on; outside an application it panics, as the client does. File
/// sources never reach it: the service reads them itself.
///
/// PHP also reads `http` URLs and PHP stream wrappers. For a source that needs another transport,
/// write a [`Fetcher`] and give it to [`DisposableDomainsServiceProvider::fetcher`](crate::DisposableDomainsServiceProvider::fetcher).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaravelFetcher;

impl Fetcher for LaravelFetcher {
    fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_> {
        let url = request.source().as_str().to_owned();
        let (max_bytes, timeout) = (request.max_bytes(), request.timeout());
        let shown = request.source().redacted();
        Box::pin(async move { download_with_deadline(&url, &shown, max_bytes, timeout).await })
    }
}

async fn download_with_deadline(
    url: &str,
    shown: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, FetchError> {
    download_with_timeouts(url, shown, max_bytes, timeout, timeout).await
}

async fn download_with_timeouts(
    url: &str,
    shown: &str,
    max_bytes: usize,
    total: Duration,
    idle: Duration,
) -> Result<Vec<u8>, FetchError> {
    match tokio::time::timeout(total, download(url, shown, max_bytes, idle)).await {
        Ok(result) => result,
        Err(_) => Err(FetchError::Timeout {
            url: shown.to_owned(),
        }),
    }
}

/// Downloads `url`; errors name it as `shown`, without its query.
async fn download(url: &str, shown: &str, max_bytes: usize, idle: Duration) -> Result<Vec<u8>, FetchError> {
    // The client's timeout bounds each wait for a chunk; the caller bounds the whole request.
    let request = client::get(url)
        .timeout(idle)
        .configure_transport(|transport| transport.redirect(Policy::none()));
    let response = request
        .stream()
        .await
        .map_err(|error| transport(url, shown, error))?;
    if !response.successful() {
        return Err(FetchError::Status {
            url: shown.to_owned(),
            status: response.status().as_u16(),
        });
    }
    let too_large = || FetchError::TooLarge {
        url: shown.to_owned(),
        limit: max_bytes,
    };
    if response
        .header("content-length")
        .and_then(|length| length.trim().parse::<usize>().ok())
        .is_some_and(|length| length > max_bytes)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    let mut chunks = response.chunks();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|error| transport(url, shown, error))?;
        if body.len() + chunk.len() > max_bytes {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The client's error for a failed request. Its message can quote the whole request URL, so the
/// URL is replaced by the one without its query.
fn transport(url: &str, shown: &str, error: impl std::fmt::Display) -> FetchError {
    FetchError::transport(
        shown.to_owned(),
        std::io::Error::other(error.to_string().replace(url, shown)),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    async fn fetch_from_loopback(reply: &str, stalled: bool) -> (String, FetchError) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shown = format!("http://{}/list", listener.local_addr().unwrap());
        let url = format!("{shown}?token=synthetic-secret");
        let serve = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert!(
                line.starts_with("GET /list?token=synthetic-secret HTTP/"),
                "{line}"
            );
            loop {
                line.clear();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
            if stalled {
                // Keep the response incomplete until the client gives up and closes the socket.
                line.clear();
                assert_eq!(socket.read_line(&mut line).await.unwrap(), 0);
            }
        };
        let fetch = download_with_timeouts(
            &url,
            &shown,
            1024,
            Duration::from_millis(200),
            Duration::from_secs(2),
        );
        let (_, result) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(serve, fetch) })
            .await
            .expect("loopback exchange finished");
        (shown, result.expect_err("the response must be rejected"))
    }

    #[laravel::test]
    async fn loopback_redirect_stalled_body_and_broken_stream() {
        let app = laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .create();
        app.scope(|| async {
            let (shown, error) = fetch_from_loopback(
                "HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                false,
            )
            .await;
            assert!(matches!(error, FetchError::Status { url, status: 302 } if url == shown));

            let partial = "HTTP/1.1 200 OK\r\nContent-Length: 50\r\nConnection: close\r\n\r\n[";
            let (shown, error) = fetch_from_loopback(partial, true).await;
            assert!(matches!(&error, FetchError::Timeout { url } if url == &shown), "{error}");

            let (shown, error) = fetch_from_loopback(partial, false).await;
            assert!(matches!(&error, FetchError::Transport { url, .. } if url == &shown), "{error}");
            assert!(!error.to_string().contains("synthetic-secret"));
        })
        .await;
    }
}
