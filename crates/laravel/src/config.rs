//! Configuration: PHP's `config/disposable-email.php`.

use std::path::PathBuf;
use std::time::Duration;

use laravel::config::Section;
use laravel::config::app::App;
use laravel_rust_disposable_domains_core::{DEFAULT_SOURCE, Source, SourceError};

/// Where PHP puts the list when the setting is not changed, under the storage path.
const DEFAULT_STORAGE_FILE: &str = "framework/disposable_domains.json";

/// The package's settings, PHP's `config/disposable-email.php`. Each field reads one environment
/// variable; the application changes them in `with_config`, as for any other
/// [section](derive@laravel::config::Section).
///
/// ```
/// use laravel_rust_disposable_domains::DisposableDomainsConfig;
///
/// let config = DisposableDomainsConfig::from_env(&laravel::config::Env::default());
///
/// assert_eq!(config.sources, [laravel_rust_disposable_domains::DEFAULT_SOURCE]);
/// assert!(!config.include_subdomains);
/// assert!(config.cache_enabled);
/// assert_eq!(config.cache_key, "disposable_email:domains");
/// ```
#[derive(Clone, Section)]
#[non_exhaustive]
pub struct DisposableDomainsConfig {
    /// JSON files with a list of disposable domains (`DISPOSABLE_EMAIL_SOURCES`, comma-separated):
    /// `https` URLs, or paths of files. `disposable:update` fetches them all and merges the lists.
    /// PHP: `sources`.
    #[env("DISPOSABLE_EMAIL_SOURCES", separator = ",", default = vec![DEFAULT_SOURCE.into()])]
    pub sources: Vec<String>,
    /// The file that holds the updated list (`DISPOSABLE_EMAIL_STORAGE`). Unset, it is
    /// `storage/framework/disposable_domains.json`, PHP's `storage`.
    #[env("DISPOSABLE_EMAIL_STORAGE")]
    pub storage: Option<String>,
    /// Domains that are never disposable (`DISPOSABLE_EMAIL_WHITELIST`, comma-separated). PHP: `whitelist`.
    #[env("DISPOSABLE_EMAIL_WHITELIST", separator = ",")]
    pub whitelist: Vec<String>,
    /// Domains that are disposable on top of the list (`DISPOSABLE_EMAIL_BLACKLIST`,
    /// comma-separated). PHP has no such setting.
    #[env("DISPOSABLE_EMAIL_BLACKLIST", separator = ",")]
    pub blacklist: Vec<String>,
    /// Also treat subdomains of listed domains as disposable (`DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS`).
    /// PHP: `include_subdomains`.
    #[env("DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS", default = false)]
    pub include_subdomains: bool,
    /// Whether the list is read from and published to the cache (`DISPOSABLE_EMAIL_CACHE`). PHP: `cache.enabled`.
    #[env("DISPOSABLE_EMAIL_CACHE", default = true)]
    pub cache_enabled: bool,
    /// The cache store that holds the list (`DISPOSABLE_EMAIL_CACHE_STORE`); the default store when
    /// unset. A store shared by every process distributes an update to all of them. PHP: `cache.store`.
    #[env("DISPOSABLE_EMAIL_CACHE_STORE")]
    pub cache_store: Option<String>,
    /// The cache key of the list (`DISPOSABLE_EMAIL_CACHE_KEY`). PHP: `cache.key`.
    #[env("DISPOSABLE_EMAIL_CACHE_KEY", default = "disposable_email:domains")]
    pub cache_key: String,
    /// How long the cache keeps the list (`DISPOSABLE_EMAIL_CACHE_TTL`, minutes; a year by default).
    /// The framework's cache has no entry that never expires, as PHP's `forever` does.
    #[env("DISPOSABLE_EMAIL_CACHE_TTL", minutes, default = 525_600)]
    pub cache_ttl: Duration,
    /// How often a running application looks at the storage file and the cache again
    /// (`DISPOSABLE_EMAIL_RELOAD_INTERVAL`, minutes). Zero turns that off.
    #[env("DISPOSABLE_EMAIL_RELOAD_INTERVAL", minutes, default = 15)]
    pub reload_interval: Duration,
    /// The longest time one fetch may take (`DISPOSABLE_EMAIL_FETCH_TIMEOUT`, seconds).
    #[env("DISPOSABLE_EMAIL_FETCH_TIMEOUT", seconds, default = 30)]
    pub fetch_timeout: Duration,
    /// The greatest size of a fetched list, in bytes (`DISPOSABLE_EMAIL_FETCH_MAX_BYTES`; 16 MiB).
    #[env("DISPOSABLE_EMAIL_FETCH_MAX_BYTES", default = 16_777_216)]
    pub fetch_max_bytes: usize,
    /// The smallest list an update accepts (`DISPOSABLE_EMAIL_MIN_DOMAINS`). A smaller one is refused
    /// and nothing is written.
    #[env("DISPOSABLE_EMAIL_MIN_DOMAINS", default = 1)]
    pub min_domains: usize,
    /// How long resolved mail exchangers are remembered (`DISPOSABLE_EMAIL_MX_CACHE_TTL`, seconds).
    #[env("DISPOSABLE_EMAIL_MX_CACHE_TTL", seconds, default = 300)]
    pub mx_cache_ttl: Duration,
    /// How many domains' mail exchangers are remembered (`DISPOSABLE_EMAIL_MX_CACHE_SIZE`).
    #[env("DISPOSABLE_EMAIL_MX_CACHE_SIZE", default = 10_000)]
    pub mx_cache_capacity: usize,
}

