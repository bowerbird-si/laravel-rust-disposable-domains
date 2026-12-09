//! The service provider. PHP: `Propaganistas\LaravelDisposableEmail\DisposableEmailServiceProvider`.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::time::ExactDuration;
use laravel_rust_disposable_domains_core::{
    DisposableDomains, Domains, Fetcher, MxFuture, MxResolver, Source,
};

use crate::cache;
use crate::config::DisposableDomainsConfig;
use crate::fetcher::LaravelFetcher;
use crate::refresh;

/// Registers the package: its configuration section, the `DisposableDomains` service, the
/// `disposable:update` command and the tick that picks up a new list while the application runs.
/// PHP registers the same from `DisposableEmailServiceProvider`, found through Composer.
///
/// ```
/// use laravel::Application;
/// use laravel_rust_disposable_domains::DisposableDomainsServiceProvider;
///
/// let _builder = Application::configure().with_providers(|providers| {
///     providers.add(DisposableDomainsServiceProvider::new());
/// });
/// ```
///
/// PHP's `fetcher` setting becomes [`DisposableDomainsServiceProvider::fetcher`]; a custom MX
/// resolver or a list set in code are [`DisposableDomainsServiceProvider::mx_resolver`] and
/// [`DisposableDomainsServiceProvider::domains`].
#[derive(Clone, Default)]
pub struct DisposableDomainsServiceProvider {
    fetcher: Option<Arc<dyn Fetcher>>,
    mx_resolver: Option<Arc<dyn MxResolver>>,
    domains: Option<Domains>,
}

impl fmt::Debug for DisposableDomainsServiceProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisposableDomainsServiceProvider")
            .field("fetcher", &self.fetcher.as_ref().map(|_| "custom"))
            .field("mx resolver", &self.mx_resolver.as_ref().map(|_| "custom"))
            .field("domains", &self.domains.as_ref().map(Domains::len))
            .finish()
    }
}

impl DisposableDomainsServiceProvider {
    /// The provider with the framework's HTTP client as fetcher and the bundled list.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fetches the sources with `fetcher`. PHP: the `fetcher` setting, a class implementing
    /// `Contracts\Fetcher`.
    #[must_use]
    pub fn fetcher(self, fetcher: impl Fetcher) -> Self {
        Self {
            fetcher: Some(Arc::new(fetcher)),
            ..self
        }
    }

    /// Looks mail exchangers up with `resolver`. PHP: `DisposableDomains::setMxResolver`. Without
    /// one, the package's `mx` feature resolves them with the system's DNS configuration.
    #[must_use]
    pub fn mx_resolver(self, resolver: impl MxResolver) -> Self {
        Self {
            mx_resolver: Some(Arc::new(resolver)),
            ..self
        }
    }

    /// Starts from `domains` instead of the storage file and the bundled list, and does not read
    /// the cache when the application starts. The storage path still applies, so `disposable:update`
    /// stores its list there, and the list in effect can change later as for any other list.
    /// A resolver given with [`DisposableDomainsServiceProvider::mx_resolver`] applies here too.
    #[must_use]
    pub fn domains(self, domains: Domains) -> Self {
        Self {
            domains: Some(domains),
            ..self
        }
    }
}

impl ServiceProvider for DisposableDomainsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let fetcher: Arc<dyn Fetcher> = self.fetcher.clone().unwrap_or_else(|| Arc::new(LaravelFetcher));
        app.singleton(move |_app: Container| {
            let fetcher = Arc::clone(&fetcher);
            async move { Ok::<_, laravel::Error>(fetcher) }
        });

        let mx_resolver = self.mx_resolver.clone();
        let domains = self.domains.clone();
        app.singleton(move |app: Container| {
            let (mx_resolver, domains) = (mx_resolver.clone(), domains.clone());
            async move { service(&app, mx_resolver, domains).await }
        });

        app.discover(env!("CARGO_CRATE_NAME"));

        let interval = app.config().section::<DisposableDomainsConfig>().reload_interval;
        if !interval.is_zero() {
            app.ticks()
                .every(ExactDuration::from(interval), refresh::tick)
                .name("disposable-domains:reload");
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let section = app.config().section::<DisposableDomainsConfig>();
        check(section)?;
        if section.cache_enabled {
            cache::repository(section).await.map_err(|error| {
                laravel::Error::msg(format!(
                    "DISPOSABLE_EMAIL_CACHE_STORE names a store the application does not have: {error}"
                ))
            })?;
        }
        Ok(())
    }
}

