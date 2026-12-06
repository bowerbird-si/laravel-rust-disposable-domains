# MX inspection

This page explains how to reject an email address whose own domain is not on the list but whose mail servers are, and what the check costs.

Disposable services rotate the domains they show while their mail infrastructure stays. A domain that
is too new for the list still receives mail on servers whose domain is on it. MX inspection resolves
the address's mail exchangers and rejects the address when one of them matches.

## Enable it

```rust
use laravel::validation::Valid;
use laravel_rust_disposable_domains::Indisposable;

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(required, email, Indisposable::with_mx())]
    email: String,
}
```

`Indisposable::with_mx()` is PHP's `indisposable:mx` and `(new Indisposable)->inspectMxRecords()`.
`Indisposable::new().inspect_mx_records()` does the same, under PHP's method name. On the service:
`is_disposable_with_mx`, `is_not_disposable_with_mx` and `is_indisposable_with_mx`.

## What it checks

1. The address's own domain, as without the option. When it is on the list, the address is rejected and
   DNS is not asked.
2. Each mail exchanger of the domain, and each parent of it. `mx.yopmail.com` matches the listed
   `yopmail.com` whether or not `include_subdomains` is on, because the exchanger is compared at label
   boundaries as PHP does. An exchanger equal to the address's own domain counts too.

The whitelist wins here as everywhere: a whitelisted domain passes before DNS is asked.

## What it costs

- A DNS lookup for each address whose domain is not on the list. Leave the option off when the
  validation path must not touch the network.
- The exchangers of a domain are remembered for `DISPOSABLE_EMAIL_MX_CACHE_TTL` seconds (300), for at
  most `DISPOSABLE_EMAIL_MX_CACHE_SIZE` domains (10,000). A size of `0` remembers none.
- The lookup is bounded: the default resolver gives up after 5 seconds.

When the lookup fails, or the domain has no exchanger, the check adds none and the address passes that
part, as PHP treats a `false` from `dns_get_record`. The failure is logged with the domain only, never
the address, and it is not remembered: the next check asks DNS again, where PHP keeps the empty
answer. The null MX record (`.`), which says a domain receives no mail, is dropped.

## The resolver

With the `mx` feature of `laravel-rust-disposable-domains`, on by default (the core crate's `hickory`
feature), the package resolves with the system's DNS configuration (`hickory-resolver`). For another
resolver, give the provider a type that implements `MxResolver`, `MyResolver` here:

```rust
use laravel_rust_disposable_domains::DisposableDomainsServiceProvider;

let provider = DisposableDomainsServiceProvider::new().mx_resolver(MyResolver);
```

Without the feature and without a resolver, a rule or a method that asks for MX inspection returns an
error that says so; it never silently skips the check.

In tests, `testing::StaticMxResolver` answers with fixed exchangers:

```rust
use laravel_rust_disposable_domains::testing::StaticMxResolver;

let resolver = StaticMxResolver::new().with("front-domain.example", ["mx.yopmail.com"]);
```
