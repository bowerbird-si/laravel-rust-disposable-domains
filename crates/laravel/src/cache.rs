//! The list in the application's cache. PHP's `DisposableDomains` reads the list from the cache
//! first and stores it `forever`; the framework's cache needs an expiry, so the cache holds the
//! list with the time it was updated, and the newest of the storage file, the cache and the
//! bundled list is the one in effect.
//!
//! The cache holds two keys: the list, and next to it a small stamp with the list's date, so that
//! a running application can tell whether there is a newer list without reading the whole list.
//! A writer holds a lock while it writes both keys, so that no reader meets one list with the
//! other's stamp. A reader that meets an invalid publication forgets it, but only while it still
//! looks the same. Without locks, two writers can interleave the stamp and list;
//! the next writer can repair the pair.

use std::time::Duration;

use laravel::cache::Repository;
use laravel::time::ExactDuration;
use laravel_rust_disposable_domains_core::{Domains, MAX_ENTRIES};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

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

/// The port's own value: `{"updated_at": 1_796_105_642_000, "domains": ["a.example", ..]}`.
#[derive(Deserialize)]
struct Dated<'a> {
    updated_at: Option<i64>,
    #[serde(borrow)]
    domains: &'a RawValue,
}

impl Published {
    /// The list in a cached value, when it is one: a bare array of domain names, as PHP's cache
    /// holds, or the port's own value. The array is read the way the core reads every list, one
    /// element at a time: nothing is copied before it is known to be a domain name, a string
    /// that is not a DNS name is left out, and a list with more elements than the service reads
    /// is not a list.
    ///
    /// The size limit is on the array, the same limit the core puts on a list it stores, with a
    /// small allowance for the port's wrapper: what a publisher may write is what a reader reads.
    fn in_value(raw: &str, max_bytes: usize) -> Option<Self> {
        if raw.len() > max_bytes.saturating_add(WRAPPER_LIMIT) {
            return None;
        }
        let raw = raw.trim_start();
        let (updated_at, array) = if raw.starts_with('[') {
            (None, raw)
        } else if raw.starts_with('{') {
            let dated: Dated = serde_json::from_str(raw).ok()?;
            (dated.updated_at, dated.domains.get())
        } else {
            return None;
        };
        if array.trim().len() > max_bytes {
            return None;
        }
        let (domains, _) = Domains::parse_json_counting(array.as_bytes()).ok()?;
        Some(Self {
            updated_at,
            domains: domains.iter().map(str::to_owned).collect(),
        })
    }
    pub(crate) fn list(&self) -> Domains {
        Domains::new(self.domains.iter().map(String::as_str))
    }

    /// The date to compare with a stamp's: 0 for a list without a date.
    pub(crate) fn stamp_date(&self) -> i64 {
        self.updated_at.unwrap_or(0)
    }
}

/// Whether a key holds a value, and when it does whether the value is what it should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Maybe<T> {
    /// There is no value.
    Missing,
    /// There is a value, but not one of the expected kind.
    Invalid,
    /// The value.
    There(T),
}

/// What a reader saw of a publication it found invalid, so that the publication is forgotten
/// only while it still looks the same.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    /// The stamp as it was read.
    pub stamp: StampSeen,
    /// The list as it was read.
    pub list: ListSeen,
}

/// The stamp as a reader saw it.
#[derive(Debug, Clone)]
pub(crate) enum StampSeen {
    /// The reader did not look at the stamp.
    NotLooked,
    /// The stamp's date.
    Dated(i64),
}

/// The list as a reader saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListSeen {
    /// There is no list, or the value is not a list.
    NotAList,
    /// A list with this date (`None` for a list without a date).
    Dated(Option<i64>),
}

impl Seen {
    /// A publication whose list is missing or is not a list.
    pub(crate) fn not_a_list() -> Self {
        Self {
            stamp: StampSeen::NotLooked,
            list: ListSeen::NotAList,
        }
    }
}

fn stamp_key(config: &DisposableDomainsConfig) -> String {
    format!("{}:stamp", config.cache_key)
}

fn lock_key(config: &DisposableDomainsConfig) -> String {
    format!("{}:lock", config.cache_key)
}

/// How many bytes more than its list a cached value may take: the port's own value wraps the
/// list as `{"updated_at": <date>,"domains": <list>}`.
const WRAPPER_LIMIT: usize = 256;

/// How long a publication lock lasts, in case the process that took it stops before releasing it.
const LOCK_TTL: Duration = Duration::from_secs(30);
/// How often a writer that waits for the lock looks again.
const LOCK_ATTEMPT: Duration = Duration::from_millis(50);

