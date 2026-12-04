//! Framework-free core of the Rust port of `propaganistas/laravel-disposable-email`.
//!
//! Upstream: <https://github.com/Propaganistas/Laravel-Disposable-Email>
#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// The version of this crate.
///
/// ```
/// assert!(!laravel_rust_disposable_domains_core::version().is_empty());
/// ```
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
