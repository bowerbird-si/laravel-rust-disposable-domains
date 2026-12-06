//! Picking up a new list while the application runs. PHP builds `DisposableDomains` on every
//! request, so a stored or cached list is in effect at once; a running process looks again every
//! `DISPOSABLE_EMAIL_RELOAD_INTERVAL` instead.

use laravel::config::Section;
use laravel::container::Inject;
use laravel_rust_disposable_domains_core::{ListSnapshot, ListSource};

use crate::DisposableDomains;
use crate::cache::{self, Published};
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

/// Makes a list published to the cache since the last look current, and puts the list in effect
/// back into the cache when the cache holds none that is as new.
async fn take_from_cache(
    domains: &DisposableDomains,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
    // One read: the list, its date and its origin belong together.
    let current = domains.snapshot();
    let nothing_loaded = matches!(current.source(), ListSource::Empty);
    if current.updated_at().is_none() && !nothing_loaded {
        // A list set in code without a date: there is nothing to compare it with, and the cache
        // is not filled from it.
        return Ok(());
    }
    let repository = cache::repository(config).await?;
    let stamp = cache::stamp(&repository, config).await?;
    let active = current.updated_at();
    let newer = match (stamp.as_ref(), active) {
        (Some(stamp), Some(active)) => stamp.updated_at > active,
        (Some(_), None) => nothing_loaded,
        (None, _) => false,
    };
    if !newer {
        let from_storage =
            matches!(current.source(), ListSource::Storage(_)) && domains.storage_file_exists();
        let behind = stamp
            .as_ref()
            .is_none_or(|stamp| active.is_some_and(|active| stamp.updated_at < active));
        if from_storage && behind {
            let published = cache::published(current.domains(), active.unwrap_or_default());
            if cache::repair(&repository, config, &published).await? {
                tracing::info!(
                    "the cache held no disposable domain list as new as the one in storage; publishing it"
                );
            }
        }
        return Ok(());
    }

    // The stamp promises a newer list: the list must be there, and be the one the stamp names.
    let promised = stamp.map_or(0, |stamp| stamp.updated_at);
    match cache::read(&repository, config).await? {
        Some(published) if published.stamp_date() >= promised => adopt(domains, published),
        Some(_) => {
            // Two writers overlapped and an older list replaced the newer one: the stamp is
            // forgotten, and a process that has the newer list stored publishes it again.
            tracing::warn!(key = %config.cache_key, "the cached disposable domain list is older than its stamp; forgetting the stamp");
            cache::forget_stamp(&repository, config).await?;
        }
        None => {
            // A stamp without its list: the list was evicted or written away by hand.
            tracing::warn!(key = %config.cache_key, "the cache holds a stamp for a disposable domain list that is not there; forgetting the stamp");
            cache::forget_stamp(&repository, config).await?;
        }
    }
    Ok(())
}

/// Makes a list from the cache current when it is newer than the list in effect.
pub(crate) fn adopt(domains: &DisposableDomains, published: Published) {
    let list = ListSnapshot::new(published.list(), published.updated_at, ListSource::Cache);
    match domains.adopt(list) {
        Ok(true) => tracing::info!("using the newer disposable domain list from the cache"),
        Ok(false) => {}
        Err(error) => {
            tracing::warn!(%error, "the disposable domain list in the cache was refused");
        }
    }
}
