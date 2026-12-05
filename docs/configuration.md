# Configuration

This page lists every setting of laravel-rust-disposable-domains: its default, the PHP setting it comes from and what it changes.

The settings are PHP's `config/disposable-email.php`. Each one is read from an environment variable,
and an application changes them in `with_config`, as for any other config section:

```rust
use laravel::Application;
use laravel_rust_disposable_domains::DisposableDomainsConfig;

let _builder = Application::configure().with_config(|config, _| {
    let disposable = config.section_mut::<DisposableDomainsConfig>();

    disposable.whitelist.push("mail.example.org".to_owned());
    disposable.include_subdomains = true;
});
```

## PHP's settings

### `DISPOSABLE_EMAIL_SOURCES`

Where `disposable:update` fetches lists from, comma-separated: PHP's `sources`. Each source is a JSON
array of domain names. The default is the list of
[disposable/disposable-email-domains](https://github.com/disposable/disposable-email-domains) through
jsDelivr:

```text
https://cdn.jsdelivr.net/gh/disposable/disposable-email-domains@master/domains.json
```

A source is an `https` URL or the absolute path of a file. `http` URLs, URLs with credentials or a
fragment, relative paths, and `file://` URLs with a host, a query or a fragment are refused, and the
application does not start. The command merges every source; a list must be an array of strings.

jsDelivr is a free service without an uptime guarantee, as the PHP package notes. Keep the bundled
list as the fallback, or name a source you control.

PHP also reads the legacy `source` key when `sources` is empty. The port does not.

### `DISPOSABLE_EMAIL_STORAGE`

The file that holds the updated list: PHP's `storage`. The default is
`storage/framework/disposable_domains.json` under the application's base path, as in PHP. The file holds
a JSON array of domain names, sorted and without duplicates, which PHP's package reads too.

### `DISPOSABLE_EMAIL_WHITELIST`

Domains that are never disposable, comma-separated: PHP's `whitelist`. Default: none.

### `DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS`

`true` to treat subdomains of listed domains as disposable too: PHP's `include_subdomains`. Default:
`false`. A dot marks the boundary: `subdomainmailinator.com` is not a subdomain of `mailinator.com`.

### `DISPOSABLE_EMAIL_CACHE`

`false` to keep the list out of the application's cache: PHP's `cache.enabled`. Default: `true`.

### `DISPOSABLE_EMAIL_CACHE_STORE`

The cache store that holds the list: PHP's `cache.store`. The default is the application's default
store. A store that every process shares, such as Redis or the database, carries an update to all of
them; see [Updating the list](updating-the-list.md).

### `DISPOSABLE_EMAIL_CACHE_KEY`

The cache key of the list: PHP's `cache.key`. Default: `disposable_email:domains`. The port keeps a
second key, with `:stamp` appended, for the time of the last update.

## The port's own settings

### `DISPOSABLE_EMAIL_BLACKLIST`

Extra domains that are disposable, comma-separated, on top of the list. Default: none. PHP has no such
setting.

### `DISPOSABLE_EMAIL_CACHE_TTL`

How long the cache keeps the list, in minutes. Default: a year. The framework's cache has no entry that
never expires, like PHP's `forever`, so the list is stored for a year. When the entry expires, the
service falls back to the storage file, and the next reload stores the list again.

### `DISPOSABLE_EMAIL_RELOAD_INTERVAL`

How often a running application looks at the storage file and the cache for a newer list, in minutes.
Default: `15`. `0` turns it off. The check reads the file's modification time and one small cache entry;
it reads a list only when one of them changed.

### `DISPOSABLE_EMAIL_FETCH_TIMEOUT`

The longest time one fetch may take, body included, in seconds. Default: `30`. Zero is refused.

### `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`

The greatest size of a fetched list, in bytes. Default: 16 MiB. The same limit applies to the storage
file. Zero is refused.

### `DISPOSABLE_EMAIL_MIN_DOMAINS`

The smallest list `disposable:update` accepts. A smaller one is refused and nothing is written.
Default: `1`. Raise it when a source that returns a truncated list should not replace the stored one.

### `DISPOSABLE_EMAIL_MX_CACHE_TTL` and `DISPOSABLE_EMAIL_MX_CACHE_SIZE`

How long resolved mail exchangers are remembered, in seconds, and for how many domains at most.
Defaults: `300` and `10000`. A size of `0` remembers none. See [MX inspection](mx-inspection.md).

## Giving the provider a fetcher, a resolver or a list

Three things are values in Rust where PHP names a class or calls a method:

```rust
use laravel_rust_disposable_domains::{DisposableDomainsServiceProvider, Domains};

let provider = DisposableDomainsServiceProvider::new()
    .fetcher(MyFetcher)
    .mx_resolver(MyResolver)
    .domains(Domains::new(["mail.example.org"]));
```

- `fetcher` takes anything that implements `Fetcher`: PHP's `fetcher` setting. The default,
  `LaravelFetcher`, uses the framework's HTTP client, so its timeouts, proxies and certificates apply.
- `mx_resolver` takes an `MxResolver`: PHP's `setMxResolver`. The default resolves with the system's
  DNS configuration.
- `domains` starts from a list set in code instead of the storage file, the cache and the bundled list.

The core crate's `Builder` has the same options and every setting above for an application without
Laravel.
