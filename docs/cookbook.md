# Cookbook

Tested Rust recipes for custom validation messages, whitelists and blacklists, offline MX tests, custom fetchers, cluster reloads and standalone usage.

## 1. Validate a signup form with a custom message and MX check

**Goal:** Reject disposable sign-up addresses with application-specific wording and also check mail exchangers on an optional work address field.

```rust
use laravel::validation::Valid;
use laravel_rust_disposable_domains::Indisposable;

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(
        required,
        email,
        Indisposable::new().message("Please use a permanent email address.")
    )]
    email: String,

    #[validate(email, Indisposable::with_mx())]
    work_email: Option<String>,
}

async fn signup(Valid(form): Valid<Signup>) -> String {
    format!("registered {}", form.email)
}
```

`Indisposable::message` only replaces the disposable-domain error text; malformed addresses still fail with the framework's `email` rule message. Because the rule is not implicit, `work_email: None` passes when omitted and triggers MX inspection only when present.

## 2. Whitelist partner domains while blocking throwaway subdomains

**Goal:** Enable subdomain matching across the entire disposable list, block an extra internal throwaway domain and keep a trusted relay domain permanently allowed.

```rust
use laravel::Application;
use laravel_rust_disposable_domains::{
    DisposableDomainsConfig, DisposableDomainsServiceProvider,
};

fn configure_app() {
    let _builder = Application::configure()
        .with_providers(|providers| {
            providers.add(DisposableDomainsServiceProvider::new());
        })
        .with_config(|config, _| {
            let disposable = config.section_mut::<DisposableDomainsConfig>();
            disposable.include_subdomains = true;
            disposable.whitelist.push("relay.example.org".to_owned());
            disposable.blacklist.push("throwaway.example".to_owned());
            disposable.min_domains = 50_000;
        });
}
```

The whitelist takes precedence over the main list, the blacklist, subdomain matching and MX inspection. Raising `min_domains` protects the running list if an upstream source ever serves a truncated JSON file.

## 3. Test validation and MX inspection without network calls

**Goal:** Run deterministic unit and integration tests using a fixed domain list and `testing::StaticMxResolver` so tests never touch DNS or external CDNs.

```rust
use laravel_rust_disposable_domains::testing::StaticMxResolver;
use laravel_rust_disposable_domains::{DisposableDomainsServiceProvider, Domains};

fn test_provider() -> DisposableDomainsServiceProvider {
    let resolver = StaticMxResolver::new()
        .with("front-domain.example", ["mx.yopmail.com"])
        .with("clean-domain.example", ["mx.example.org"]);

    DisposableDomainsServiceProvider::new()
        .domains(Domains::new(["yopmail.com", "mailinator.com"]))
        .mx_resolver(resolver)
}
```

Supplying `.domains(...)` skips reading the storage file and cache at startup, so tests stay isolated from any local `storage/framework/disposable_domains.json` file.

## 4. Implement a custom `Fetcher` for an internal mirror

**Goal:** Fetch domain lists from a private HTTPS endpoint with custom authentication headers while keeping credentials out of error logs via `Source::redacted`.

```rust
use std::io;

use laravel_rust_disposable_domains::{
    DisposableDomainsServiceProvider, FetchError, FetchFuture, FetchRequest, Fetcher,
};

struct MirrorFetcher {
    snapshot: Vec<u8>,
}

impl Fetcher for MirrorFetcher {
    fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_> {
        let body = self.snapshot.clone();
        let max_bytes = request.max_bytes();
        let safe_url = request.source().redacted();

        Box::pin(async move {
            if body.len() > max_bytes {
                return Err(FetchError::TooLarge {
                    url: safe_url,
                    limit: max_bytes,
                });
            }
            if body.is_empty() {
                return Err(FetchError::transport(safe_url, io::Error::other("empty mirror")));
            }
            Ok(body)
        })
    }
}

fn provider_with_mirror(snapshot: Vec<u8>) -> DisposableDomainsServiceProvider {
    DisposableDomainsServiceProvider::new().fetcher(MirrorFetcher { snapshot })
}
```

`Fetcher` only sees `https` sources; local file paths in `DISPOSABLE_EMAIL_SOURCES` are read directly by the service. Always sanitize URLs with `request.source().redacted()` before placing them inside `FetchError` variants so query tokens never reach logs.

## 5. Force a cluster refresh or roll back a published list

**Goal:** Pull a newly published list immediately without waiting for the 15-minute reload tick, or roll back all nodes after restoring an older storage file.

```rust
use laravel::config::Section;
use laravel::container::Inject;
use laravel_rust_disposable_domains::{
    DisposableDomains, DisposableDomainsConfig, Domains, flush_cache, publish, refresh, reload,
};

async fn check_for_newer_list(
    domains: Inject<DisposableDomains>,
    config: Section<DisposableDomainsConfig>,
) -> laravel::Result<()> {
    refresh(&domains, &config).await
}

async fn publish_custom_list() -> laravel::Result<()> {
    let list = Domains::new(["yopmail.com", "throwaway.example"]);
    publish(list).await
}

async fn rollback_after_restoring_storage_file() -> laravel::Result<()> {
    // After restoring an older storage/framework/disposable_domains.json:
    flush_cache().await?;
    let source = reload().await?;
    tracing::info!(%source, "reloaded disposable domain list");
    Ok(())
}
```

A restored storage file has an older modification timestamp than the list currently in memory or in the cache, so a normal reload ignores it. Calling `flush_cache().await?` followed by `reload().await?` on each node forces the older storage file back into effect.

## 6. Use the core crate outside Laravel

**Goal:** Check domains and addresses in a background worker, CLI tool or non-Laravel service using `laravel-rust-disposable-domains-core` directly.

```rust
use laravel_rust_disposable_domains_core::{
    DisposableDomains, Domains, ListSnapshot, ListSource, normalize_domain,
};

fn standalone_check() -> Result<(), Box<dyn std::error::Error>> {
    let service = DisposableDomains::builder()
        .whitelist(["mail.example.org"])
        .blacklist(["throwaway.example"])
        .include_subdomains(true)
        .domains(Domains::new(["yopmail.com", "mail.example.org"]))
        .build()?;

    assert!(service.is_disposable_domain("YOPMAIL.COM"));
    assert!(service.is_disposable_domain("sub.yopmail.com"));
    assert!(service.is_disposable_domain("throwaway.example"));
    assert!(!service.is_disposable_domain("sub.mail.example.org"));
    assert_eq!(normalize_domain("YOPMAIL.COM.").as_deref(), Some("yopmail.com"));

    // Replace the active list atomically at runtime across all clones:
    let next = ListSnapshot::new(
        Domains::new(["temp-mail.example"]),
        Some(1_796_200_000_000),
        ListSource::Custom,
    );
    service.replace(next)?;
    assert!(service.is_disposable_domain("temp-mail.example"));
    Ok(())
}
```

Cloning `DisposableDomains` is cheap because every clone shares the same internal `Arc` and read-write lock; calling `replace(...)` or `adopt(...)` on one clone updates every clone immediately.

## Next steps

- Review all environment variables and defaults in [Configuration](configuration.md).
- Inspect multi-server cache locking and reload rules in [Updating the list](updating-the-list.md).
- Diagnose startup, fetch, cache and MX errors in [Troubleshooting](troubleshooting.md).
