use std::fmt;
use std::future::Future;
use std::pin::Pin;

/// The future an [`MxResolver`] returns.
pub type MxFuture = Pin<Box<dyn Future<Output = Result<Vec<String>, MxLookupError>> + Send>>;

/// Looks up the mail exchangers of a domain. PHP's equivalent is the closure given to
/// `DisposableDomains::setMxResolver`.
///
/// Return the MX target hosts as they appear in DNS; the service normalises them and drops the
/// null MX (`.`). A domain without MX records resolves to an empty vector. An error means the
/// lookup itself failed; the service then logs it and carries on as if there were no records, as
/// PHP does when `dns_get_record` returns `false`.
///
/// A resolver bounds its own lookup, and never blocks the thread: the service does not time it
/// out. [`HickoryMxResolver`](crate::HickoryMxResolver), with the `hickory` feature, gives up
/// after [`DEFAULT_LOOKUP_TIMEOUT`](crate::DEFAULT_LOOKUP_TIMEOUT). An answer with more targets
/// than a domain needs is checked and then not remembered.
///
/// ```
/// use laravel_rust_disposable_domains_core::{MxFuture, MxResolver};
///
/// struct NoMail;
///
/// impl MxResolver for NoMail {
///     fn mx_hosts(&self, _domain: String) -> MxFuture {
///         Box::pin(async move { Ok(Vec::new()) })
///     }
/// }
/// ```
pub trait MxResolver: Send + Sync + 'static {
    /// Returns the MX target hosts of `domain`, which is already
    /// [normalised](crate::normalize_domain): lowercase ASCII, without a trailing dot.
    fn mx_hosts(&self, domain: String) -> MxFuture;
}

/// Why an MX lookup failed.
#[derive(Debug)]
pub struct MxLookupError(Box<dyn std::error::Error + Send + Sync>);

impl MxLookupError {
    /// Wraps the error that made the lookup fail.
    pub fn new(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self(source.into())
    }

    /// The error that made the lookup fail.
    pub fn source(&self) -> &(dyn std::error::Error + Send + Sync) {
        &*self.0
    }
}

impl fmt::Display for MxLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for MxLookupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.0)
    }
}

/// Why MX inspection could not run.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MxError {
    /// The service has no MX resolver: the package's `mx` feature is off and none was set with
    /// [`Builder::mx_resolver`](crate::Builder::mx_resolver).
    #[error(
        "MX inspection needs an MX resolver: enable the package's `mx` feature, or set one with `Builder::mx_resolver`"
    )]
    NoResolver,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_error_wraps_its_source() {
        let error = MxLookupError::new(std::io::Error::other("timed out"));
        assert_eq!(error.to_string(), "timed out");
        assert_eq!(error.source().to_string(), "timed out");
        let wrapped: &dyn std::error::Error = &error;
        assert_eq!(
            wrapped.source().map(ToString::to_string).as_deref(),
            Some("timed out")
        );
    }

    #[test]
    fn mx_error_names_the_fix() {
        assert!(MxError::NoResolver.to_string().contains("mx"));
    }
}
