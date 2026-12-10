# Migrating from PHP

Maps every call of propaganistas/laravel-disposable-email to its equivalent in laravel-rust-disposable-domains when moving an application from PHP.

The port follows PHP 3.0.1. Where it does something else on purpose, the table says so, and the README's
"Differences from PHP" gives the reason.

## Setup

| PHP | Rust |
| --- | --- |
| `composer require propaganistas/laravel-disposable-email` (the provider is discovered) | Add the crate and register `DisposableDomainsServiceProvider` in `with_providers` |
| `php artisan vendor:publish --tag=laravel-disposable-email`, then edit `config/disposable-email.php` | Set `DISPOSABLE_EMAIL_*` environment variables, or change `DisposableDomainsConfig` in `with_config` |
| `'indisposable' => '…'` in `validation.php` | Nothing: the rule has a built-in message. `Indisposable::new().message("..")` sets another one; it takes a `&'static str` and the message is not looked up in the translations |

## Configuration

| PHP setting | Rust setting |
| --- | --- |
| `sources` | `DISPOSABLE_EMAIL_SOURCES` |
| `source` (legacy) | Not read |
| `fetcher` | `DisposableDomainsServiceProvider::fetcher(..)` |
| `storage` | `DISPOSABLE_EMAIL_STORAGE` |
| `whitelist` | `DISPOSABLE_EMAIL_WHITELIST` |
| `include_subdomains` | `DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS` |
| `cache.enabled` | `DISPOSABLE_EMAIL_CACHE` |
| `cache.store` | `DISPOSABLE_EMAIL_CACHE_STORE` |
| `cache.key` | `DISPOSABLE_EMAIL_CACHE_KEY` |

See [Configuration](configuration.md) for defaults and for the settings the port adds.

## Validation

Side by side, a PHP form validation rule and service check translate directly to a Rust input struct and injected service:

```php
// PHP (propaganistas/laravel-disposable-email)
$request->validate([
    'email' => ['required', 'email', 'indisposable'],
    'work_email' => ['nullable', 'email', 'indisposable:mx'],
]);

if (DisposableDomains::isDisposable($address)) {
    // reject
}
```

```rust
// Rust (laravel-rust-disposable-domains)
use laravel::container::Inject;
use laravel_rust_disposable_domains::{DisposableDomains, Indisposable};

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(required, email, Indisposable::new())]
    email: String,
    #[validate(email, Indisposable::with_mx())]
    work_email: Option<String>,
}

async fn check(address: &str, domains: Inject<DisposableDomains>) -> bool {
    domains.is_disposable(address)
}
```

| PHP | Rust |
| --- | --- |
| `['email', 'indisposable']` | `#[validate(email, Indisposable::new())]` |
| `['email', new Indisposable]` | the same |
| `['email', 'indisposable:mx']` | `#[validate(email, Indisposable::with_mx())]` |
| `(new Indisposable)->inspectMxRecords()` | `Indisposable::with_mx()`, or `Indisposable::new().inspect_mx_records()` |
| `(new Indisposable)->setParameters(['mx'])` | `Indisposable::with_mx()` |

Keep `email` next to the rule or leave it out: the rule makes the same check itself and shows the same
message.

The rule never passes an address it cannot check. When the `email` rule accepts an address whose domain
is not a DNS name, such as a label that starts with a hyphen, the rule fails it with the `email` rule's
message; PHP's rule passes it.

## The service

Get the service with `Inject<DisposableDomains>` in a handler, a command or a tick, or with
`domains().await?` anywhere else in the application. That stands in for PHP's `DisposableDomains`
facade and its container binding `disposable_email.domains`: the service is bound by its type, and
there is no string key.

| PHP | Rust |
| --- | --- |
| `DisposableDomains::isDisposable($email)` | `domains.is_disposable(email)` |
| `DisposableDomains::isDisposable($email, true)` | `domains.is_disposable_with_mx(email).await?` |
| `DisposableDomains::isNotDisposable($email)` | `domains.is_not_disposable(email)` |
| `DisposableDomains::isIndisposable($email)` | `domains.is_indisposable(email)` |
| `DisposableDomains::isNotDisposable($email, true)` | `domains.is_not_disposable_with_mx(email).await?` |
| `DisposableDomains::isIndisposable($email, true)` | `domains.is_indisposable_with_mx(email).await?` |
| `DisposableDomains::getDomains()` | `domains.domains()` (without the whitelist removed) |
| `DisposableDomains::getWhitelist()` | `domains.whitelist()` |
| `DisposableDomains::getIncludeSubdomains()` | `domains.include_subdomains()` |
| `DisposableDomains::getStoragePath()` | `domains.storage_path()` |
| `DisposableDomains::getCacheKey()` | `cache_key()` |
| `DisposableDomains::bootstrap()` | `reload().await?` |
| `DisposableDomains::flushStorage()` | `flush_storage().await?` |
| `DisposableDomains::flushCache()` | `flush_cache().await?` |
| `DisposableDomains::saveToCache($domains)` | `publish(domains).await?` |
| `DisposableDomains::saveToStorage($domains)` | `domains.save(ListSnapshot::new(list, Some(updated_at), ListSource::Custom))?` (`updated_at` in Unix milliseconds) |
| `DisposableDomains::setWhitelist(..)` | `DISPOSABLE_EMAIL_WHITELIST`, or `with_config` |
| `DisposableDomains::setIncludeSubdomains(..)` | `DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS`, or `with_config` |
| `DisposableDomains::setStoragePath(..)` | `DISPOSABLE_EMAIL_STORAGE`, or `with_config` |
| `DisposableDomains::setCacheKey(..)` | `DISPOSABLE_EMAIL_CACHE_KEY`, or `with_config` |
| `DisposableDomains::setMxResolver(..)` | `DisposableDomainsServiceProvider::mx_resolver(..)` |
| `new DisposableDomains($cache)` | the provider builds the service; `Builder` does for the core crate |

The setters change the object for later calls in PHP. The port's service is one instance for every
request, so its settings come from the configuration when the application starts.

## The command

| PHP | Rust |
| --- | --- |
| `php artisan disposable:update` | `laravel disposable:update` |
| `Schedule::command('disposable:update')->daily()` | `schedule.command("disposable:update").daily()` |
| A class implementing `Contracts\Fetcher` with `handle($url): array` | A type implementing `Fetcher`, whose `fetch` takes a `FetchRequest` and returns the response body |

A fetcher in Rust returns the raw body; the service checks that it is a JSON array of domain names. It
only sees `https` URLs: a file source is read by the service. See
[Updating the list](updating-the-list.md).

## The bundled list and the fixtures

The package ships the same `domains.json` as PHP 3.0.1, generated from the upstream file by
`scripts/generate_domains.py`. Every call in the tables above is checked against
[fixtures](https://github.com/bowerbird-si/laravel-rust-disposable-domains/tree/main/conformance/fixtures)
that the PHP package generated; [`parity.toml`](https://github.com/bowerbird-si/laravel-rust-disposable-domains/blob/main/parity.toml)
lists each one.
