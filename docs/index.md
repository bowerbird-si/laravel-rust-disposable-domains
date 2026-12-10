# laravel-rust-disposable-domains guide

Documentation for laravel-rust-disposable-domains, the Laravel for Rust port of propaganistas/laravel-disposable-email.

## Start

| If you want to… | Read |
| --- | --- |
| Install the crate, register the provider and reject a first disposable address | [Getting started](getting-started.md) |
| Configure sources, storage, whitelist, blacklist, cache and reload limits | [Configuration](configuration.md) |

## Guides

| If you want to… | Read |
| --- | --- |
| Refresh the domain list with `disposable:update` across one or many servers | [Updating the list](updating-the-list.md) |
| Reject addresses whose mail exchangers belong to a disposable service | [MX inspection](mx-inspection.md) |

## Cookbook

| If you want to… | Read |
| --- | --- |
| Copy tested recipes for forms, custom fetchers, offline tests and rollbacks | [Cookbook](cookbook.md) |

## Reference

| If you want to… | Read |
| --- | --- |
| Look up error variants, startup rejections, cache locks and cluster drift | [Troubleshooting](troubleshooting.md) |

## Migrating

| If you want to… | Read |
| --- | --- |
| Map every `propaganistas/laravel-disposable-email` call to its Rust equivalent | [Migrating from PHP](migrating-from-php.md) |

Community package, not affiliated with Laravel.
