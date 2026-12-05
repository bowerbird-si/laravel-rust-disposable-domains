//! Picking up a new list while the application runs. PHP builds `DisposableDomains` on every
//! request, so a stored or cached list is in effect at once; a running process looks again every
//! `DISPOSABLE_EMAIL_RELOAD_INTERVAL` instead.

use laravel::config::Section;
use laravel::container::Inject;
use laravel_rust_disposable_domains_core::{Domains, ListSource};

use crate::DisposableDomains;
use crate::cache::{self, Published};
use crate::config::DisposableDomainsConfig;

/// Looks at the storage file and the cache for a list newer than the one in effect, and makes it
/// current. The application does this on its own every `DISPOSABLE_EMAIL_RELOAD_INTERVAL` minutes;
/// call it to do so now. A storage file or a cache that cannot be read is logged and left alone,
/// and the list in effect stays.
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

/// Makes a list published to the cache since the last look current, and publishes the list in
/// effect when it is newer than the cached one, as after a failed publish.
async fn take_from_cache(
    domains: &DisposableDomains,
    config: &DisposableDomainsConfig,
) -> laravel::Result<()> {
    let Some(active) = domains.updated_at() else {
        return Ok(());
    };
    let repository = cache::repository(config).await?;
    let stamp = cache::stamp(&repository, config).await?;
    let newer = stamp.as_ref().is_some_and(|stamp| stamp.updated_at > active);
    if !newer {
        let stored = matches!(domains.list_source(), ListSource::Storage(_)) && domains.storage_file_exists();
        if stored && stamp.as_ref().is_none_or(|stamp| stamp.updated_at < active) {
            cache::write(&repository, config, &cache::published(&domains.domains(), active)).await?;
        }
        return Ok(());
    }
    let Some(Published {
        updated_at: Some(updated_at),
        domains: list,
    }) = cache::read(&repository, config).await?
    else {
        return Ok(());
    };
    let adopted = updated_at > active
        && domains.adopt(
            Domains::new(list.iter().map(String::as_str)),
            Some(updated_at),
            ListSource::Cache,
        );
    if adopted {
        tracing::info!("a newer disposable domain list was published to the cache; using it");
    }
    Ok(())
}
