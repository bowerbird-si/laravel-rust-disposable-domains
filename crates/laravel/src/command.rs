//! The `disposable:update` command. PHP:
//! `Propaganistas\LaravelDisposableEmail\Console\UpdateDisposableDomainsCommand`.

use std::sync::Arc;

use laravel::config::Section;
use laravel::console::{Console, command};
use laravel::container::Inject;

use crate::cache::{self, published};
use crate::config::DisposableDomainsConfig;
use crate::{DisposableDomains, Fetcher};

/// Updates to the latest disposable email domains list
///
/// Fetches every source in `DISPOSABLE_EMAIL_SOURCES`, merges the lists, stores the result in the
/// storage file and publishes it to the cache. When any source fails, the stored list stays as it
/// was. Schedule it as often as the list should refresh:
///
/// ```no_run
/// use laravel::Application;
///
/// Application::configure().with_schedule(|schedule, _| {
///     schedule.command("disposable:update").daily();
/// });
/// ```
#[command("disposable:update")]
pub async fn update(
    console: &mut Console,
    domains: Inject<DisposableDomains>,
    fetcher: Inject<Arc<dyn Fetcher>>,
    config: Section<DisposableDomainsConfig>,
) -> laravel::Result<u8> {
    let sources = match config.sources() {
        Ok(sources) => sources,
        Err(error) => {
            console.error(format!("Source URLs should be defined in an array: {error}"));
            return Ok(1);
        }
    };

    console.line("Fetching from source...");
    let fetched = match domains.fetch_sources(&**fetcher, &sources).await {
        Ok(fetched) => fetched,
        Err(error) => {
            console.error(format!("{error}"));
            return Ok(1);
        }
    };

    console.line("Saving response to storage...");
    let updated_at = crate::manage::now();
    let published = published(fetched.domains(), updated_at);
    let service = (*domains).clone();
    let report = match tokio::task::spawn_blocking(move || service.commit_update(&fetched, updated_at)).await
    {
        Ok(Ok(report)) => report,
        Ok(Err(error)) => {
            console.error(format!("{error}"));
            return Ok(1);
        }
        Err(error) => return Err(error.into()),
    };

    if config.cache_enabled {
        let failure = match cache::repository(&config).await {
            Ok(repository) => {
                match cache::publish_if_newer(&repository, &config, &published, crate::manage::PUBLISH_WAIT)
                    .await
                {
                    // Newest wins: the cache keeps a list that is already as new as this one.
                    Ok(cache::Publication::Written | cache::Publication::AlreadyCurrent) => None,
                    // Nothing was written: the cache was not refreshed.
                    Ok(cache::Publication::Contended) => Some(crate::manage::contended()),
                    Err(error) => Some(error),
                }
            }
            Err(error) => Some(error),
        };
        if let Some(error) = failure {
            console.error(format!(
                "Disposable domains list updated, but the cache was not refreshed: {error}"
            ));
            return Ok(1);
        }
    }

    tracing::info!(
        domains = report.domains(),
        skipped = report.skipped(),
        "disposable domain list updated"
    );
    console.info("Disposable domains list updated successfully.");
    Ok(0)
}
