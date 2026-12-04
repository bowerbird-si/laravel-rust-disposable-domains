# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

### Added

- The package scaffold, with the domain list bundled by propaganistas/laravel-disposable-email 3.0.1
  (109,388 domains) generated from the upstream file.
- `laravel-rust-disposable-domains-core`, the framework-free core: domain normalisation, the `Domains`
  list, matching with whitelist, blacklist and subdomains, MX inspection behind an `MxResolver` trait
  (`hickory-resolver` with the `hickory` feature), the storage file, and updates from `https` URLs and
  files through a `Fetcher` trait.
