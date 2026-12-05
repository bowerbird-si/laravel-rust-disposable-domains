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
///
/// PHP also reads `http` URLs and PHP stream wrappers. For a source that needs another transport,
/// write a [`Fetcher`] and give it to [`DisposableDomainsServiceProvider::fetcher`](crate::DisposableDomainsServiceProvider::fetcher).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaravelFetcher;

impl Fetcher for LaravelFetcher {
    fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_> {
        let url = request.source().as_str().to_owned();
        let (max_bytes, timeout) = (request.max_bytes(), request.timeout());
        Box::pin(async move {
            match tokio::time::timeout(timeout, download(&url, max_bytes, timeout)).await {
                Ok(result) => result,
                Err(_) => Err(FetchError::Timeout { url }),
            }
        })
    }
}

async fn download(url: &str, max_bytes: usize, idle: Duration) -> Result<Vec<u8>, FetchError> {
    // The client's timeout bounds each wait for a chunk; the caller bounds the whole request.
    let request = client::get(url)
        .timeout(idle)
        .configure_transport(|transport| transport.redirect(Policy::none()));
    let response = request
        .stream()
        .await
        .map_err(|error| FetchError::transport(url, error))?;
    if !response.successful() {
        return Err(FetchError::Status {
            url: url.to_owned(),
            status: response.status().as_u16(),
        });
    }
    let too_large = || FetchError::TooLarge {
        url: url.to_owned(),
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
        let chunk = chunk.map_err(|error| FetchError::transport(url, error))?;
        if body.len() + chunk.len() > max_bytes {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
