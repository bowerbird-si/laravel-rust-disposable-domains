# 0004: Sources are validated, fetched strictly and committed all at once

Date: 2026-12-05

## Context

PHP's `DefaultFetcher` reads a source with `file_get_contents`, which accepts `http` URLs, PHP stream
wrappers and relative paths, without a timeout or a size limit, and `json_decode` passes a list with
elements that are not strings. The command merges the sources and writes the result in place; with no
source at all it stores an empty list, after which every address passes.

## Decision

- A `Source` is an `https` URL without credentials and without a fragment, or the absolute path of a
  file. The constructors check it; there is no other way to make one.
- `LaravelFetcher` follows no redirect, requires a `2xx` status, stops at a byte limit and bounds the
  whole request by a deadline, counting the bytes it reads.
- A list must be an array of strings. Strings that are not DNS names are skipped and counted.
- An update fetches every source first. Any failure leaves the storage file and the list in effect as
  they were. A list smaller than the minimum is refused before anything is written.
- The storage file is written to a temporary file in the same directory, synced, then renamed; the
  parent directory is created.

## Consequences

- A source that cannot be used stops the application at boot.
- `http` sources and stream wrappers need a fetcher of the application's own.
- With no source, the command fails instead of emptying the list.
- PHP's custom fetcher test, which returns the source's name, has no equivalent: a fetcher only sees
  `https` URLs.