impl DisposableDomainsConfig {
    /// The file that holds the updated list: [`Self::storage`], else PHP's default under the
    /// application's storage path.
    #[must_use]
    pub fn storage_path(&self, app: &App) -> PathBuf {
        match &self.storage {
            Some(path) if !path.trim().is_empty() => PathBuf::from(path.trim()),
            _ => app.storage_path(DEFAULT_STORAGE_FILE),
        }
    }

    /// The sources, parsed and checked. PHP's command fails with "Source URLs should be defined in
    /// an array" when `sources` is not a list.
    pub fn sources(&self) -> Result<Vec<Source>, SourceError> {
        self.sources
            .iter()
            .filter(|source| !source.trim().is_empty())
            .map(|source| Source::parse(source))
            .collect()
    }
}

/// `Debug` shows the sources without their credentials and without their query, which may hold a
/// token: configuration is logged, and a signed URL is configuration.
impl std::fmt::Debug for DisposableDomainsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sources: Vec<String> = self
            .sources
            .iter()
            .map(|source| {
                Source::parse(source)
                    .map_or_else(|_| "<not a usable source>".to_owned(), |source| source.redacted())
            })
            .collect();
        f.debug_struct("DisposableDomainsConfig")
            .field("sources", &sources)
            .field("storage", &self.storage)
            .field("whitelist", &self.whitelist)
            .field("blacklist", &self.blacklist)
            .field("include_subdomains", &self.include_subdomains)
            .field("cache_enabled", &self.cache_enabled)
            .field("cache_store", &self.cache_store)
            .field("cache_key", &self.cache_key)
            .field("cache_ttl", &self.cache_ttl)
            .field("reload_interval", &self.reload_interval)
            .field("fetch_timeout", &self.fetch_timeout)
            .field("fetch_max_bytes", &self.fetch_max_bytes)
            .field("min_domains", &self.min_domains)
            .field("mx_cache_ttl", &self.mx_cache_ttl)
            .field("mx_cache_capacity", &self.mx_cache_capacity)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laravel::config::Env;

    fn from(vars: &[(&str, &str)]) -> DisposableDomainsConfig {
        DisposableDomainsConfig::from_env(&Env::from_iter(vars.iter().copied()))
    }

    #[test]
    fn defaults_are_phps() {
        let config = DisposableDomainsConfig::from_env(&Env::default());
        assert_eq!(config.sources, [DEFAULT_SOURCE]);
        assert_eq!(config.storage, None);
        assert!(config.whitelist.is_empty() && config.blacklist.is_empty());
        assert!(!config.include_subdomains);
        assert!(config.cache_enabled);
        assert_eq!(config.cache_store, None);
        assert_eq!(config.cache_key, "disposable_email:domains");
        assert_eq!(config.cache_ttl, Duration::from_secs(365 * 24 * 60 * 60));
        assert_eq!(config.reload_interval, Duration::from_secs(15 * 60));
        assert_eq!(config.fetch_timeout, Duration::from_secs(30));
        assert_eq!(config.fetch_max_bytes, 16 * 1024 * 1024);
        assert_eq!(config.min_domains, 1);
        assert_eq!(config.mx_cache_ttl, Duration::from_secs(300));
        assert_eq!(config.mx_cache_capacity, 10_000);
        assert_eq!(config.sources().unwrap().len(), 1);
    }

    #[test]
    fn reads_the_environment() {
        let config = from(&[
            (
                "DISPOSABLE_EMAIL_SOURCES",
                "https://a.example/list.json, /etc/lists/extra.json",
            ),
            ("DISPOSABLE_EMAIL_STORAGE", "/var/lib/app/domains.json"),
            ("DISPOSABLE_EMAIL_WHITELIST", "mail.example , ,other.example"),
            ("DISPOSABLE_EMAIL_BLACKLIST", "throwaway.example"),
            ("DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS", "true"),
            ("DISPOSABLE_EMAIL_CACHE", "false"),
            ("DISPOSABLE_EMAIL_CACHE_STORE", "redis"),
            ("DISPOSABLE_EMAIL_CACHE_KEY", "other:key"),
            ("DISPOSABLE_EMAIL_CACHE_TTL", "2"),
            ("DISPOSABLE_EMAIL_RELOAD_INTERVAL", "0"),
            ("DISPOSABLE_EMAIL_FETCH_TIMEOUT", "5"),
            ("DISPOSABLE_EMAIL_FETCH_MAX_BYTES", "1000"),
            ("DISPOSABLE_EMAIL_MIN_DOMAINS", "500"),
            ("DISPOSABLE_EMAIL_MX_CACHE_TTL", "60"),
            ("DISPOSABLE_EMAIL_MX_CACHE_SIZE", "0"),
        ]);
        assert_eq!(config.sources.len(), 2);
        assert_eq!(config.sources().unwrap()[1].as_str(), "/etc/lists/extra.json");
        assert_eq!(config.storage.as_deref(), Some("/var/lib/app/domains.json"));
        assert!(config.whitelist.iter().any(|domain| domain == "mail.example"));
        assert!(config.include_subdomains);
        assert!(!config.cache_enabled);
        assert_eq!(config.cache_store.as_deref(), Some("redis"));
        assert_eq!(config.cache_key, "other:key");
        assert_eq!(config.cache_ttl, Duration::from_secs(120));
        assert!(config.reload_interval.is_zero());
        assert_eq!(config.fetch_timeout, Duration::from_secs(5));
        assert_eq!(config.fetch_max_bytes, 1000);
        assert_eq!(config.min_domains, 500);
        assert_eq!(config.mx_cache_ttl, Duration::from_secs(60));
        assert_eq!(config.mx_cache_capacity, 0);
    }

    #[test]
    fn a_bad_source_is_reported_by_sources() {
        let config = from(&[("DISPOSABLE_EMAIL_SOURCES", "http://a.example/list.json")]);
        assert!(matches!(config.sources(), Err(SourceError::InsecureScheme(_))));
    }

    #[test]
    fn debug_output_never_shows_a_sources_credentials_or_query() {
        let config = from(&[(
            "DISPOSABLE_EMAIL_SOURCES",
            "https://user:secret@example.com/list.json?token=abc, https://lists.example/list.json?key=abc, /etc/lists.json",
        )]);
        let shown = format!("{config:?}");
        assert!(
            shown.contains("<not a usable source>")
                && shown.contains("https://lists.example/list.json")
                && shown.contains("/etc/lists.json"),
            "{shown}"
        );
        for hidden in ["secret", "token", "abc", "user@"] {
            assert!(!shown.contains(hidden), "{hidden}: {shown}");
        }
    }
}
