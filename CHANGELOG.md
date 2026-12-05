# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

### Added

- A Rust port of propaganistas/laravel-disposable-email 3.0.1 for Laravel for Rust: every PHP ability
  is covered by a test or listed as a deliberate difference in `parity.toml` (34 covered, 19 different).
- `laravel-rust-disposable-domains-core`, the framework-free core: domain normalisation (IDNA, the part
  after the last `@`, one root dot removed), the `Domains` list, matching with whitelist, blacklist and
  subdomains, MX inspection behind an `MxResolver` trait (`hickory-resolver` with the `hickory`
  feature), the storage file with atomic writes, and updates from `https` URLs and files through a
  `Fetcher` trait.
- `laravel-rust-disposable-domains`, the Laravel for Rust adapter: `DisposableDomainsConfig` with PHP's
  settings as `DISPOSABLE_EMAIL_*` environment variables, `DisposableDomainsServiceProvider`,
  `LaravelFetcher`, the `Indisposable` validation rule with `Indisposable::with_mx()`, the
  `disposable:update` command, the reload tick, and `domains()`, `reload()`, `flush_storage()`,
  `flush_cache()`, `publish()` and `cache_key()` for PHP's methods on the service.
- The domain list bundled by propaganistas/laravel-disposable-email 3.0.1 (109,388 domains), generated
  from the upstream file by `scripts/generate_domains.py`.
- A blacklist of extra disposable domains, on top of the list.
- `conformance/`: 105 cases run through the PHP package in a pinned image, and the same cases through
  the port.
- A `fuzz` crate with a `domain` target and a `bypass` target.

### Fixed

Compared with the PHP package:

- A quoted local part that holds an `@` (`"a@b"@yopmail.com`) no longer passes the rule.
- The Unicode spelling and a full-width spelling of a listed domain no longer pass the rule.
- The whitelist always wins: over a listed parent domain, over a listed mail exchanger, and over a
  list that came from the cache.
- `disposable:update` no longer stores an empty list when no source is configured, and a failed
  source leaves the stored list untouched.
