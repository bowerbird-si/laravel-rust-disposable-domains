# Troubleshooting

Diagnose startup rejections, update failures, cache lock contention, MX resolver errors and multi-server list drift in laravel-rust-disposable-domains.

## Error reference

### Source validation (`SourceError`)

Checked at startup for every entry in `DISPOSABLE_EMAIL_SOURCES` and by `Source::parse`.

| Error | Cause | Fix |
| --- | --- | --- |
| `SourceError::Empty` | Blank entry or trailing comma in `DISPOSABLE_EMAIL_SOURCES`. | Remove empty entries from the comma-separated list. |
| `SourceError::InvalidUrl` | Entry contains `://` or `//` but cannot be parsed as a URL. | Check the URL syntax; error output omits the raw URL so secrets are not logged. |
| `SourceError::InsecureScheme` | URL uses `http://` or another non-HTTPS scheme. | Switch the source to `https://` or an absolute file path. |
| `SourceError::NoHost` | `https://` URL has no host component. | Provide a valid hostname. |
| `SourceError::Credentials` | URL embeds `user:pass` credentials. | Strip credentials from the URL and supply headers in a custom `Fetcher`. |
| `SourceError::Fragment` | URL includes a `#fragment`. | Remove the fragment component. |
| `SourceError::Query` | Query string contains a bare key without `=` (such as `?token`). | Use `name=value` pairs (such as `?token=value`) so HTTP client tracing does not log raw tokens. |
| `SourceError::InvalidFileUrl` | `file://` URL includes a host, query, fragment or non-absolute path. | Use a plain absolute path like `/etc/app/domains.json`. |
| `SourceError::RelativePath` | File source path is relative. | Use an absolute filesystem path. |
| `SourceError::EmptyPath` | Path has no filename components. | Point the source at a concrete JSON file. |

### Fetch, update and list checks (`FetchError`, `UpdateError`, `ListError`, `ParseError`)

| Error | Cause | Fix |
| --- | --- | --- |
| `FetchError::Status` | Remote source returned an HTTP status outside `200..299`. | Check upstream availability or configure a mirror you control. |
| `FetchError::TooLarge` | Response body exceeded `DISPOSABLE_EMAIL_FETCH_MAX_BYTES` (default 16 MiB). | Verify the URL points to a domain list JSON array or raise `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`. |
| `FetchError::Timeout` | Fetch exceeded `DISPOSABLE_EMAIL_FETCH_TIMEOUT` (default 30s). | Check network reachability or increase the timeout in seconds. |
| `FetchError::Transport` | DNS, TLS or connection error while fetching. | Inspect proxy/CA settings on the Laravel HTTP client (`LaravelFetcher`). |
| `UpdateError::NoSources` | `DISPOSABLE_EMAIL_SOURCES` is empty. | Configure at least one HTTPS URL or absolute file path. |
| `UpdateError::TooFew` / `ListError::TooFew` | Merged or loaded list has fewer domains than `DISPOSABLE_EMAIL_MIN_DOMAINS` (default 1). | Check whether an upstream source returned a truncated file; lower `min_domains` only if expected. |
| `UpdateError::TooMany` / `ListError::TooMany` | List exceeds `MAX_ENTRIES` (`1_000_000` entries). | Trim the configured sources so total entries stay under 1,000,000. |
| `UpdateError::TooLarge` / `ListError::TooLarge` | Serialized JSON list exceeds `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`. | Raise `DISPOSABLE_EMAIL_FETCH_MAX_BYTES` or reduce the merged source set. |
| `ListError::DatedAhead` / `StorageError::DatedAhead` | List timestamp is more than `MAX_CLOCK_SKEW` (24 hours) ahead of the local clock. | Fix NTP clock drift on the host that wrote the storage file or cache entry, then rerun `disposable:update`. |
| `ParseError::NotAnArray` / `NotAString` / `NoValidDomains` | Source or storage file is not a non-empty JSON array of domain strings. | Verify the file format is `["domain-one.example","domain-two.example"]`. |

### Startup, storage and MX errors (`BuildError`, `StorageError`, `MxError`)

