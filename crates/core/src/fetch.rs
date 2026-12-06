use std::fmt;
use std::pin::Pin;
use std::time::Duration;

use crate::source::Source;

/// What a [`Fetcher`] is asked for: one [`Source`] and the limits to respect.
#[derive(Clone, Copy, Debug)]
pub struct FetchRequest<'a> {
    source: &'a Source,
    max_bytes: usize,
    timeout: Duration,
}

impl<'a> FetchRequest<'a> {
    pub(crate) const fn new(source: &'a Source, max_bytes: usize, timeout: Duration) -> Self {
        Self {
            source,
            max_bytes,
            timeout,
        }
    }

    /// The source to fetch.
    pub fn source(&self) -> &Source {
        self.source
    }

    /// The greatest body size to accept, in bytes. A larger body is a [`FetchError::TooLarge`].
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// The time the whole request, body included, may take. A slower request is a
    /// [`FetchError::Timeout`].
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl fmt::Display for FetchRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.source.fmt(f)
    }
}

/// The future a [`Fetcher`] returns.
pub type FetchFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, FetchError>> + Send + 'a>>;

/// Fetches the raw body of one `https` source. PHP's equivalent is
/// `Propaganistas\LaravelDisposableEmail\Contracts\Fetcher`.
///
/// The fetcher only moves bytes: [`DisposableDomains`](crate::DisposableDomains) checks that the
/// body is a JSON array of domain names. It must return the body within
/// [`FetchRequest::timeout`], with at most [`FetchRequest::max_bytes`] bytes (the service refuses
/// a longer body anyway), and fail on a status outside `200..299`. File sources never reach the
/// fetcher; the service reads them itself.
///
/// Its errors are logged and shown to operators: leave credentials and tokens out of them.
/// [`redacted_url`](crate::redacted_url) removes both from a URL.
///
/// ```
/// use laravel_rust_disposable_domains_core::{FetchFuture, FetchRequest, Fetcher};
///
/// struct Fixed(Vec<u8>);
///
/// impl Fetcher for Fixed {
///     fn fetch(&self, _request: FetchRequest<'_>) -> FetchFuture<'_> {
///         Box::pin(async move { Ok(self.0.clone()) })
///     }
/// }
/// ```
pub trait Fetcher: Send + Sync + 'static {
    /// Fetches one source and returns its body.
    fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_>;
}

/// Why a source could not be fetched.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FetchError {
    /// The server answered with a status outside `200..299`.
    #[error("the server answered {status} for `{url}`")]
    Status {
        /// The source.
        url: String,
        /// The HTTP status code.
        status: u16,
    },
    /// The body is larger than the limit.
    #[error("the response from `{url}` is larger than the {limit}-byte limit")]
    TooLarge {
        /// The source.
        url: String,
        /// The limit, in bytes.
        limit: usize,
    },
    /// The request did not finish within its timeout.
    #[error("the request to `{url}` did not finish within its timeout")]
    Timeout {
        /// The source.
        url: String,
    },
    /// The request failed on the way.
    #[error("the request to `{url}` failed: {source}")]
    Transport {
        /// The source.
        url: String,
        /// What went wrong.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl FetchError {
    /// A [`FetchError::Transport`] for the source `url`.
    pub fn transport(
        url: impl Into<String>,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        FetchError::Transport {
            url: url.into(),
            source: source.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_exposes_its_limits() {
        let source = Source::parse("https://example.com/list.json").unwrap();
        let request = FetchRequest::new(&source, 10, Duration::from_secs(2));
        assert_eq!(request.source(), &source);
        assert_eq!(request.max_bytes(), 10);
        assert_eq!(request.timeout(), Duration::from_secs(2));
        assert_eq!(request.to_string(), "https://example.com/list.json");
    }

    #[test]
    fn errors_display_their_source() {
        let error = FetchError::Status {
            url: "https://example.com".into(),
            status: 404,
        };
        assert_eq!(
            error.to_string(),
            "the server answered 404 for `https://example.com`"
        );
        let error = FetchError::TooLarge {
            url: "https://example.com".into(),
            limit: 5,
        };
        assert_eq!(
            error.to_string(),
            "the response from `https://example.com` is larger than the 5-byte limit"
        );
        let error = FetchError::Timeout {
            url: "https://example.com".into(),
        };
        assert_eq!(
            error.to_string(),
            "the request to `https://example.com` did not finish within its timeout"
        );
        let error: FetchError = FetchError::transport("https://example.com", std::io::Error::other("gone"));
        assert_eq!(
            error.to_string(),
            "the request to `https://example.com` failed: gone"
        );
    }
}
