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
3. stores the result in the storage file and makes it the list in effect;
4. puts it in the cache, with the time of the update, unless `DISPOSABLE_EMAIL_CACHE` is off.

It prints:

```text
Fetching from source...
Saving response to storage...
Disposable domains list updated successfully.
```

When any source fails, the command stops before the third step. The stored list and the list in effect
stay as they were, and the command exits with status 1 and the reason. A list with fewer domains than
`DISPOSABLE_EMAIL_MIN_DOMAINS`, or one that does not fit `DISPOSABLE_EMAIL_FETCH_MAX_BYTES`, is refused
the same way. When the storage file was written but the cache could not be, the command says so and
also exits with status 1: this process uses the new list and puts it in the cache at its next reload,
unless the cache holds a list that is as new.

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
Every `DISPOSABLE_EMAIL_RELOAD_INTERVAL` minutes (15 by default) the server and the queue workers
compare the storage file's modification time and one small cache entry with what they saw last. When
one changed, they read that list and make it current when it is newer than the list in effect.

Every list has a date: the time it was updated, in milliseconds, which tells two updates in the same
second apart. The newest list wins:

- When the application starts, the newer of the storage file and the bundled list is loaded, and then a
  cached list when that is newer still.
- While it runs, a list from the storage file or the cache is taken only when its date is later than
  the date of the list in effect. A list with the same date, or without one, never replaces it.
- A list is refused when it holds fewer domains than `DISPOSABLE_EMAIL_MIN_DOMAINS`, or when its date is
  more than a day ahead of the application's clock, which means the server that wrote it has a wrong
  clock.
- A list set in code with `DisposableDomainsServiceProvider::domains` has no date, so the reload leaves
  it alone. Only the command or `reload()` changes it.

So a storage file restored from a backup keeps its older date and is not taken over. To roll back, put
the older list in the storage file, call `flush_cache()`, then call `reload()` on each process. A
restart alone is not enough: at startup the bundled list, or a list another server published to the
cache, may be newer than the file.

To look now instead of waiting for the tick, call `refresh(&domains, &config)` with the service and the
`DisposableDomainsConfig` section. `reload()` loads the storage file's list whatever its age, or else
the bundled list, and then a newer list from the cache, which is close to PHP's `bootstrap()`.

## Several servers

Servers that share a cache store, such as Redis or the database, share the list through it:

1. The server that runs `disposable:update` stores the list in its storage file and in the cache.
2. Every other server finds the newer list in the cache at its next reload, or when it starts.

A server whose storage file is newer than the cached list, as after a failed step 4, puts its list in
the cache at its next reload. So the cache heals itself, and the newest list everywhere is the one in
effect. Nothing is ever written over a list that is as new, and writers hold a lock of the cache store
while they write the stamp and then the list, so that no reader meets one list with the other's stamp.
A publication that stops halfway leaves a stamp ahead of its list, which the next look forgets and
repairs; it never leaves a newer list behind an older stamp. A cache store without locks cannot keep
two writers apart. They can interleave the two writes and leave one list with the other's stamp.
The next writer repairs the pair, and a server with a newer stored list can republish it.

A publication that cannot get the lock within two seconds is not written: `disposable:update` then
says that the cache was not refreshed and exits with status 1, and `publish()` returns an error. A
background repair tries again at its next reload.

A list that is not a list, a stamp without its list, a list older than its stamp, and a list the
service refuses (too small, or dated more than a day ahead) are forgotten, and the next look fills
the cache from the storage file. A list without its stamp is kept: a server that finds it newer than
its own list takes it.

`flush_cache()` is forgotten the same way: a server whose list comes from the storage file puts that
list back at its next reload, as PHP's `bootstrap()` does. After `flush_storage()` it does not, since
there is no stored list to publish, and neither the bundled list nor a list set in code is ever
published.

A server that shares neither a cache store nor a disk with the others needs its own run of the command.

## The commands and functions around the list

| To | Call |
| --- | --- |
| Load the storage file’s list whatever its age (falling back to the bundled list if absent), then apply a newer cached list if present | `reload()` |
| Look for a newer list now, as the tick does | `refresh(&domains, &config)` |
| Put a list in the cache, as the command does | `publish(domains)` |
| Delete the storage file | `flush_storage()` |
| Forget the list in the cache | `flush_cache()` |

After `flush_storage()` or `flush_cache()` the list in effect stays until `reload()`, as in PHP. With
the cache off, `publish()` and `flush_cache()` do nothing, as in PHP. The bundled list is the fallback
whenever nothing else is newer, so an application without a storage file and without a cached list
still rejects disposable addresses.

## The list itself

The storage file and the cache hold the list without the whitelist and the blacklist. Both are applied
when an address is checked. They are settings, so a change takes effect when the application restarts,
and the stored and cached lists stay valid.

A cache entry written by the PHP package, a bare array of domains, is read but has no date: it is used
only when nothing else is loaded. An application moving from PHP runs the command once.

Errors never show the credentials or the query of a source's URL, which may hold a token.
