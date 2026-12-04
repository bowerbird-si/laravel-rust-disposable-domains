//! Fakes for tests and examples, compiled always.
//!
//! ```
//! use laravel_rust_disposable_domains_core::testing::{StaticFetcher, StaticMxResolver};
//!
//! let fetcher = StaticFetcher::new(r#"["throwaway.example"]"#);
//! let resolver = StaticMxResolver::new().with("example.com", ["mx.throwaway.example"]);
//! ```

use std::collections::HashMap;

use crate::fetch::{FetchFuture, FetchRequest, Fetcher};
use crate::mx::{MxFuture, MxResolver};

/// A [`Fetcher`] that returns the same body for every source.
#[derive(Clone, Debug, Default)]
pub struct StaticFetcher {
    body: Vec<u8>,
}

impl StaticFetcher {
    /// A fetcher that returns `body` for every source.
    #[must_use]
    pub fn new(body: impl Into<Vec<u8>>) -> Self {
        Self { body: body.into() }
    }
}

impl Fetcher for StaticFetcher {
    fn fetch(&self, _request: FetchRequest<'_>) -> FetchFuture<'_> {
        let body = self.body.clone();
        Box::pin(async move { Ok(body) })
    }
}

/// An [`MxResolver`] with fixed answers: the targets given for a domain, and no target for any
/// other.
#[derive(Clone, Debug, Default)]
pub struct StaticMxResolver {
    targets: HashMap<Box<str>, Vec<String>>,
}

impl StaticMxResolver {
    /// A resolver that answers no target for every domain.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers `targets` for `domain`.
    #[must_use]
    pub fn with<S, I>(mut self, domain: &str, targets: I) -> Self
    where
        S: AsRef<str>,
        I: IntoIterator<Item = S>,
    {
        self.targets.insert(
            domain.into(),
            targets
                .into_iter()
                .map(|target| target.as_ref().to_owned())
                .collect(),
        );
        self
    }
}

impl MxResolver for StaticMxResolver {
    fn mx_hosts(&self, domain: String) -> MxFuture {
        let targets = self.targets.get(domain.as_str()).cloned().unwrap_or_default();
        Box::pin(async move { Ok(targets) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fakes_answer_what_they_were_given() {
        let source = crate::Source::parse("https://example.com/list.json").unwrap();
        let body = StaticFetcher::new("[\"a.example\"]")
            .fetch(FetchRequest::new(&source, 10, std::time::Duration::ZERO))
            .await
            .unwrap();
        assert_eq!(body, b"[\"a.example\"]");

        let resolver = StaticMxResolver::new().with("example.com", ["mx.example", "MX.OTHER.EXAMPLE."]);
        assert_eq!(
            resolver.mx_hosts("example.com".into()).await.unwrap(),
            ["mx.example", "MX.OTHER.EXAMPLE."]
        );
        assert!(
            resolver
                .mx_hosts("other.example".into())
                .await
                .unwrap()
                .is_empty()
        );
    }
}
