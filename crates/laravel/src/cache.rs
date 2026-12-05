//! The list in the application's cache. PHP's `DisposableDomains` reads the list from the cache
//! first and stores it `forever`; the framework's cache needs an expiry, so the cache holds the
//! list with the time it was updated, and the newest of the storage file, the cache and the
//! bundled list is the one in effect.

use laravel::cache::Repository;
use laravel::time::ExactDuration;
use laravel_rust_disposable_domains_core::Domains;
use serde::{Deserialize, Serialize};

use crate::config::DisposableDomainsConfig;

/// What the cache holds under the cache key: the list and when it was updated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Published {
    pub updated_at: Option<i64>,
    pub domains: Vec<String>,
}

/// What the cache holds under the stamp key, next to the list: enough for a running application to
/// know whether there is a newer list without reading the whole list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub updated_at: i64,
    pub count: usize,
}

impl Published {
    /// Reads a cached value. A bare list of domains, as PHP's cache holds, has no date and loses
    /// to every dated list. Anything else is not a list.
    fn from_value(value: &serde_json::Value) -> Option<Self> {
        let domains = value.get("domains").unwrap_or(value).as_array()?;
        if domains.is_empty() {
            return None;
        }
        let domains: Option<Vec<String>> = domains
            .iter()
            .map(|domain| domain.as_str().map(str::to_owned))
            .collect();
        let updated_at = match value.get("updated_at") {
            Some(date) => Some(date.as_i64()?),
            None => None,
        };
        Some(Self {
            updated_at,
            domains: domains?,
        })
    }
}

fn stamp_key(config: &DisposableDomainsConfig) -> String {
    format!("{}:stamp", config.cache_key)
}

/// The cache store of the configuration: the default store unless `cache.store` names another.
pub(crate) async fn repository(config: &DisposableDomainsConfig) -> laravel::Result<Repository> {
    let manager = laravel::cache::manager();
    match config.cache_store.as_deref() {
        None | Some("default") => manager.default_store(),
        Some(name) => manager.store(name),
    }
}

/// The list in the cache, or `None` when there is none. A value that is not a list is forgotten.
pub(crate) async fn read(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<Option<Published>> {
    let Some(value) = repository.get::<serde_json::Value>(&config.cache_key).await? else {
        return Ok(None);
    };
    match Published::from_value(&value) {
        Some(published) => Ok(Some(published)),
        None => {
            tracing::warn!(key = %config.cache_key, "the cached disposable domain list is not a list; forgetting it");
            forget(repository, config).await?;
            Ok(None)
        }
    }
}

/// Reads the stamp, without the list.
pub(crate) async fn stamp(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<Option<Stamp>> {
    repository.get::<Stamp>(&stamp_key(config)).await
}

/// Stores the list and its stamp for [`DisposableDomainsConfig::cache_ttl`].
pub(crate) async fn write(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
) -> laravel::Result<()> {
    let ttl = ExactDuration::from(config.cache_ttl);
    let updated_at = published.updated_at.unwrap_or_default();
    // The list first: a reader that sees the stamp finds the list.
    repository.put(&config.cache_key, published, ttl).await?;
    repository
        .put(
            &stamp_key(config),
            Stamp {
                updated_at,
                count: published.domains.len(),
            },
            ttl,
        )
        .await
}

/// Forgets the list and its stamp. PHP's `DisposableDomains::flushCache`.
pub(crate) async fn forget(repository: &Repository, config: &DisposableDomainsConfig) -> laravel::Result<()> {
    repository.forget(&config.cache_key).await?;
    repository.forget(&stamp_key(config)).await?;
    Ok(())
}

/// The list in effect as a cached value.
pub(crate) fn published(domains: &Domains, updated_at: i64) -> Published {
    Published {
        updated_at: Some(updated_at),
        domains: domains.iter().map(str::to_owned).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_cached_value_is_read_when_it_is_a_list() {
        let published =
            Published::from_value(&json!({"updated_at": 50, "domains": ["a.example", "b.example"]})).unwrap();
        assert_eq!(
            published,
            Published {
                updated_at: Some(50),
                domains: vec!["a.example".into(), "b.example".into()]
            }
        );
        let bare = Published::from_value(&json!(["a.example"])).unwrap();
        assert_eq!(
            bare,
            Published {
                updated_at: None,
                domains: vec!["a.example".into()]
            }
        );
    }

    #[test]
    fn anything_else_is_not_a_list() {
        for value in [
            json!("not-an-array"),
            json!({}),
            json!([]),
            json!(null),
            json!({"updated_at": "soon", "domains": ["a.example"]}),
            json!({"updated_at": 5, "domains": ["a.example", 7]}),
            json!({"updated_at": 5, "domains": "a.example"}),
        ] {
            assert!(Published::from_value(&value).is_none(), "{value}");
        }
    }
}
