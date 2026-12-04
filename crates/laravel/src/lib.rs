//! The Laravel for Rust adapter of the Rust port of `propaganistas/laravel-disposable-email`: the
//! `Indisposable` validation rule, the `disposable:update` command and the `DisposableDomains` service.
//!
//! Upstream: <https://github.com/Propaganistas/Laravel-Disposable-Email>
//!
//! ```
//! assert_eq!(laravel_rust_disposable_domains::version(), env!("CARGO_PKG_VERSION"));
//! ```
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The version of this crate.
///
/// ```
/// assert!(!laravel_rust_disposable_domains::version().is_empty());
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
