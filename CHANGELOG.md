# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

## [0.5.0] - 2026-12-27

Requires `laravel-rust` 0.7 (was 0.5).

### Changed

- **Breaking:** requires `laravel-rust` 0.7 (was 0.5).

### Migration from 0.4
Update both dependencies if you use the Laravel adapter.
Before:

```toml
[dependencies]
laravel-rust = "0.5"
laravel-rust-disposable-domains = "0.4"
```

After:

```toml
[dependencies]
laravel-rust = "0.7"
laravel-rust-disposable-domains = "0.5"
```

If you use only `laravel-rust-disposable-domains-core`, update it to `"0.5"`. The core crate remains independent of Laravel.

## [0.4.0] - 2026-12-23

Requires `laravel-rust` 0.5 (was 0.4).

### Changed

- **Breaking:** requires `laravel-rust` 0.5 (was 0.4).

### Added

- A Discord community badge, a "Questions and help" contact in the issue chooser and `SUPPORT.md`.

### Fixed

- The install commands and requirement lines in the README and the guides name the current versions.

### Migration from 0.3

Update both dependencies if you use the Laravel adapter.

Before:

```toml
[dependencies]
laravel-rust = "0.4"
laravel-rust-disposable-domains = "0.3"
```

After:

```toml
[dependencies]
laravel-rust = "0.5"
laravel-rust-disposable-domains = "0.4"
```

If you use only `laravel-rust-disposable-domains-core`, update it to `"0.4"`. The core crate remains independent of Laravel.

## [0.3.0] - 2026-12-17

Requires `laravel-rust` 0.4 (was 0.3).

### Changed

- **Breaking:** requires `laravel-rust` 0.4 (was 0.3).

### Migration from 0.2

Update both dependencies if you use the Laravel adapter.

Before:

```toml
[dependencies]
laravel-rust = "0.3"
laravel-rust-disposable-domains = "0.2"
```

After:

```toml
[dependencies]
laravel-rust = "0.4"
laravel-rust-disposable-domains = "0.3"
```

If you use only `laravel-rust-disposable-domains-core`, update it to `"0.3"`. The core crate remains independent of Laravel.

## [0.2.1] - 2026-12-12

### Fixed

- Reject an email domain over 4 KiB before the framework runs IDNA, with the same email validation message.
- Verify that failed updates preserve the active list, the packaged crate includes the bundled list
  and licence, and the HTTP fetcher rejects redirects, stalled bodies and broken streams.
- Clarify the cache read limits, concurrent writes on stores without locks, and how `reload()` selects a list.

## [0.2.0] - 2026-12-11

Requires `laravel-rust` 0.3 (was 0.2).

### Changed

- **Breaking:** requires `laravel-rust` 0.3 (was 0.2). The email rule keeps the same validation message on invalid input.

### Migration from 0.1

Update both dependencies in `Cargo.toml`. Keep any existing feature flags.

Before

```toml
[dependencies]
laravel-rust = "0.2"
laravel-rust-disposable-domains = "0.1"
```

After

```toml
[dependencies]
laravel-rust = "0.3"
laravel-rust-disposable-domains = "0.2"
```

No changes to the service provider or validation rules are needed.

## [0.1.0] - 2026-12-09

### Added

- A Rust port of propaganistas/laravel-disposable-email 3.0.1 for Laravel for Rust: every PHP ability
  is covered by a test or listed as a deliberate difference in `parity.toml` (28 covered, 34 different).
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
- `conformance/`: 106 cases run through the PHP package in a pinned image, and the same cases through
  the port.
- A `fuzz` crate with a `domain` target and a `bypass` target.
- Every list carries its date in milliseconds since the Unix epoch, and the service keeps the newest:
  `DisposableDomains::snapshot()` with `ListSnapshot`, the list with its date and its origin.
- `Builder::clock`, which lets the service refuse a list dated more than a day ahead.
- `redacted_url`, which removes the credentials and the query of a URL for error messages and log
  lines.
- Limits that hold wherever a list comes from, be it a source, the storage file, the cache or a call:
  no list is ever empty, each holds at least `DISPOSABLE_EMAIL_MIN_DOMAINS` domains and at most a
  million, and none is larger than `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`. Only regular files are read.
- Writers to the cache hold a lock and never replace a newer list; a publication that went wrong
  is forgotten and repaired from the storage file, and one that cannot get the lock in time is
  reported instead of silently skipped. `reload()` takes a newer cached list even when the
  storage file cannot be read.
- No error, log line or `Debug` output shows the credentials or the query of a source's URL.

### Fixed

Compared with the PHP package:

- An address whose quoted local part holds an `@` no longer passes the rule.
- The Unicode spelling and a full-width spelling of a listed domain no longer pass the rule.
- The whitelist always wins: over a listed parent domain, over a listed mail exchanger, and over a
  list that came from the cache.
- `disposable:update` no longer stores an empty list when no source is configured, and a failed
  source leaves the stored list untouched.
- An address whose domain is not a DNS name, although the `email` rule accepts it, no longer passes
  the rule.
