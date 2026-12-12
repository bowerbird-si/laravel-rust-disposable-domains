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
fragment, a query that holds a value without a name (`?token` instead of `?token=...`, which HTTP
clients trace as it is), relative paths, and `file://` URLs with a host, a query or a fragment are
refused, and the application does not start. An error names the source by its position and never
shows its credentials or its query. The command merges every source; a list must be an array of
strings.

jsDelivr is a free service without an uptime guarantee, as the PHP package notes. Keep the bundled
list as the fallback, or name a source you control.

PHP also reads the legacy `source` key when `sources` is empty. The port does not.

### `DISPOSABLE_EMAIL_STORAGE`

The file that holds the updated list: PHP's `storage`. The default is
`storage/framework/disposable_domains.json` under the application's base path, as in PHP. The file holds
a JSON array of domain names, sorted and without duplicates, which PHP's package reads too.

### `DISPOSABLE_EMAIL_WHITELIST`

Domains that are never disposable, comma-separated: PHP's `whitelist`. Default: none. Entries are
normalised, so `MAIL.example.org` whitelists `mail.example.org`. A whitelisted domain also lets its
subdomains pass, unless they are listed themselves.

### `DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS`

`true` to treat subdomains of listed domains as disposable too: PHP's `include_subdomains`. Default:
`false`. A dot marks the boundary: `subdomainmailinator.com` is not a subdomain of `mailinator.com`.

### `DISPOSABLE_EMAIL_CACHE`

`false` to keep the list out of the application's cache: PHP's `cache.enabled`. Default: `true`. With
the cache off nothing is read from or written to the cache, `publish()` and `flush_cache()` do
nothing, and `DISPOSABLE_EMAIL_CACHE_STORE` is not checked.

### `DISPOSABLE_EMAIL_CACHE_STORE`

The cache store that holds the list: PHP's `cache.store`. The default is the application's default
store. A store that every process shares, such as Redis or the database, carries an update to all of
them; see [Updating the list](updating-the-list.md). A store that the application does not have stops
it when it starts.

### `DISPOSABLE_EMAIL_CACHE_KEY`

The cache key of the list: PHP's `cache.key`. Default: `disposable_email:domains`. It comes from this
setting or from `with_config`, and is read when the application starts. The port keeps two more keys
next to it: one with `:stamp` appended, for the date of the last update, and one with `:lock`
appended, which writers hold while they write the list and its stamp.

## The port's own settings

### `DISPOSABLE_EMAIL_BLACKLIST`

Extra domains that are disposable, comma-separated, on top of the list. Default: none. PHP has no such
setting.

### `DISPOSABLE_EMAIL_CACHE_TTL`

How long the cache keeps the list, in minutes. Default: a year. The framework's cache has no entry that
never expires, like PHP's `forever`, so the list is stored for a year. When the entry expires, the
service falls back to the storage file, and a process whose list comes from the storage file stores
the list again at its next reload.

### `DISPOSABLE_EMAIL_RELOAD_INTERVAL`

How often the server and the queue workers of a running application look at the storage file and the
cache for a newer list, in minutes. Default: `15`. `0` turns it off. The check reads the file's
modification time and one small cache entry; it reads a list only when one of them changed.

### `DISPOSABLE_EMAIL_FETCH_TIMEOUT`

The longest time one fetch may take, body included, in seconds. Default: `30`. Zero is refused.

### `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`

The greatest size of a fetched list, in bytes. Default: 16 MiB. The same limit applies to the storage
file, to the merged list an update stores, and to the JSON array inside a cached value. The cache
repository returns the whole value in memory. The package checks its size before parsing the list:
a cached value larger than this setting plus 256 bytes for its metadata wrapper is skipped. The
separate cache stamp has no byte limit of its own. Zero is refused.

### `DISPOSABLE_EMAIL_MIN_DOMAINS`

The smallest list the service puts in effect, wherever it comes from: an update, the storage file, the
cache, or a list set in code while the application runs. A smaller one is refused and nothing is
written. Default: `1`, so an empty list is never loaded. Raise it when a source that returns a
truncated list should not replace the stored one.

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
  Errors never show the query of a source's URL, which may hold a token.
- `mx_resolver` takes an `MxResolver`: PHP's `setMxResolver`. The default resolves with the system's
  DNS configuration.
- `domains` starts from a list set in code instead of the storage file and the bundled list, and the
  cache is not read when the application starts. The list has no date, so the reload leaves it alone
  until the command or `reload()` changes it.

The three apply on their own: a resolver works with a list set in code too.

The core crate's `Builder` has the same options and every setting above for an application without
Laravel.
