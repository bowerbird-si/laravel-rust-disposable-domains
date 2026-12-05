# 0003: The newest list is the one in effect

Date: 2026-12-05

## Context

PHP builds `DisposableDomains` on every request and reads the cache first, then the storage file, then
the bundled list. The cached entry lives forever. A Laravel for Rust process keeps running, and the
framework's cache has no entry that never expires.

## Decision

Every list has a date: the modification time of the storage file, the time an update was stored with the
cached list, or the date of the bundled list. The list in effect is the newest of them.

- The cache holds the list with its time of update, for a year, and a small stamp with the same time.
- `disposable:update` writes the storage file atomically, then the cache. It makes the stored list
  current at once.
- Every `DISPOSABLE_EMAIL_RELOAD_INTERVAL` minutes a process compares the file's modification time and
  the stamp with what it saw last. A list that changed is read and adopted when it is newer than the
  list in effect. A process whose storage file is newer than the cached list puts its list in the cache.
- A storage file that is not a list is an error when nothing else can replace it; with the bundled list
  available, the service starts with that list and logs the problem.

## Consequences

- A storage file older than the release's bundled list no longer shadows it.
- A stale cached list is never used after an update, on any server that shares the store.
- A failed cache write is reported by the command, and repaired at the next reload.
- A bare array in the cache, as the PHP package stores, has no date and loses to every dated list.
- After `flushStorage()` the list in effect stays until `reload()`, and the reload does not put the
  deleted file's list back into the cache.
