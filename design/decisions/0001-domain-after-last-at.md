# 0001: The domain is the part after the last `@`, normalised

Date: 2026-12-05

## Context

PHP's `DisposableDomains::isDisposable` takes the part after the *first* `@` of the address and
lowercases it. Laravel's `email` rule accepts a quoted local part that holds an `@`, so an address
whose quoted local part holds one passes the rule. The same lowercasing misses the Unicode spelling of a listed
punycode name (`account.yahóo.com` for `account.xn--yaho-sqa.com`) and a full-width spelling
(`ｙｏｐｍａｉｌ.com`). The fixtures generated from PHP 3.0.1 record all three as passing.

## Decision

- `email_domain` returns the part after the *last* `@`.
- `normalize_domain` maps every domain with IDNA to ASCII, lowercases it and removes one final root
  dot, and refuses what is not a DNS name. The list, the whitelist, the blacklist, the address and
  the MX targets all go through it.

## Consequences

- The three spellings are rejected. A listed domain `0` counts, where PHP treats `0` as no domain.
- Lists keep their bytes in the storage file and in the cache; nothing is rewritten on load.
- A name that is not a DNS name is never disposable, as in PHP.
- The `bypass` fuzz target checks every spelling of a sample of the bundled list.
