//! Picking up a new list while the application runs. PHP builds `DisposableDomains` on every
//! request, so a stored or cached list is in effect at once; a running process looks again every
//! `DISPOSABLE_EMAIL_RELOAD_INTERVAL` instead.

use std::time::Duration;

use laravel::cache::Repository;
use laravel::config::Section;
use laravel::container::Inject;
use laravel_rust_disposable_domains_core::{ListSnapshot, ListSource};

use crate::DisposableDomains;
use crate::cache::{self, ListSeen, Maybe, Published, StampSeen};
use crate::config::DisposableDomainsConfig;

/// Looks at the storage file and the cache for a list newer than the one in effect, and makes it
/// current. The application does this on its own every `DISPOSABLE_EMAIL_RELOAD_INTERVAL` minutes;
/// call it to do so now. A storage file or a cache that cannot be read is logged and left alone,
/// and the list in effect stays.
///
/// A process whose list comes from the storage file also puts that list back into the cache when
/// the cache holds none that is as new, as PHP's `bootstrap()` does after `flushCache()`. It
/// never puts a list back after `flushStorage()`, and never the bundled list or a list set in
/// code: the cache holds the list that is stored.
pub async fn refresh(domains: &DisposableDomains, config: &DisposableDomainsConfig) -> laravel::Result<()> {
    match domains.refresh() {
        Ok(true) => {
            tracing::info!(source = %domains.list_source(), "the disposable domain list in storage changed; using it")
        }
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "the disposable domain list in storage could not be read; the list in effect stays");
        }
    }
    // A cache outage is not for the error handler: it would fail every interval.
    if config.cache_enabled
        && let Err(error) = take_from_cache(domains, config).await
    {
        tracing::warn!(%error, "the disposable domain list could not be read from the cache");
    }
    Ok(())
}

/// The reload tick.
pub(crate) async fn tick(
    domains: Inject<DisposableDomains>,
    config: Section<DisposableDomainsConfig>,
) -> laravel::Result<()> {
    refresh(&domains, &config).await
}

/// Takes a list from the cache when it is newer than the list in effect, and puts the list in
/// effect back into the cache when the cache holds none that is as new.
async fn take_from_cache(
    domains: &DisposableDomains,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
    // One read: the list, its date and its origin belong together.
    let current = domains.snapshot();
    if current.updated_at().is_none() && matches!(current.source(), ListSource::Custom) {
        // A list set in code without a date: there is nothing to compare it with, and the cache
        // is not filled from it. A list that came from the cache without a date is replaced by
        // any dated publication.
        return Ok(());
    }
    let repository = cache::repository(config).await?;
    let mut stamp = cache::stamp(&repository, config).await?;
    // A stamp that is not a stamp says that a publication went wrong. It goes; the list with it
    // is looked at next, as a list without a stamp.
    if let Maybe::Invalid = stamp {
        tracing::warn!(key = %config.cache_key, "the cache holds a stamp for the disposable domain list that is not a stamp; forgetting it");
        cache::forget_stamp(&repository, config).await?;
        stamp = Maybe::Missing;
    }
    let active = current.updated_at();
    // The date of a publication that promises a newer list than the one in effect. A list
    // without a date, which did not come from code, is replaced by any dated publication.
    let promised = match (&stamp, active) {
        (Maybe::There(stamp), Some(active)) if stamp.updated_at > active => Some(stamp.updated_at),
        (Maybe::There(stamp), None) => Some(stamp.updated_at),
        _ => None,
    };
    let Some(promised) = promised else {
        // The stamp promises nothing newer. When the cache is behind the list in effect, or has
        // no stamp, a list may still be there that is newer than its stamp says, as on a store
        // without locks: it is taken.
        let behind = match &stamp {
            Maybe::There(stamp) => active.is_some_and(|active| stamp.updated_at < active),
            Maybe::Missing | Maybe::Invalid => true,
        };
        if behind && let Some(published) = cache::read(&repository, config).await? {
            let newer = match (published.updated_at, active) {
                (Some(date), Some(active)) => date > active,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if newer {
                return adopt(domains, &repository, config, published, StampSeen::NotLooked).await;
            }
        }
        // A process whose list comes from the storage file puts it back when the cache holds
        // nothing as new.
        let stored = matches!(current.source(), ListSource::Storage(_)) && domains.storage_file_exists();
        if behind && stored {
            let published = cache::published(current.domains(), active.unwrap_or_default());
            if cache::publish_if_newer(&repository, config, &published, Duration::ZERO).await?
                == cache::Publication::Written
            {
                tracing::info!(
                    "the cache held no disposable domain list as new as the one in storage; publishing it"
                );
            }
        }
        return Ok(());
    };

    // The stamp promises a newer list: the list must be there, and be the one the stamp names.
    let seen = |list| cache::Seen {
        stamp: StampSeen::Dated(promised),
        list,
    };
    match cache::read(&repository, config).await? {
        Some(published) if published.stamp_date() >= promised => {
            adopt(
                domains,
                &repository,
                config,
                published,
                StampSeen::Dated(promised),
            )
            .await?
        }
        // A list older than its stamp, or no list: a publication that went wrong. It is
        // forgotten, and the next look fills the cache from the storage file.
        Some(published) => {
            tracing::warn!(key = %config.cache_key, "the cached disposable domain list is older than its stamp; forgetting both");
            cache::forget(&repository, config, &seen(ListSeen::Dated(published.updated_at))).await?;
        }
        None => {
            tracing::warn!(key = %config.cache_key, "the cache holds a stamp for a disposable domain list that is not there; forgetting both");
            cache::forget(&repository, config, &seen(ListSeen::NotAList)).await?;
        }
    }
    Ok(())
}

/// Makes a list from the cache current when it is newer than the list in effect. A list the
/// service refuses is logged and forgotten, with its stamp, so that it is not read again.
pub(crate) async fn adopt(
    domains: &DisposableDomains,
    repository: &Repository,
    config: &DisposableDomainsConfig,
    published: Published,
    stamp: StampSeen,
) -> laravel::Result<()> {
    let date = published.updated_at;
    let list = ListSnapshot::new(published.list(), date, ListSource::Cache);
    match domains.adopt(list) {
        Ok(true) => tracing::info!("using the newer disposable domain list from the cache"),
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "the disposable domain list in the cache was refused; forgetting it");
            let seen = cache::Seen {
                stamp,
                list: ListSeen::Dated(date),
            };
            cache::forget(repository, config, &seen).await?;
        }
    }
    Ok(())
}
