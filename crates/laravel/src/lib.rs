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
//! bundled with the package. `disposable:update` fetches the sources, writes the storage file and
//! publishes the list to the cache. A running application looks at the storage file and the cache
//! again every [`DISPOSABLE_EMAIL_RELOAD_INTERVAL`](DisposableDomainsConfig) minutes.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cache;
mod command;
mod config;
mod fetcher;
mod provider;
mod refresh;
mod rule;

use laravel::container::Inject;

pub use config::DisposableDomainsConfig;
pub use fetcher::LaravelFetcher;
pub use laravel_rust_disposable_domains_core::testing;
pub use laravel_rust_disposable_domains_core::{
    DEFAULT_SOURCE, Domains, FetchError, FetchRequest, Fetcher, ListSource, MxError, MxResolver, Source,
    SourceError, bundled,
};
pub use provider::DisposableDomainsServiceProvider;
pub use refresh::refresh;
pub use rule::Indisposable;

/// The `DisposableDomains` service of the application, as the handlers, commands and rules get
/// it. PHP's `DisposableDomains` facade.
///
/// ```
/// use laravel::container::Inject;
/// use laravel_rust_disposable_domains::DisposableDomains;
///
/// async fn blocked(address: &str, domains: Inject<DisposableDomains>) -> bool {
///     domains.is_disposable(address)
/// }
/// ```
pub type DisposableDomains = laravel_rust_disposable_domains_core::DisposableDomains;

/// Resolves the application's `DisposableDomains` service. PHP's `DisposableDomains::isDisposable()`
/// through the facade.
pub async fn domains() -> laravel::Result<Inject<DisposableDomains>> {
    laravel::resolve::<DisposableDomains>().await
}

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