/// A resolver shared with the provider, as the `MxResolver` the service takes.
struct SharedResolver(Arc<dyn MxResolver>);

impl MxResolver for SharedResolver {
    fn mx_hosts(&self, domain: String) -> MxFuture {
        self.0.mx_hosts(domain)
    }
}

/// Builds the service from the configuration, then takes a newer list from the cache.
async fn service(
    app: &Container,
    mx_resolver: Option<Arc<dyn MxResolver>>,
    domains: Option<Domains>,
) -> laravel::Result<DisposableDomains> {
    let config = app.config();
    let section = config.section::<DisposableDomainsConfig>();
    let mut builder = DisposableDomains::builder()
        .include_subdomains(section.include_subdomains)
        .whitelist(section.whitelist.iter().map(String::as_str))
        .blacklist(section.blacklist.iter().map(String::as_str))
        .fetch_limits(section.fetch_max_bytes, section.fetch_timeout)
        .min_domains(section.min_domains)
        .mx_cache(section.mx_cache_ttl, section.mx_cache_capacity)
        .storage(section.storage_path(&config.app))
        .clock(crate::manage::now);
    // The resolver and the start list are independent settings: each applies with or without
    // the other.
    if let Some(resolver) = mx_resolver {
        builder = builder.mx_resolver(SharedResolver(resolver));
    }
    if let Some(domains) = &domains {
        builder = builder.domains(domains.clone());
    }
    let from_cache = section.cache_enabled && domains.is_none();
    let service = builder
        .build()
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    if from_cache && let Err(error) = adopt_from_cache(&service).await {
        tracing::warn!(%error, "the disposable domain list could not be read from the cache; using the storage file or the bundled list");
    }
    Ok(service)
}

/// Makes the cached list current when it is newer than the one in effect. A cached value that is
/// not a list is forgotten.
pub(crate) async fn adopt_from_cache(service: &DisposableDomains) -> laravel::Result<()> {
    let config = laravel::config().section::<DisposableDomainsConfig>().clone();
    let repository = cache::repository(&config).await?;
    match cache::read(&repository, &config).await? {
        Some(published) => {
            refresh::adopt(
                service,
                &repository,
                &config,
                published,
                cache::StampSeen::NotLooked,
            )
            .await?
        }
        None => {
            cache::forget(&repository, &config, &cache::Seen::not_a_list()).await?;
        }
    }
    Ok(())
}

/// Refuses settings the package cannot work with, so the application does not start with them.
fn check(section: &DisposableDomainsConfig) -> laravel::Result<()> {
    // The source is named by its position: a URL that was refused may hold credentials.
    for (index, source) in section.sources.iter().enumerate() {
        if let Err(error) = Source::parse(source) {
            return Err(laravel::Error::msg(format!(
                "DISPOSABLE_EMAIL_SOURCES: source {} is not usable: {error}",
                index + 1
            )));
        }
    }
    if section.fetch_timeout.is_zero() {
        return Err(laravel::Error::msg(
            "DISPOSABLE_EMAIL_FETCH_TIMEOUT must be longer than zero",
        ));
    }
    if section.fetch_max_bytes == 0 {
        return Err(laravel::Error::msg(
            "DISPOSABLE_EMAIL_FETCH_MAX_BYTES must be larger than zero",
        ));
    }
    if section.cache_enabled && section.cache_ttl.is_zero() {
        return Err(laravel::Error::msg(
            "DISPOSABLE_EMAIL_CACHE_TTL must be longer than zero when the cache is enabled",
        ));
    }
    if section.mx_cache_capacity > 0 && section.mx_cache_ttl.is_zero() {
        return Err(laravel::Error::msg(
            "DISPOSABLE_EMAIL_MX_CACHE_TTL must be longer than zero when DISPOSABLE_EMAIL_MX_CACHE_SIZE is not zero",
        ));
    }
    Ok(())
}
