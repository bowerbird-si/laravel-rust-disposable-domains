//! What an application does to the list at runtime, besides `disposable:update`: PHP's public
//! methods on `DisposableDomains` for the storage file and the cache.

use std::time::Duration;

use laravel::container::Inject;
use laravel_rust_disposable_domains_core::{Domains, ListSource};

use crate::DisposableDomains;
use crate::cache;
use crate::config::DisposableDomainsConfig;

/// The application's `DisposableDomains` service, as handlers, commands and rules get it. PHP's
/// `DisposableDomains` facade: `DisposableDomains::isDisposable()` and the other checks are its
/// methods.
///
/// ```
/// use laravel::container::Inject;
/// use laravel_rust_disposable_domains::DisposableDomains;
///
/// async fn blocked(address: &str, domains: Inject<DisposableDomains>) -> bool {
///     domains.is_disposable(address)
/// }
/// ```
pub async fn domains() -> laravel::Result<Inject<DisposableDomains>> {
    laravel::resolve::<DisposableDomains>().await
}

/// Loads the list again the way the application does when it starts: the storage file's list, or
/// else the bundled list, and then a newer list from the cache. PHP's `bootstrap()`. Returns where
/// the list in effect comes from.
///
/// A newer list is taken from the cache even when the storage file cannot be read; that error is
/// returned afterwards, and the list in effect stays.
pub async fn reload() -> laravel::Result<ListSource> {
    let domains = domains().await?;
    let stored = domains.reload();
    let config = laravel::config().section::<DisposableDomainsConfig>().clone();
    if config.cache_enabled
        && let Err(error) = crate::provider::adopt_from_cache(&domains).await
    {
        tracing::warn!(%error, "the disposable domain list could not be read from the cache");
    }
    stored?;
    Ok(domains.list_source())
}

/// Deletes the storage file, when it exists. PHP's `flushStorage()`. The list in effect stays
/// until [`reload`]; a running application does not put the deleted list back into the cache.
pub async fn flush_storage() -> laravel::Result<()> {
    domains().await?.flush_storage()?;
    Ok(())
}

/// Forgets the list in the application's cache. PHP's `flushCache()`. The list in effect stays
/// until [`reload`]. With the cache off (`DISPOSABLE_EMAIL_CACHE=false`) there is nothing to
/// forget, and this does nothing, as in PHP. A process whose list comes from the storage file
/// puts that list back into the cache at its next reload, as PHP's `bootstrap()` does.
pub async fn flush_cache() -> laravel::Result<()> {
    let config = laravel::config().section::<DisposableDomainsConfig>().clone();
    if !config.cache_enabled {
        return Ok(());
    }
    let repository = cache::repository(&config).await?;
    cache::forget_both(&repository, &config).await
}

/// How long a publication waits for another writer to the cache to finish.
pub(crate) const PUBLISH_WAIT: Duration = Duration::from_secs(2);

/// The error when another process held the cache for longer than a publication waited.
pub(crate) fn contended() -> laravel::Error {
    laravel::Error::msg(format!(
        "another process held the cache for longer than {PUBLISH_WAIT:?}; nothing was written"
    ))
}

/// Stores `list` in the application's cache with the current time, as `disposable:update` does,
/// so every process that shares the store uses it at its next reload. PHP's `saveToCache($domains)`.
/// An empty set stores nothing, as in PHP, and with the cache off (`DISPOSABLE_EMAIL_CACHE=false`)
/// nothing is checked or stored. The list must be one the service accepts: at least
/// `DISPOSABLE_EMAIL_MIN_DOMAINS` domain names, and no more than `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`
/// stored. It is not stored when the cache already holds a list that is as new.
pub async fn publish(list: Domains) -> laravel::Result<()> {
    if list.is_empty() {
        return Ok(());
    }
    let config = laravel::config().section::<DisposableDomainsConfig>().clone();
    if !config.cache_enabled {
        return Ok(());
    }
    domains().await?.check_list(&list)?;
    let repository = cache::repository(&config).await?;
    match cache::publish_if_newer(
        &repository,
        &config,
        &cache::published(&list, now()),
        PUBLISH_WAIT,
    )
    .await?
    {
        cache::Publication::Contended => Err(contended()),
        _ => Ok(()),
    }
}

/// The cache key of the list: PHP's `getCacheKey()`. It is the `DISPOSABLE_EMAIL_CACHE_KEY`
/// setting, which an application can also change in its configuration.
#[must_use]
pub fn cache_key() -> String {
    laravel::config()
        .section::<DisposableDomainsConfig>()
        .cache_key
        .clone()
}

/// The time now, in milliseconds since the Unix epoch, by the application's clock.
pub(crate) fn now() -> i64 {
    laravel::now().timestamp().as_millisecond()
}
