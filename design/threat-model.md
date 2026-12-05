# Threat model

The package answers one question for the application: is this email address on a disposable email
service? It is the gate in front of sign-ups, so the risks are a wrong answer, a gate that stops
working, and what the package does on the network.

Written for the first release. The package is not marked `security_sensitive` in `kit.toml`: it parses
untrusted input, but not into code, and it holds no secrets. The fuzz targets and the reviews below
are kept anyway.

## What enters the package

| Input | Who controls it | Where it goes |
| --- | --- | --- |
| The email address | The user | `Indisposable` and the `is_disposable*` methods |
| A domain list | The operator's sources, a third party in practice | `disposable:update`, then the storage file and the cache |
| The storage file and the cache entry | The operator, and whoever can write them | The service at start and at every reload |
| DNS answers | The DNS | MX inspection |
| The settings | The operator | The provider at boot |

## Assets and risks

**A disposable address passes.**

- Spelling: PHP's rule is passed by a quoted local part that holds an `@`, by the Unicode spelling of a
  listed punycode name and by a full-width spelling. The port takes the domain after the last `@` and
  normalises it (decision 0001). The `bypass` fuzz target and `every_spelling_of_a_sample_of_the_bundled_list_is_disposable` check it.
- The whitelist: it wins over everything, so a whitelisted domain is never rejected; that is its
  purpose, and it is the operator's list (decision 0002).
- MX inspection fails open: a failed DNS lookup adds no exchanger and the address passes that part, as
  in PHP. The failure is logged. The lookup is bounded by a timeout, so an attacker cannot stall the
  request.
- A listed address is rejected before DNS is asked, so a slow resolver cannot turn a known disposable
  address into a pass.

**The list is emptied or replaced.** Every address passes with an empty list.

- An update is all or nothing: any source that fails leaves the stored list as it was.
- A list smaller than `DISPOSABLE_EMAIL_MIN_DOMAINS` is refused.
- With no source, the command fails; PHP stores an empty list.
- A storage file that is not a list is not loaded. With the bundled list the service starts with that;
  without it, the service does not start. The service never starts with an empty list without logging
  a warning.
- An empty list from the sources is refused by the parser: a list must hold a domain name.

**A third-party list is hostile.** A source could block a legitimate mail provider by listing it, or
serve a huge or malformed body.

- Sources are `https` only and redirects are not followed, so the list cannot be swapped on the way by
  a network attacker or an open redirect.
- The body is limited to `DISPOSABLE_EMAIL_FETCH_MAX_BYTES` (16 MiB) while it is read, and the request
  to `DISPOSABLE_EMAIL_FETCH_TIMEOUT` (30 s).
- The body must be a JSON array of strings; strings that are not DNS names are skipped and counted.
- A hostile list is the operator's choice of source. The default source is a public list through a CDN
  with no uptime guarantee; raise `DISPOSABLE_EMAIL_MIN_DOMAINS` so a truncated answer is refused.

**The storage file or the cache is tampered with.** Whoever can write them can already change what the
application reads, so the package adds no check beyond the format: the file is read with the same size
limit and must be a list; a cache entry that is not a list is forgotten. The file is written to a
temporary file in the same directory and renamed, so a reader never sees a half-written list.

**The address is used to attack the service.**

- `normalize_domain` reads at most 1,024 bytes and does no regular-expression or backtracking work.
- A lookup is a hash lookup per label of the domain.
- MX targets are remembered for at most `DISPOSABLE_EMAIL_MX_CACHE_SIZE` domains, so memory does not
  grow with the addresses seen.

**The package talks to the network.** Only to the configured sources, when the command runs, and to
the system's resolver, when MX inspection is on. There is no telemetry.

**Logs.** The package logs the domain of an address, never its local part, and only when an MX lookup
fails or a list changes. The `Indisposable` rule logs nothing.

**Settings.** They are fixed at boot; a setting the package cannot work with stops the application
before it serves a request.
