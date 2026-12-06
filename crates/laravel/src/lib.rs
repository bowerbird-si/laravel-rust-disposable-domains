//! The Laravel for Rust adapter of the Rust port of `propaganistas/laravel-disposable-email`: the
//! `Indisposable` validation rule, the `disposable:update` command, and the `DisposableDomains`
//! service behind them.
//!
//! Upstream: <https://github.com/Propaganistas/Laravel-Disposable-Email>
//!
//! Register the [service provider](DisposableDomainsServiceProvider), then use the rule:
//!
//! ```no_run
//! use laravel::validation::Valid;
//! use laravel_rust_disposable_domains::{DisposableDomainsServiceProvider, Indisposable};
//!
//! let _application = laravel::Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(DisposableDomainsServiceProvider::new());
//!     })
//!     .with_routing(|routing, _| {
//!         routing.web(|route| {
//!             route.post("/signup", signup);
//!         });
//!     })
//!     .create();
//!
//! #[laravel::input]
//! #[validate(anyone)]
//! struct Signup {
//!     #[validate(required, email, Indisposable::new())]
//!     email: String,
//! }
//!
//! /// `POST /signup`: the handler runs once the address passed every rule.
//! async fn signup(Valid(form): Valid<Signup>) -> String {
//!     format!("signed up {}", form.email)
//! }
//! ```
//!
//! # Configuration
//!
//! The settings are PHP's `config/disposable-email.php`, read from the environment with the
//! `DISPOSABLE_EMAIL_` prefix: [`DisposableDomainsConfig`] lists every variable and its default.
//!
//! # Where the list comes from
//!
//! The service loads the newest of the storage file, the list published in the cache and the list
//! bundled with the package: the storage file or the bundled list when the application starts,
//! then a newer list from the cache. `disposable:update` fetches the sources, writes the storage
//! file and publishes the list to the cache. A running application looks at the storage file and
//! the cache again every [`DISPOSABLE_EMAIL_RELOAD_INTERVAL`](DisposableDomainsConfig) minutes,
//! and takes a list only when it is newer than the one in effect.
//!
//! Every list has its date in milliseconds since the Unix epoch. A list with fewer domain names
//! than [`DISPOSABLE_EMAIL_MIN_DOMAINS`](DisposableDomainsConfig), or one dated more than a day
//! ahead of the application's clock, is refused. A list set in code with
//! [`DisposableDomainsServiceProvider::domains`] has no date, so the reload leaves it alone: only
//! an update or [`reload`] changes it.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cache;
mod command;
mod config;
mod fetcher;
mod manage;
mod provider;
mod refresh;
mod rule;

pub use config::DisposableDomainsConfig;
pub use fetcher::LaravelFetcher;
pub use laravel_rust_disposable_domains_core::FetchFuture;
#[cfg(feature = "bundled-domains")]
pub use laravel_rust_disposable_domains_core::bundled;
pub use laravel_rust_disposable_domains_core::testing;
pub use laravel_rust_disposable_domains_core::{
    DEFAULT_SOURCE, Domains, FetchError, FetchRequest, Fetcher, ListError, ListSnapshot, ListSource,
    MAX_CLOCK_SKEW, MxError, MxResolver, Source, SourceError,
};
pub use manage::{cache_key, domains, flush_cache, flush_storage, publish, reload};
pub use provider::DisposableDomainsServiceProvider;
pub use refresh::refresh;
pub use rule::Indisposable;

/// The `DisposableDomains` service of the application: PHP's
/// `Propaganistas\LaravelDisposableEmail\DisposableDomains`.
///
/// Get it with [`domains`], or as `Inject<DisposableDomains>` in a handler, a command or a tick.
pub type DisposableDomains = laravel_rust_disposable_domains_core::DisposableDomains;

/// The version of this crate.
///
/// ```
/// assert_eq!(laravel_rust_disposable_domains::version(), env!("CARGO_PKG_VERSION"));
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert_eq!(super::version(), env!("CARGO_PKG_VERSION"));
    }
}