/// The cache store of the configuration: the default store unless `cache.store` names another.
pub(crate) async fn repository(config: &DisposableDomainsConfig) -> laravel::Result<Repository> {
    let manager = laravel::cache::manager();
    match config.cache_store.as_deref() {
        None | Some("default") => manager.default_store(),
        Some(name) => manager.store(name),
    }
}

/// The value under `key` as JSON text, or `None` when there is none. A value that is not JSON
/// counts as none.
async fn raw(repository: &Repository, key: &str) -> laravel::Result<Option<Box<RawValue>>> {
    match repository.get::<Box<RawValue>>(key).await {
        Ok(raw) => Ok(raw),
        Err(error) if error.to_string().contains("can't be read") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Reads the list, or `None` when there is none or the value is not a list. A list larger than
/// [`DisposableDomainsConfig::fetch_max_bytes`] is not read as a list.
pub(crate) async fn read(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<Option<Published>> {
    let Some(raw) = raw(repository, &config.cache_key).await? else {
        return Ok(None);
    };
    Ok(Published::in_value(raw.get(), config.fetch_max_bytes))
}

/// Reads the stamp. A value that is not a stamp is [`Maybe::Invalid`], not an error: a reader
/// treats it as a publication that went wrong.
pub(crate) async fn stamp(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<Maybe<Stamp>> {
    let Some(raw) = raw(repository, &stamp_key(config)).await? else {
        return Ok(Maybe::Missing);
    };
    Ok(match serde_json::from_str::<Stamp>(raw.get()) {
        Ok(stamp) if stamp.updated_at >= 0 && stamp.count <= MAX_ENTRIES => Maybe::There(stamp),
        _ => Maybe::Invalid,
    })
}

/// Runs `work` under the publication lock of the cache key, so that two writers never interleave
/// one list with the other's stamp. Returns `None` when another process holds the lock for longer
/// than `wait`. A store without locks cannot keep writers apart: the work runs without one.
async fn under_lock<T>(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    wait: Duration,
    work: impl Future<Output = laravel::Result<T>>,
) -> laravel::Result<Option<T>> {
    let lock = repository.lock(&lock_key(config), ExactDuration::from(LOCK_TTL));
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        match lock.acquire().await {
            Ok(true) => break,
            // Someone else is writing: the next look does the work.
            Ok(false) if tokio::time::Instant::now() >= deadline => return Ok(None),
            Ok(false) => tokio::time::sleep(LOCK_ATTEMPT).await,
            Err(error) if error.to_string().contains("support locks") => return Ok(Some(work.await?)),
            Err(error) => return Err(error),
        }
    }
    let result = work.await;
    // The lock is released whatever the work found.
    lock.release().await?;
    Ok(Some(result?))
}

/// What a publication to the cache did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Publication {
    /// The list was written with its stamp.
    Written,
    /// The cache already held a list that is as new, so nothing was written.
    AlreadyCurrent,
    /// Another process held the publication lock for longer than the caller waited.
    Contended,
}

/// Puts `published` in the cache when the cache holds no list that is as new, for
/// [`DisposableDomainsConfig::cache_ttl`]. The stamp goes first, then the list, both under the
/// publication lock: a publication that stops halfway leaves a stamp ahead of its list, which
/// every reader that it could mislead detects, never a newer list behind an older stamp. What
/// the cache holds is judged by the stamp and by the list, whichever is newer.
pub(crate) async fn publish_if_newer(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
    wait: Duration,
) -> laravel::Result<Publication> {
    let outcome = under_lock(repository, config, wait, async {
        let stamp_date = match stamp(repository, config).await? {
            Maybe::There(stamp) => Some(stamp.updated_at),
            _ => None,
        };
        let cached = read(repository, config).await?;
        let newest = stamp_date
            .into_iter()
            .chain(cached.as_ref().map(Published::stamp_date))
            .max();
        if newest.is_some_and(|date| date >= published.stamp_date()) {
            // Nothing older than what is there is written. A list whose stamp is missing or
            // behind it gets its stamp back.
            if let Some(cached) = &cached
                && stamp_date != Some(cached.stamp_date())
            {
                put_stamp(repository, config, cached).await?;
            }
            return Ok(Publication::AlreadyCurrent);
        }
        write(repository, config, published).await?;
        Ok(Publication::Written)
    })
    .await?;
    Ok(outcome.unwrap_or(Publication::Contended))
}

/// Forgets the list and its stamp when the publication still looks as the reader saw it. Returns
/// whether anything was forgotten.
pub(crate) async fn forget(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    seen: &Seen,
) -> laravel::Result<bool> {
    let forgotten = under_lock(repository, config, Duration::ZERO, async {
        match (&seen.stamp, raw(repository, &stamp_key(config)).await?) {
            (StampSeen::NotLooked, _) => {}
            (StampSeen::Dated(date), Some(raw)) => match serde_json::from_str::<Stamp>(raw.get()) {
                Ok(stamp) if stamp.updated_at == *date => {}
                _ => return Ok(false),
            },
            _ => return Ok(false),
        }
        let list = read(repository, config).await?;
        let same = match (seen.list, list) {
            (ListSeen::NotAList, None) => true,
            (ListSeen::Dated(date), Some(list)) if list.updated_at == date => true,
            _ => false,
        };
        if !same {
            return Ok(false);
        }
        forget_both(repository, config).await?;
        Ok(true)
    })
    .await?;
    Ok(forgotten.unwrap_or(false))
}

/// Forgets the list and its stamp. PHP's `DisposableDomains::flushCache`.
pub(crate) async fn forget_both(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
    repository.forget(&config.cache_key).await?;
    repository.forget(&stamp_key(config)).await?;
    Ok(())
}

/// Forgets the stamp and leaves the list, for a stamp that is not a stamp. The next look judges
/// the list on its own date.
pub(crate) async fn forget_stamp(
    repository: &Repository,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
    repository.forget(&stamp_key(config)).await?;
    Ok(())
}

/// Stores the stamp, then the list.
async fn write(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
) -> laravel::Result<()> {
    put_stamp(repository, config, published).await?;
    repository
        .put(
            &config.cache_key,
            published,
            ExactDuration::from(config.cache_ttl),
        )
        .await
}

async fn put_stamp(
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: &Published,
) -> laravel::Result<()> {
    repository
        .put(
            &stamp_key(config),
            Stamp {
                updated_at: published.stamp_date(),
                count: published.domains.len(),
            },
            ExactDuration::from(config.cache_ttl),
        )
        .await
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

    /// The list in a cached value, with its names sorted so that two lists compare.
    fn read(raw: &serde_json::Value) -> Option<Published> {
        let mut published = Published::in_value(&raw.to_string(), usize::MAX)?;
        published.domains.sort();
        Some(published)
    }

    #[test]
    fn a_cached_value_is_read_when_it_is_a_list() {
        assert_eq!(
            read(&json!({"updated_at": 50, "domains": ["a.example", "B.Example.", "not a name"]})),
            Some(Published {
                updated_at: Some(50),
                domains: vec!["a.example".into(), "b.example".into()]
            })
        );
        assert_eq!(
            read(&json!(["a.example"])),
            Some(Published {
                updated_at: None,
                domains: vec!["a.example".into()]
            })
        );
        let undated = read(&json!({"updated_at": null, "domains": ["a.example"]}));
        assert_eq!(
            undated,
            Some(Published {
                updated_at: None,
                domains: vec!["a.example".into()]
            })
        );
        assert_eq!(undated.as_ref().map(Published::stamp_date), Some(0));
        assert!(
            undated
                .as_ref()
                .is_some_and(|list| list.list().contains("a.example"))
        );
    }

    #[test]
    fn anything_else_is_not_a_list() {
        for value in [
            json!("not-an-array"),
            json!({}),
            json!([]),
            json!(null),
            json!(7),
            json!({"updated_at": "soon", "domains": ["a.example"]}),
            json!({"updated_at": 5.5, "domains": ["a.example"]}),
            json!({"updated_at": 5, "domains": ["a.example", 7]}),
            json!({"updated_at": 5, "domains": "a.example"}),
            json!({"updated_at": 5, "domains": []}),
            json!(["not a name"]),
        ] {
            assert!(read(&value).is_none(), "{value}");
        }
        // A string no name can be as long as is not a list, and a list may not be longer than
        // the service reads.
        let long = "a".repeat(4097);
        assert!(read(&json!([long])).is_none());
        let too_long = json!((0..=MAX_ENTRIES).map(|i| i.to_string()).collect::<Vec<String>>());
        assert!(read(&too_long).is_none());
    }

    #[test]
    fn the_size_limit_is_on_the_list_alone() {
        // The limit that admits `["a.example"]` admits it with and without the port's wrapper.
        let list = json!(["a.example"]).to_string();
        assert_eq!(list.len(), 13);
        assert!(Published::in_value(&list, 13).is_some());
        assert!(Published::in_value(&list, 12).is_none());
        let wrapped = json!({ "updated_at": 1_796_105_642_000_i64, "domains": ["a.example"] }).to_string();
        assert!(Published::in_value(&wrapped, 13).is_some());
        assert!(Published::in_value(&wrapped, 12).is_none());
        // A value far larger than any wrapper explains is not parsed at all.
        let huge = json!({ "domains": ["a.example"], "padding": "x".repeat(10_000) }).to_string();
        assert!(Published::in_value(&huge, 13).is_none());
    }
}