| Error | Cause | Fix |
| --- | --- | --- |
| `BuildError::InvalidTimeout` | `DISPOSABLE_EMAIL_FETCH_TIMEOUT` is `0`. | Set a positive number of seconds. |
| `BuildError::InvalidSizeLimit` | `DISPOSABLE_EMAIL_FETCH_MAX_BYTES` is `0`. | Set a positive byte limit. |
| `BuildError::InvalidMxCacheTtl` | MX cache capacity is > 0 while `DISPOSABLE_EMAIL_MX_CACHE_TTL` is `0`. | Set a positive TTL or set `DISPOSABLE_EMAIL_MX_CACHE_SIZE=0` to disable MX caching. |
| `StorageError::NotConfigured` | Core `DisposableDomains` was built without a storage path and `save`/`reload` was called. | Configure a storage path on `Builder::storage(...)`. |
| `StorageError::Write` / `Read` / `Remove` | Filesystem permission or missing parent directory error on the storage file. | Ensure the process can read and atomically write in the storage directory. |
| `MxError::NoResolver` | `Indisposable::with_mx()` or `is_disposable_with_mx` ran with default features disabled and no custom resolver. | Re-enable the default `mx` feature or pass `.mx_resolver(...)` on `DisposableDomainsServiceProvider`. |

## Common issues and fixes

### Application refuses to start after setting `DISPOSABLE_EMAIL_CACHE_STORE`

**Symptom:** Application boot fails with `DISPOSABLE_EMAIL_CACHE_STORE names a store the application does not have`.

**Fix:** Verify the store name matches a configured cache store in your Laravel for Rust application, or set `DISPOSABLE_EMAIL_CACHE=false` if you want to disable caching completely (when caching is disabled, `DISPOSABLE_EMAIL_CACHE_STORE` is not checked).

### `disposable:update` exits with status 1 after writing the storage file

**Symptom:** The command writes `storage/framework/disposable_domains.json` successfully, then prints a cache error (such as another process holding the cache lock for more than 2 seconds) and exits with status 1.

**Fix:** Check that only one scheduler runs `disposable:update` at a time and that your cache store is reachable. The storage file is already updated atomically on disk; on the next reload tick (`DISPOSABLE_EMAIL_RELOAD_INTERVAL`), the process automatically publishes its newer storage file back into the shared cache once the store is available.

### Other servers do not pick up a list update

**Symptom:** One node ran `disposable:update`, yet other application servers or queue workers keep using an older list.

**Fix:** Check four conditions:
1. All nodes point `DISPOSABLE_EMAIL_CACHE_STORE` at a **shared** store (such as Redis or a database), not an in-memory or per-host file store, and `DISPOSABLE_EMAIL_CACHE` is `true`.
2. `DISPOSABLE_EMAIL_RELOAD_INTERVAL` is non-zero (default `15` minutes); setting `0` disables the background reload tick.
3. The provider was not configured with `.domains(...)` in code (a custom in-code list has no timestamp and is left alone by background reloads until `reload()` or `disposable:update` runs).
4. Node clocks are synchronized via NTP. A list stamped more than 24 hours ahead of a receiver's clock is rejected with `ListError::DatedAhead` and forgotten from the cache.

### Restoring an older storage file does not roll back the active list

**Symptom:** You restored an earlier backup of `storage/framework/disposable_domains.json` and restarted the app, but the newer list is still active.

**Fix:** At startup and on every reload, the newest timestamp across storage, bundled data and cache wins. Restoring an older file preserves its older timestamp, so either the bundled list or the shared cache supersedes it. To force a rollback, restore the file, call `flush_cache().await?`, and then call `reload().await?` on each node (see [Cookbook recipe 5](cookbook.md#5-force-a-cluster-refresh-or-roll-back-a-published-list)).

### Address rejected in Rust even though PHP's package allowed it

**Symptom:** An address with a quoted local part containing `@`, a Unicode/IDNA domain, full-width characters, or a malformed DNS label passes `propaganistas/laravel-disposable-email` in PHP but fails in Rust.

**Fix:** This is intentional parity hardening:
- The Rust port extracts the domain after the **last** `@` and normalizes IDNA, case, full-width forms and trailing root dots before checking the list.
- If the framework's `email` rule accepts a domain that is not a valid DNS name (for example a label starting with a hyphen), `Indisposable` rejects it with the `email` rule's message rather than silently skipping the check.
- If a legitimate corporate domain should never be blocked, add it to `DISPOSABLE_EMAIL_WHITELIST`.

### MX inspection is slow or fails intermittently

**Symptom:** Validation latency spikes on `Indisposable::with_mx()`, or logs show DNS lookup warnings.

**Fix:**
- Leave `with_mx()` off on latency-sensitive paths that must not touch the network.
- Keep the MX cache enabled (`DISPOSABLE_EMAIL_MX_CACHE_SIZE` default `10000`, `DISPOSABLE_EMAIL_MX_CACHE_TTL` default `300` seconds).
- The default `HickoryMxResolver` times out after 5 seconds; failed lookups are logged with the domain name only (never the full email address), are not cached, and allow the MX portion of the check to pass rather than blocking sign-up during transient DNS outages.
