# 0002: The whitelist always wins

Date: 2026-12-05

## Context

PHP removes the exact whitelisted entries from the list when it loads it. A whitelisted subdomain is
then still rejected through its listed parent, and a whitelisted domain through a listed mail
exchanger. A list that came from the cache skips the whitelist altogether, because PHP filters only
when it reads the storage file or the bundled list.

## Decision

The whitelist is applied when an address is checked, to the domain, to its parents and to its mail
exchangers. A whitelisted domain is never disposable.

## Consequences

- `matching-whitelist-child-with-listed-parent` and `mx-whitelisted-email-with-disposable-mx` answer
  differently from PHP; `cache-whitelist-bypassed-when-cached` too.
- The list is stored and cached as it came from the sources, so changing the whitelist needs no cache
  flush, and `getDomains()` differs from PHP's.
- The check of a whitelisted domain ends before DNS is asked.
