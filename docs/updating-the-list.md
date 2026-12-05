# Updating the list

This page explains what the disposable:update command does, how to schedule it, and how every process of an application ends up with the new list.

Disposable services come and go, so the list has to change without a new release of the application.
The package ships the list of the PHP package 3.0.1 and reads a newer one from two places: the storage
file and the application's cache. `disposable:update` writes both.

## Run the command

```sh
laravel disposable:update
```

The command:

1. fetches every source in `DISPOSABLE_EMAIL_SOURCES`, in order;
2. merges the lists, sorts them and removes duplicates;
3. stores the result in the storage file;
4. puts it in the cache, with the time of the update;
5. makes it the list in effect.

It prints:

```text
Fetching from source...
Saving response to storage...
Disposable domains list updated successfully.
```

When any source fails, the command stops before the third step. The stored list and the list in effect
stay as they were, and the command exits with status 1 and the reason. A list smaller than
`DISPOSABLE_EMAIL_MIN_DOMAINS` is refused the same way. When the storage file was written but the cache
could not be, the command says so and also exits with status 1: this process uses the new list, the
others get it when the next run reaches the cache.

## Schedule it

```rust
Application::configure().with_schedule(|schedule, _| {
    schedule.command("disposable:update").daily();
});
```

The sources change about once a day. Run the command in one place, or in each place that has its own
storage file.

## How a running application sees the update

A Laravel for Rust process keeps running, so it does not read the list on every request as PHP does.
Every `DISPOSABLE_EMAIL_RELOAD_INTERVAL` minutes (15 by default) it compares the storage file's
modification time and one small cache entry with what it saw last. When one changed, it reads that
list and makes it current when it is newer than the list in effect.

To look now instead of waiting for the tick, call `refresh(&domains, &config)` with the service and the
`DisposableDomainsConfig` section. `reload()` loads the list again as at startup, which is PHP's
`bootstrap()`.

## Several servers

Servers that share a cache store, such as Redis or the database, share the list through it:

1. The server that runs `disposable:update` stores the list in its storage file and in the cache.
2. Every other server finds the newer list in the cache at its next reload, or when it starts.

A server whose storage file is newer than the cached list, as after a failed step 4, puts its list in
the cache at its next reload. So the cache heals itself, and the newest list everywhere is the one in
effect.

A server that shares neither a cache store nor a disk with the others needs its own run of the command.

## The commands and functions around the list

| To | Call |
| --- | --- |
| Load the list again as at startup | `reload()` |
| Look for a newer list now, as the tick does | `refresh(&domains, &config)` |
| Put a list in the cache, as the command does | `publish(domains)` |
| Delete the storage file | `flush_storage()` |
| Forget the list in the cache | `flush_cache()` |

After `flush_storage()` or `flush_cache()` the list in effect stays until `reload()`, as in PHP. The
bundled list is the fallback whenever nothing else is newer, so an application without a storage file
and without a cached list still rejects disposable addresses.

## The list itself

The storage file and the cache hold the list without the whitelist and the blacklist. Both are applied
when an address is checked. They are settings, so a change takes effect when the application restarts,
and the stored and cached lists stay valid.

A cache entry written by the PHP package, a bare array of domains, is read but has no date: it loses to
every dated list, so an application moving from PHP runs the command once.
