//! Framework-free core of the Rust port of `propaganistas/laravel-disposable-email`.
//!
//! Upstream: <https://github.com/Propaganistas/Laravel-Disposable-Email>
//!
//! A [`DisposableDomains`] service answers one question about an email address: does its domain
//! belong to a disposable email service such as Mailinator? The list it checks against comes from
//! the storage file, else from the list bundled with the crate, and it can be replaced at runtime
//! with [`DisposableDomains::update`] without a new release of the application.
//!
//! ```
//! use laravel_rust_disposable_domains_core::{Domains, DisposableDomains};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let disposable = DisposableDomains::builder()
//!     .whitelist(["mail.example"])
//!     .blacklist(["throwaway.example"])
//!     .include_subdomains(true)
//!     .domains(Domains::new(["yopmail.example", "mail.example", "forum.guerilla.example"]))
//!     .build()?;
//!
//! assert!(disposable.is_disposable("someone@YOPMAIL.example"));
//! assert!(disposable.is_disposable("someone@www.forum.guerilla.example"));
//! assert!(!disposable.is_disposable("someone@example.org"));
//! // The whitelist always wins.
//! assert!(!disposable.is_disposable("someone@news.mail.example"));
//! assert!(!disposable.is_not_disposable("someone@throwaway.example"));
//! # Ok(())
//! # }
//! ```
//!
//! The Laravel for Rust adapter, `laravel-rust-disposable-domains`, wires the service into an
//! application: configuration, the `Indisposable` validation rule, the cache and the
//! `disposable:update` command.
//!
//! # How a domain is matched
//!
//! Every domain is [normalised](normalize_domain) first: IDNA to ASCII, lowercase, and without its
//! final root dot. A normalised domain is disposable when
//!
//! 1. it is not on the whitelist, and
//! 2. it is on the list or the blacklist, or, with `include_subdomains`, one of its parent domains
//!    is, where a whitelisted parent does not count.
//!
//! With MX inspection, the same test runs on each of the domain's mail exchangers, and parents count
//! whatever `include_subdomains` says.
//!
//! # Differences from PHP
//!
//! - The domain is the part after the *last* `@`, so a quoted local part that contains an `@`
//!   (`"a@b"@example.com`) cannot hide it.
//! - Domains are normalised (IDNA, case, root dot) on the list, the whitelist, the blacklist, the
//!   address and the MX targets alike.
//! - The whitelist always wins: a whitelisted domain passes even when a listed parent domain or a
//!   listed mail exchanger would match it.
//! - Lookups are hash lookups, not a scan of the list.
//! - MX inspection only asks DNS when the address itself is not on the list, skips the null MX
//!   (`.`), and memoizes targets in a bounded cache with a time to live. A failed lookup is not
//!   remembered.
//! - The storage file is written atomically, and an update that fails leaves it untouched.
//! - Every list has a date, in milliseconds since the Unix epoch, and the service keeps the newest:
//!   while it runs, it takes a list from the storage file or from the cache only when that is
//!   newer than the list in effect. A list that is too small
//!   ([`Builder::min_domains`](Builder::min_domains)), or that is dated further ahead of the
//!   clock than a day, is refused.
//! - A list is never empty, never more than [`MAX_ENTRIES`] names, and a fetched one never larger
//!   than the size limit ([`Builder::fetch_limits`](Builder::fetch_limits)), whichever way it
//!   comes in: a source, the storage file, or the cache. A domain is not read as a name when its
//!   input is over [`MAX_DOMAIN_INPUT`] bytes.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod domain;
mod fetch;
#[cfg(feature = "hickory")]
mod hickory;
mod list;
mod mx;
mod service;
mod source;
mod storage;

#[cfg(feature = "bundled-domains")]
pub mod bundled;
pub mod testing;

pub use domain::{MAX_DOMAIN_INPUT, email_domain, normalize_domain};
pub use fetch::{FetchError, FetchFuture, FetchRequest, Fetcher};
#[cfg(feature = "hickory")]
pub use hickory::{DEFAULT_LOOKUP_TIMEOUT, HickoryMxResolver};
pub use list::{Domains, MAX_ENTRIES, ParseError};
pub use mx::{MxError, MxFuture, MxLookupError, MxResolver};
pub use service::{
    BuildError, Builder, DEFAULT_FETCH_TIMEOUT, DEFAULT_MAX_BYTES, DEFAULT_MX_CACHE_CAPACITY,
    DEFAULT_MX_CACHE_TTL, DEFAULT_SOURCE, DisposableDomains, Fetched, ListError, ListSnapshot, ListSource,
    MAX_CLOCK_SKEW, UpdateError, UpdateReport,
};
pub use source::{Source, SourceError, redacted_url};
pub use storage::StorageError;

/// The version of this crate.
///
/// ```
/// assert_eq!(laravel_rust_disposable_domains_core::version(), env!("CARGO_PKG_VERSION"));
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
