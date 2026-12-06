# Getting started

This page shows how to add laravel-rust-disposable-domains to a Laravel for Rust application, reject the first disposable address and refresh the domain list.

## Install

Add the crate:

```toml
[dependencies]
laravel-rust-disposable-domains = { git = "https://github.com/bowerbird-si/laravel-rust-disposable-domains" }
```

## Register the provider

Register `DisposableDomainsServiceProvider` where the application configures itself:

```rust
use laravel::Application;
use laravel_rust_disposable_domains::DisposableDomainsServiceProvider;

let _builder = Application::configure().with_providers(|providers| {
    providers.add(DisposableDomainsServiceProvider::new());
});
```

The provider registers the settings, the `DisposableDomains` service and the `disposable:update`
command. Unless `DISPOSABLE_EMAIL_RELOAD_INTERVAL` is `0`, it also adds a tick, in the server and in
the queue workers, that looks for a newer list every 15 minutes by default.

## Add the rule

Put `Indisposable` on an email field. The rule checks that the value is an email address first, with the
framework's `email` rule, so `email` is optional next to it. It never passes an address it cannot
check: when the `email` rule accepts an address whose domain is not a DNS name, the rule fails it with
the `email` rule's message.

```rust
use laravel::validation::Valid;
use laravel_rust_disposable_domains::Indisposable;

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(required, email, Indisposable::new())]
    email: String,
}

/// `POST /signup`: the handler runs once the address passed every rule.
async fn signup(Valid(form): Valid<Signup>) -> String {
    format!("signed up {}", form.email)
}
```

A disposable address fails with "Disposable email addresses are not allowed.". `Indisposable::message`
replaces that text; the message of the `email` check stays its own. An address that is not a valid
email address fails with the `email` message, and the list is not checked.

The rule is not implicit: a missing field, a blank string and `null` on a nullable field pass. Add
`required` when the field must have a value.

Register the handler as any other:

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(DisposableDomainsServiceProvider::new());
    })
    .with_routing(|routing, _| {
        routing.web(|route| {
            route.post("/signup", signup);
        });
    });
```

## Use the service

The same check is a method of the `DisposableDomains` service. Take it as `Inject<DisposableDomains>` in
a handler, a command or a tick:

```rust
use laravel::container::Inject;
use laravel_rust_disposable_domains::DisposableDomains;

async fn blocked(address: &str, domains: Inject<DisposableDomains>) -> bool {
    domains.is_disposable(address)
}
```

`is_not_disposable` and `is_indisposable` are its opposite. `is_disposable_domain` checks a domain
instead of an address. The `domains()` function resolves the service anywhere else in the application.

## Where the list comes from

The package ships the list of the PHP package 3.0.1: 109,388 domains, last updated on 1 December 2026.
The service uses the newest of three lists: the storage file, the list in the application's cache and
that bundled list. `disposable:update` fetches the configured sources and stores their list:

```sh
laravel disposable:update
```

Schedule it as often as the list should refresh. The [next page](configuration.md) shows the settings,
and [Updating the list](updating-the-list.md) what the command does.

## Without Laravel

`laravel-rust-disposable-domains-core` has the matching with no framework: the `DisposableDomains`
service, the `Domains` list, and traits for fetching sources and resolving mail exchangers.

```rust
use laravel_rust_disposable_domains_core::DisposableDomains;

let disposable = DisposableDomains::bundled();

assert!(disposable.is_disposable_domain("yopmail.com"));
assert!(!disposable.is_disposable_domain("gmail.com"));
```
