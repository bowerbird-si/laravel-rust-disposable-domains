//! The list in the application's cache. PHP's `DisposableDomains` reads the list from the cache
//! first and stores it `forever`; the framework's cache needs an expiry, so the cache holds the
//! list with the time it was updated, and the newest of the storage file, the cache and the
//! bundled list is the one in effect.

use laravel::cache::Repository;
use laravel::time::ExactDuration;
use laravel_rust_disposable_domains_core::{Domains, MAX_ENTRIES};
use serde::{Deserialize, Serialize};

use crate::config::DisposableDomainsConfig;

/// What the cache holds under the cache key: the list, and when it was updated in milliseconds
/// since the Unix epoch (`None` for a list without a date).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Published {
    pub updated_at: Option<i64>,
    pub domains: Vec<String>,
}

/// What the cache holds under the stamp key, next to the list: enough for a running application to
/// know whether there is a newer list without reading the whole list. The date is the list's, and
/// 0 for a list without a date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub updated_at: i64,
    pub count: usize,
}

impl Published {
    /// Reads a cached value. A bare list of domains, as PHP's cache holds, has no date. Anything
    /// else is not a list: an empty list, a list that is too long to be one, a value that is not
    /// a list of strings, or a date that is not a number.
    fn from_value(value: &serde_json::Value) -> Option<Self> {
        let domains = domain_list(value.get("domains").unwrap_or(value), MAX_ENTRIES)?;
        let updated_at = match value.get("updated_at") {
            None | Some(serde_json::Value::Null) => None,
            Some(date) => Some(date.as_i64()?),
        };
        Some(Self { updated_at, domains })
    }

    pub(crate) fn list(&self) -> Domains {
        Domains::new(self.domains.iter().map(String::as_str))
    }

    /// The date to compare with a stamp's: 0 for a list without a date.
    pub(crate) fn stamp_date(&self) -> i64 {
        self.updated_at.unwrap_or(0)
    }
}

/// The strings of a JSON array with 1 to `max` elements.
fn domain_list(value: &serde_json::Value, max: usize) -> Option<Vec<String>> {
    let domains = value.as_array()?;
    if domains.is_empty() || domains.len() > max {
        return None;
    }
    domains
        .iter()
        .map(|domain| domain.as_str().map(str::to_owned))
        .collect()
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

/// Stores the list and its stamp for [`DisposableDomainsConfig::cache_ttl`]. The list goes first,
/// so a reader that sees the stamp finds the list.
pub(crate) async fn write(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
) -> laravel::Result<()> {
    let ttl = ExactDuration::from(config.cache_ttl);
    repository.put(&config.cache_key, published, ttl).await?;
    repository
        .put(
            &stamp_key(config),
            Stamp {
                updated_at: published.stamp_date(),
                count: published.domains.len(),
            },
            ttl,
        )
        .await
}

/// Stores the list and its stamp when the cache holds no list that is as new: what a process does
/// whose list came from the storage file after the cache lost or missed it. The stamp is read
/// again right before the write, so a list that another process published meanwhile is not
/// overwritten; only a publication that lands between that read and the write can be.
pub(crate) async fn repair(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
) -> laravel::Result<bool> {
    if let Some(stamp) = stamp(repository, config).await?
        && stamp.updated_at >= published.stamp_date()
    {
        return Ok(false);
    }
    write(repository, config, published).await?;
    Ok(true)
}

/// Forgets the list and its stamp. PHP's `DisposableDomains::flushCache`.
pub(crate) async fn forget(repository: &Repository, config: &DisposableDomainsConfig) -> laravel::Result<()> {
    repository.forget(&config.cache_key).await?;
    repository.forget(&stamp_key(config)).await?;
    Ok(())
}

/// Forgets the stamp and leaves the list, for a stamp that promises a list the cache does not
/// hold. The next tick judges the cache again.
pub(crate) async fn forget_stamp(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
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
        assert_eq!(published.stamp_date(), 50);
        let bare = Published::from_value(&json!(["a.example"])).unwrap();
        assert_eq!(
            bare,
            Published {
                updated_at: None,
                domains: vec!["a.example".into()]
            }
        );
        assert_eq!(bare.stamp_date(), 0);
        assert_eq!(
            Published::from_value(&json!({"updated_at": null, "domains": ["a.example"]})),
            Some(bare.clone())
        );
        assert!(bare.list().contains("a.example"));
    }

    #[test]
    fn anything_else_is_not_a_list() {
        for value in [
            json!("not-an-array"),
            json!({}),
            json!([]),
            json!(null),
            json!({"updated_at": "soon", "domains": ["a.example"]}),
            json!({"updated_at": 5.5, "domains": ["a.example"]}),
            json!({"updated_at": 5, "domains": ["a.example", 7]}),
            json!({"updated_at": 5, "domains": "a.example"}),
        ] {
            assert!(Published::from_value(&value).is_none(), "{value}");
        }
        // At most `max` domains: a longer array is not a list.
        assert_eq!(
            domain_list(&json!(["a.example", "b.example"]), 2).unwrap(),
            ["a.example", "b.example"]
        );
        assert!(domain_list(&json!(["a.example", "b.example", "c.example"]), 2).is_none());
    }
}
