use std::borrow::Cow;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::domain::{email_domain, normalize_borrowed, normalize_domain, parents};
use crate::fetch::{FetchError, FetchRequest, Fetcher};
use crate::list::{Domains, MAX_ENTRIES, ParseError};
use crate::mx::{MxError, MxResolver};
use crate::source::Source;
use crate::storage::{self, FileState, StorageError, StoredList};

/// The source PHP's configuration ships with: the list of
/// [disposable/disposable-email-domains](https://github.com/disposable/disposable-email-domains)
/// through jsDelivr.
pub const DEFAULT_SOURCE: &str =
    "https://cdn.jsdelivr.net/gh/disposable/disposable-email-domains@master/domains.json";

/// The default for [`Builder::fetch_limits`]: 16 MiB, in bytes.
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024 * 1024;
/// The default for [`Builder::fetch_limits`]: 30 seconds.
pub const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// The default time to live of the MX cache, [`Builder::mx_cache`]: 5 minutes.
pub const DEFAULT_MX_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// The default number of domains the MX cache, [`Builder::mx_cache`], remembers.
pub const DEFAULT_MX_CACHE_CAPACITY: usize = 10_000;

/// The most mail exchangers the MX cache remembers for one domain. An answer with more is checked
/// for the address at hand and then dropped: no domain needs that many, and a resolver should not
/// be able to fill the memory with them.
const MAX_REMEMBERED_MX_TARGETS: usize = 100;

/// How far ahead of the clock ([`Builder::clock`]) a list from outside may be dated, in
/// milliseconds: a day. A list dated further ahead was written by a server with a wrong clock, and
/// would hold every later update back until that date passes.
pub const MAX_CLOCK_SKEW: i64 = 24 * 60 * 60 * 1000;

/// Where the list in effect came from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListSource {
    /// A list set in code: [`Builder::domains`] or [`DisposableDomains::replace`].
    Custom,
    /// The storage file.
    Storage(PathBuf),
    /// A list published through the application's cache and adopted by the Laravel adapter.
    Cache,
    /// The list bundled with the crate.
    Bundled,
    /// No list is loaded, so no address is disposable.
    Empty,
}

impl fmt::Display for ListSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListSource::Custom => f.write_str("a list set in code"),
            ListSource::Storage(path) => write!(f, "the file `{}`", path.display()),
            ListSource::Cache => f.write_str("the cache"),
            ListSource::Bundled => f.write_str("the bundled list"),
            ListSource::Empty => f.write_str("no list"),
        }
    }
}

/// A list with its date and its origin: what [`DisposableDomains::replace`],
/// [`DisposableDomains::adopt`] and [`DisposableDomains::save`] take, and what
/// [`DisposableDomains::snapshot`] returns.
///
/// ```
/// use laravel_rust_disposable_domains_core::{Domains, ListSnapshot, ListSource};
///
/// let list = ListSnapshot::new(Domains::new(["yopmail.com"]), Some(1_796_105_642_000), ListSource::Custom);
///
/// assert_eq!(list.domains().len(), 1);
/// assert_eq!(list.updated_at(), Some(1_796_105_642_000));
/// assert_eq!(list.source(), &ListSource::Custom);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListSnapshot {
    domains: Domains,
    updated_at: Option<i64>,
    source: ListSource,
}

impl ListSnapshot {
    /// A list that was updated at `updated_at`, in milliseconds since the Unix epoch (`None` when
    /// unknown), and that comes from `source`.
    #[must_use]
    pub fn new(domains: Domains, updated_at: Option<i64>, source: ListSource) -> Self {
        Self {
            domains,
            updated_at,
            source,
        }
    }

    /// The domain names.
    #[must_use]
    pub fn domains(&self) -> &Domains {
        &self.domains
    }

    /// When the list was updated, in milliseconds since the Unix epoch, when known.
    #[must_use]
    pub fn updated_at(&self) -> Option<i64> {
        self.updated_at
    }

    /// Where the list came from.
    #[must_use]
    pub fn source(&self) -> &ListSource {
        &self.source
    }
}

/// Why a list was refused. The list in effect stays.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ListError {
    /// The list holds fewer domain names than the service accepts ([`Builder::min_domains`]).
    #[error("the list holds {count} domain names, fewer than the minimum of {min}")]
    TooFew {
        /// The number of domain names in the list.
        count: usize,
        /// The minimum.
        min: usize,
    },
    /// The list holds more domain names than the service reads ([`MAX_ENTRIES`](crate::MAX_ENTRIES)).
    #[error("the list holds {count} domain names, more than the limit of {limit}")]
    TooMany {
        /// The number of domain names in the list.
        count: usize,
        /// The limit.
        limit: usize,
    },
    /// The list, stored as JSON, is larger than the size limit ([`Builder::fetch_limits`]).
    #[error("the list is larger than the {limit}-byte limit")]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// The list is dated further ahead of the clock than [`MAX_CLOCK_SKEW`].
    #[error(
        "the list is dated {updated_at} milliseconds after the Unix epoch, further ahead of the clock than a day"
    )]
    DatedAhead {
        /// The list's date, in milliseconds since the Unix epoch.
        updated_at: i64,
    },
}

/// Why a [`DisposableDomains`] could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BuildError {
    /// The storage file exists but cannot be used, and no bundled list can take its place.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The fetch timeout given to [`Builder::fetch_limits`] is zero.
    #[error("the fetch timeout must be longer than zero")]
    InvalidTimeout,
    /// The size limit given to [`Builder::fetch_limits`] is zero.
    #[error("the fetch size limit must be larger than zero")]
    InvalidSizeLimit,
    /// The MX cache has a capacity and a zero time to live ([`Builder::mx_cache`]).
    #[error("the MX cache time to live must be longer than zero")]
    InvalidMxCacheTtl,
}

/// Why a list could not be updated.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum UpdateError {
    /// No source was given.
    #[error("no source is configured")]
    NoSources,
    /// A source could not be fetched.
    #[error(transparent)]
    Fetch(#[from] FetchError),
    /// A file source could not be read.
    #[error("the file `{path}` could not be read: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// A source does not hold a list of domain names.
    #[error("the source `{source}` does not hold a domain list: {error}")]
    Parse {
        /// The source.
        source: String,
        /// Why the list could not be parsed.
        #[source]
        error: ParseError,
    },
    /// The merged list is smaller than the minimum ([`Builder::min_domains`]). Nothing is written.
    #[error("the sources hold {count} domain names, fewer than the minimum of {min}")]
    TooFew {
        /// The number of domain names the sources hold.
        count: usize,
        /// The minimum.
        min: usize,
    },
    /// The merged list is larger than the size limit ([`Builder::fetch_limits`]), so the storage
    /// file could not be read back. Nothing is written.
    #[error("the sources hold a list larger than the {limit}-byte limit")]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// The merged list has more domain names than the service reads. Nothing is written.
    #[error("the sources hold more than {limit} domain names")]
    TooMany {
        /// The limit.
        limit: usize,
    },
    /// The storage file could not be written.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Checks email addresses and domains against a list of disposable email domains. PHP's
/// equivalent is `Propaganistas\LaravelDisposableEmail\DisposableDomains`.
///
/// Cloning is cheap: every clone shares the same list. The service is `Send` and `Sync`, and a
/// list replaced on one clone is in effect on every clone at once.
///
/// Every list has a date: when it was updated, in milliseconds since the Unix epoch, or none when
/// unknown. The service keeps the newest. It loads one when it is built, and while it runs it
/// takes a list from the storage file or from the cache only when that is newer than the list in
/// effect ([`refresh`](Self::refresh), [`adopt`](Self::adopt)). An update,
/// [`save`](Self::save), [`replace`](Self::replace) and [`reload`](Self::reload) are explicit, and
/// change the list whatever the dates.
///
/// Create one with [`DisposableDomains::builder`].
#[derive(Clone)]
pub struct DisposableDomains {
    inner: Arc<Inner>,
}

struct Inner {
    policy: Policy,
    storage: Option<PathBuf>,
    timeout: Duration,
    limits: Limits,
    mx: Option<Mx>,
    state: RwLock<Arc<State>>,
    /// Serialises everything that changes the storage file or the list in effect.
    writers: Mutex<()>,
}

struct Policy {
    whitelist: Domains,
    blacklist: Domains,
    include_subdomains: bool,
}

/// What a list must be for the service to put it in effect.
#[derive(Clone)]
struct Limits {
    min_domains: usize,
    max_bytes: usize,
    clock: Option<Clock>,
}

impl Default for Limits {
    /// The defaults of [`Builder`]: one domain at least, and [`DEFAULT_MAX_BYTES`].
    fn default() -> Self {
        Self {
            min_domains: 1,
            max_bytes: DEFAULT_MAX_BYTES,
            clock: None,
        }
    }
}

/// The time now, in milliseconds since the Unix epoch.
type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

impl Limits {
    /// Whether a list from outside may be used: a list the service accepts, and not dated further
    /// ahead of the clock than [`MAX_CLOCK_SKEW`].
    fn check(&self, domains: &Domains, updated_at: Option<i64>) -> Result<(), ListError> {
        self.check_count(domains)?;
        if let (Some(now), Some(updated_at)) = (self.clock.as_deref(), updated_at)
            && updated_at > now() + MAX_CLOCK_SKEW
        {
            return Err(ListError::DatedAhead { updated_at });
        }
        Ok(())
    }

    /// Whether the list may be put in effect at all: never empty, never more names than are read.
    fn check_count(&self, domains: &Domains) -> Result<(), ListError> {
        let count = domains.len();
        if count < self.min_domains {
            return Err(ListError::TooFew {
                count,
                min: self.min_domains,
            });
        }
        if count > MAX_ENTRIES {
            return Err(ListError::TooMany {
                count,
                limit: MAX_ENTRIES,
            });
        }
        Ok(())
    }

    /// The size limit, when the list stored as JSON would be larger than it.
    fn exceeds_size(&self, domains: &Domains) -> Option<usize> {
        (domains.json_len() > self.max_bytes).then_some(self.max_bytes)
    }
}

struct Mx {
    resolver: Box<dyn MxResolver>,
    cache: MxCache,
}

#[derive(Clone)]
pub(crate) struct State {
    pub(crate) domains: Domains,
    /// When the list was updated, in milliseconds since the Unix epoch; `None` when unknown.
    pub(crate) updated_at: Option<i64>,
    pub(crate) source: ListSource,
    /// What the service last saw of the storage file.
    pub(crate) file: FileState,
}

impl State {
    fn list(&self) -> ListSnapshot {
        ListSnapshot {
            domains: self.domains.clone(),
            updated_at: self.updated_at,
            source: self.source.clone(),
        }
    }

    fn with_list(list: ListSnapshot, file: FileState) -> Self {
        Self {
            domains: list.domains,
            updated_at: list.updated_at,
            source: list.source,
            file,
        }
    }
}

impl DisposableDomains {
    /// A builder with PHP's defaults: no whitelist, no subdomains, no storage path, the bundled
    /// list.
    #[must_use]
    pub fn builder() -> Builder {
        Builder::default()
    }

    /// A service with PHP's defaults: the bundled list, no whitelist, no subdomain matching, and
    /// MX inspection with the system's DNS resolver. Without the crate's `bundled-domains`
    /// feature there is no bundled list, and the service starts with none.
    #[cfg_attr(feature = "bundled-domains", doc = "```")]
    #[cfg_attr(not(feature = "bundled-domains"), doc = "```ignore")]
    /// use laravel_rust_disposable_domains_core::DisposableDomains;
    ///
    /// let disposable = DisposableDomains::bundled();
    ///
    /// assert!(disposable.is_disposable("someone@yopmail.com"));
    /// assert!(!disposable.is_disposable("someone@gmail.com"));
    /// ```
    #[must_use]
    pub fn bundled() -> Self {
        let state = bundled_snapshot().unwrap_or_else(empty_state);
        Builder::default().assemble(Limits::default(), state)
    }

    /// Whether `email` is on a disposable email service. A value without a domain, or with a
    /// domain that is not a DNS name, is not disposable here; the Laravel adapter's validation
    /// rule rejects such an address instead of passing it. PHP's `DisposableDomains::isDisposable`
    /// with `$checkMx = false`.
    pub fn is_disposable(&self, email: &str) -> bool {
        email_domain(email).is_some_and(|domain| self.is_disposable_domain(domain))
    }

    /// The opposite of [`DisposableDomains::is_disposable`]. PHP's
    /// `DisposableDomains::isNotDisposable`.
    #[must_use]
    pub fn is_not_disposable(&self, email: &str) -> bool {
        !self.is_disposable(email)
    }

    /// An alias of [`DisposableDomains::is_not_disposable`], as in PHP.
    #[must_use]
    pub fn is_indisposable(&self, email: &str) -> bool {
        !self.is_disposable(email)
    }

    /// Whether `domain`, or with `include_subdomains` one of its parents, is on the list or the
    /// blacklist. A domain that is not a DNS name is not disposable.
    pub fn is_disposable_domain(&self, domain: &str) -> bool {
        let Some(host) = normalize_borrowed(domain) else {
            return false;
        };
        self.blocked(&self.state(), &host, self.inner.policy.include_subdomains)
    }

    /// [`DisposableDomains::is_disposable`], and when the address is not on the list, also
    /// checks each of its mail exchangers the way [`DisposableDomains::is_disposable_domain`]
    /// checks parents, whatever `include_subdomains` says. PHP's `isDisposable($email, true)`.
    ///
    /// The list is checked first, so a listed address costs no DNS query. A domain with no MX
    /// record, and a lookup that fails (which is logged), add no exchanger; a failed lookup is
    /// not remembered, so the next check asks DNS again. An error means MX inspection is not
    /// available at all.
    pub async fn is_disposable_with_mx(&self, email: &str) -> Result<bool, MxError> {
        match email_domain(email).and_then(normalize_borrowed) {
            Some(host) => self.matches_with_mx(host).await,
            None => Ok(false),
        }
    }

    /// The opposite of [`DisposableDomains::is_disposable_with_mx`]. PHP's `isNotDisposable($email, true)`.
    pub async fn is_not_disposable_with_mx(&self, email: &str) -> Result<bool, MxError> {
        Ok(!self.is_disposable_with_mx(email).await?)
    }

    /// An alias of [`DisposableDomains::is_not_disposable_with_mx`], as in PHP.
    pub async fn is_indisposable_with_mx(&self, email: &str) -> Result<bool, MxError> {
        self.is_not_disposable_with_mx(email).await
    }

    /// [`DisposableDomains::is_disposable_domain`] with the mail exchangers checked too.
    pub async fn is_disposable_domain_with_mx(&self, domain: &str) -> Result<bool, MxError> {
        match normalize_borrowed(domain) {
            Some(host) => self.matches_with_mx(host).await,
            None => Ok(false),
        }
    }

    /// The list in effect, without the whitelist and the blacklist. PHP's `getDomains()` returns
    /// the list with the whitelist already removed.
    #[must_use]
    pub fn domains(&self) -> Domains {
        self.with_active(|active| active.domains.clone())
    }

    /// The number of domain names in the list in effect.
    #[must_use]
    pub fn len(&self) -> usize {
        self.with_active(|active| active.domains.len())
    }

    /// Whether no list is loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.with_active(|active| active.domains.is_empty())
    }

    /// Where the list in effect came from.
    #[must_use]
    pub fn list_source(&self) -> ListSource {
        self.with_active(|active| active.source.clone())
    }

    /// When the list in effect was updated, in milliseconds since the Unix epoch, when known.
    #[must_use]
    pub fn updated_at(&self) -> Option<i64> {
        self.with_active(|active| active.updated_at)
    }

    /// The list in effect with its date and its origin, read together.
    #[must_use]
    pub fn snapshot(&self) -> ListSnapshot {
        self.with_active(State::list)
    }

    /// The storage path, when one is configured.
    #[must_use]
    pub fn storage_path(&self) -> Option<&Path> {
        self.inner.storage.as_deref()
    }

    /// Whether the storage file is there now. After [`DisposableDomains::flush_storage`] it is
    /// not, while the list in effect stays.
    #[must_use]
    pub fn storage_file_exists(&self) -> bool {
        self.inner
            .storage
            .as_deref()
            .is_some_and(|path| matches!(storage::state(path), Ok(FileState::Present(..))))
    }

    /// Whether subdomains of listed domains are disposable too.
    #[must_use]
    pub fn include_subdomains(&self) -> bool {
        self.inner.policy.include_subdomains
    }

    /// The domains that are never disposable.
    #[must_use]
    pub fn whitelist(&self) -> &Domains {
        &self.inner.policy.whitelist
    }

    /// The extra domains that are disposable, on top of the list.
    #[must_use]
    pub fn blacklist(&self) -> &Domains {
        &self.inner.policy.blacklist
    }

    /// Whether the service would put `domains` in effect: it holds at least
    /// [`min_domains`](Builder::min_domains) domain names, and not more than the service reads.
    /// The Laravel adapter checks a list with it before publishing the list to the cache.
    pub fn check_list(&self, domains: &Domains) -> Result<(), ListError> {
        self.inner.limits.check_count(domains)?;
        match self.inner.limits.exceeds_size(domains) {
            Some(limit) => Err(ListError::TooLarge { limit }),
            None => Ok(()),
        }
    }

    /// Makes `list` the list in effect, whatever its date. The list must hold at least
    /// [`min_domains`](Builder::min_domains) domain names: an empty list would let every address
    /// pass, so it is refused like any list that is too small. PHP's `setWhitelist` and the other
    /// setters change the service in place; here the whitelist and the subdomain setting are
    /// fixed, and this is the way to change the list.
    pub fn replace(&self, list: ListSnapshot) -> Result<(), ListError> {
        self.inner.limits.check_count(&list.domains)?;
        let _writer = lock(&self.inner.writers);
        self.swap(State::with_list(list, self.file_state()));
        Ok(())
    }

    /// Makes `list` the list in effect when it is newer than the list in effect, and the service
    /// accepts it: at least [`min_domains`](Builder::min_domains) domain names, and not dated more
    /// than [`MAX_CLOCK_SKEW`] ahead of the clock ([`Builder::clock`]). Returns whether the list
    /// changed. A list is newer when its date is later; a list without a date, and a list with
    /// the same date, never replace a loaded list. The Laravel adapter uses this for a list
    /// published through the cache.
    pub fn adopt(&self, list: ListSnapshot) -> Result<bool, ListError> {
        self.inner.limits.check(&list.domains, list.updated_at)?;
        let _writer = lock(&self.inner.writers);
        Ok(self.adopt_checked(list))
    }

    /// Reads the storage file again when it changed since the service last looked, and makes its
    /// list current when it is newer than the list in effect and the service accepts it, as
    /// [`DisposableDomains::adopt`] does. Returns whether the list changed.
    ///
    /// A file that disappeared leaves the list in effect alone, and so does a list that was set in
    /// code without a date: there is nothing to compare it with. Only an update, [`save`](Self::save),
    /// [`replace`](Self::replace) or [`reload`](Self::reload) changes that list.
    pub fn refresh(&self) -> Result<bool, StorageError> {
        let _writer = lock(&self.inner.writers);
        let Some(path) = self.inner.storage.as_deref() else {
            return Ok(false);
        };
        let set_in_code =
            self.with_active(|active| active.updated_at.is_none() && active.source == ListSource::Custom);
        if set_in_code {
            return Ok(false);
        }
        let state = storage::state(path).map_err(|source| StorageError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        if self.with_active(|active| active.file == state) {
            return Ok(false);
        }
        let changed = if let FileState::Present(..) = state {
            let stored = storage::read_list(path, self.inner.limits.max_bytes, |domains, modified_at| {
                self.inner.limits.check(domains, modified_at)
            })?;
            self.adopt_checked(ListSnapshot::new(
                stored.domains,
                stored.modified_at,
                ListSource::Storage(path.to_path_buf()),
            ))
        } else {
            false
        };
        self.set_file_state(state);
        Ok(changed)
    }

    /// Loads the list the way the service loads it when it is built, but takes the storage file's
    /// list whatever its date: the storage file's list, or else the bundled list. PHP's
    /// `bootstrap()` reloads from the cache first; that part belongs to the Laravel adapter.
    /// Without a storage file and without the bundled list, the list in effect stays. Returns
    /// where the list in effect comes from.
    ///
    /// The storage file's list must still be one the service accepts: a file that cannot be read,
    /// that is not a regular file, that holds fewer than [`min_domains`](Builder::min_domains)
    /// domain names, or that is dated further ahead of the clock than a day, is an error and the
    /// list in effect stays.
    pub fn reload(&self) -> Result<ListSource, StorageError> {
        let _writer = lock(&self.inner.writers);
        let path = self.inner.storage.as_deref();
        let file = match path.map(storage::state).unwrap_or(Ok(FileState::Unknown)) {
            Ok(file) => file,
            Err(source) => {
                return Err(StorageError::Read {
                    path: path.map(Path::to_path_buf).unwrap_or_default(),
                    source,
                });
            }
        };
        let state = match (path, file) {
            (Some(path), FileState::Present(..)) => {
                let stored =
                    storage::read_list(path, self.inner.limits.max_bytes, |domains, modified_at| {
                        self.inner.limits.check(domains, modified_at)
                    })?;
                State {
                    domains: stored.domains,
                    updated_at: stored.modified_at,
                    source: ListSource::Storage(path.to_path_buf()),
                    file: stored.state,
                }
            }
            (_, file) => match bundled_snapshot() {
                Some(state) => State { file, ..state },
                None => return Ok(self.list_source()),
            },
        };
        let source = state.source.clone();
        self.swap(state);
        Ok(source)
    }

    /// Stores `list` in the storage file and makes it the list in effect, whatever the dates: the
    /// caller decides. The list must hold at least [`min_domains`](Builder::min_domains) domain
    /// names and fit the size limit ([`Builder::fetch_limits`]); nothing is written otherwise.
    /// The file gets the list's date as its modification time, so that a process which starts
    /// later dates the list the same. After the save the list in effect comes from the storage
    /// file, whatever origin it had. PHP's `saveToStorage($domains)` stores without changing the
    /// list in memory until `bootstrap()` runs, and writes the file in place; here the write is
    /// atomic.
    pub fn save(&self, list: ListSnapshot) -> Result<(), StorageError> {
        let path = self
            .inner
            .storage
            .as_deref()
            .ok_or(StorageError::NotConfigured)?
            .to_path_buf();
        self.inner
            .limits
            .check_count(&list.domains)
            .map_err(|error| StorageError::refused(&path, error))?;
        if let Some(limit) = self.inner.limits.exceeds_size(&list.domains) {
            return Err(StorageError::TooLarge {
                path: path.clone(),
                limit,
            });
        }
        let _writer = lock(&self.inner.writers);
        storage::write(
            &path,
            list.domains.to_json().as_bytes(),
            file_date(list.updated_at),
        )?;
        let source = ListSource::Storage(path.clone());
        self.swap(State::with_list(
            ListSnapshot { source, ..list },
            file_state_of(&path),
        ));
        Ok(())
    }

    /// Deletes the storage file, when it exists. The list in effect stays until it is replaced,
    /// reloaded or refreshed. The cached list is not touched: [`DisposableDomains::adopt`] takes
    /// it only when it is newer, and the Laravel adapter's `flush_cache()` forgets it.
    pub fn flush_storage(&self) -> Result<(), StorageError> {
        let _writer = lock(&self.inner.writers);
        let path = self.inner.storage.as_deref().ok_or(StorageError::NotConfigured)?;
        storage::remove(path)?;
        self.set_file_state(FileState::Absent);
        Ok(())
    }

    /// Fetches every source, in order, and merges the lists. Nothing is stored and the list in
    /// effect stays: follow with [`DisposableDomains::commit_update`], or call
    /// [`DisposableDomains::update`] to do both. Any failure leaves nothing behind.
    ///
    /// Reading a file source blocks the thread until the file is read; only a regular file is read.
    pub async fn fetch_sources<'a>(
        &self,
        fetcher: &'a (impl Fetcher + ?Sized),
        sources: &'a [Source],
    ) -> Result<Fetched, UpdateError> {
        if sources.is_empty() {
            return Err(UpdateError::NoSources);
        }
        let max_bytes = self.inner.limits.max_bytes;
        let mut merged = HashSet::new();
        // The length of the merged list as it will be stored, counted as the names enter.
        let mut json_len = 2usize;
        let mut per_source = Vec::with_capacity(sources.len());
        let mut skipped = 0;
        for source in sources {
            // Errors name the source without its query, which may hold a token.
            let url = source.redacted();
            let bytes = match source.file_path() {
                Some(path) => storage::read_bytes(path, max_bytes).map_err(|source| UpdateError::Read {
                    path: path.to_path_buf(),
                    source,
                })?,
                None => {
                    let bytes = fetcher
                        .fetch(FetchRequest::new(source, max_bytes, self.inner.timeout))
                        .await
                        .map_err(|error| UpdateError::Fetch(rebased(error, &url)))?;
                    // The fetcher is told the limit; one that is written by hand may not keep it.
                    if bytes.len() > max_bytes {
                        return Err(UpdateError::Fetch(FetchError::TooLarge {
                            url: url.clone(),
                            limit: max_bytes,
                        }));
                    }
                    bytes
                }
            };
            let (domains, invalid) =
                Domains::parse_json_counting(&bytes).map_err(|error| UpdateError::Parse {
                    source: url.clone(),
                    error,
                })?;
            skipped += invalid;
            per_source.push((source.clone(), domains.len()));
            for domain in domains.iter() {
                if merged.insert(Box::from(domain)) {
                    if merged.len() > MAX_ENTRIES {
                        return Err(UpdateError::TooMany { limit: MAX_ENTRIES });
                    }
                    // Quotes and a comma; the last name has no comma.
                    json_len = json_len.saturating_add(domain.len() + 3);
                    if json_len.saturating_sub(1) > max_bytes {
                        return Err(UpdateError::TooLarge { limit: max_bytes });
                    }
                }
            }
        }
        Ok(Fetched {
            domains: Domains::from_set(merged),
            per_source,
            skipped,
        })
    }

    /// Stores a fetched list in the storage file and makes it the list in effect, whatever the
    /// dates. A list smaller than the minimum ([`Builder::min_domains`]), or one that does not fit
    /// the size limit ([`Builder::fetch_limits`]), is refused before anything is written.
    ///
    /// Writing blocks the thread until the file is on disk.
    pub fn commit_update(&self, fetched: &Fetched, updated_at: i64) -> Result<UpdateReport, UpdateError> {
        let count = fetched.domains.len();
        let min = self.inner.limits.min_domains;
        if count < min {
            return Err(UpdateError::TooFew { count, min });
        }
        if count > MAX_ENTRIES {
            return Err(UpdateError::TooMany { limit: MAX_ENTRIES });
        }
        // A list that does not fit could not be read back from the storage file.
        if let Some(limit) = self.inner.limits.exceeds_size(&fetched.domains) {
            return Err(UpdateError::TooLarge { limit });
        }
        let _writer = lock(&self.inner.writers);
        let stored = match self.inner.storage.as_deref() {
            Some(path) => {
                storage::write(
                    path,
                    fetched.domains.to_json().as_bytes(),
                    file_date(Some(updated_at)),
                )?;
                Some(path.to_path_buf())
            }
            None => None,
        };
        let source = match &stored {
            Some(path) => ListSource::Storage(path.clone()),
            None => ListSource::Custom,
        };
        self.swap(State::with_list(
            ListSnapshot {
                domains: fetched.domains.clone(),
                updated_at: Some(updated_at),
                source,
            },
            stored.as_deref().map(file_state_of).unwrap_or(FileState::Unknown),
        ));
        Ok(UpdateReport {
            updated_at,
            domains: count,
            per_source: fetched.per_source.clone(),
            skipped: fetched.skipped,
            stored,
        })
    }

    /// [`DisposableDomains::fetch_sources`] followed by
    /// [`DisposableDomains::commit_update`]. PHP's `disposable:update` command does the same
    /// with the configured sources.
    pub async fn update(
        &self,
        fetcher: &(impl Fetcher + ?Sized),
        sources: &[Source],
        updated_at: i64,
    ) -> Result<UpdateReport, UpdateError> {
        let fetched = self.fetch_sources(fetcher, sources).await?;
        self.commit_update(&fetched, updated_at)
    }

    /// Forgets the remembered mail exchangers. They are otherwise remembered for the time to live
    /// of the MX cache, also across a change of list: the cache holds targets, never verdicts, so
    /// every check matches the targets against the list in effect.
    pub fn clear_mx_cache(&self) {
        if let Some(mx) = &self.inner.mx {
            mx.cache.clear();
        }
    }

    async fn matches_with_mx(&self, host: Cow<'_, str>) -> Result<bool, MxError> {
        let active = self.state();
        let policy = &self.inner.policy;
        if policy.whitelist.has(&host) {
            return Ok(false);
        }
        if self.blocked(&active, &host, policy.include_subdomains) {
            return Ok(true);
        }
        let Some(mx) = self.inner.mx.as_ref() else {
            return Err(MxError::NoResolver);
        };
        if let Some(targets) = mx.cache.get(&host) {
            return Ok(targets.iter().any(|target| self.blocked(&active, target, true)));
        }
        let targets: MxTargets = match mx.resolver.mx_hosts(host.to_string()).await {
            Ok(records) => Arc::from(normalize_targets(records)),
            Err(error) => {
                tracing::warn!(domain = %host, %error, "the MX lookup failed; the domain is treated as having no mail exchangers");
                // Not remembered: the next check asks DNS again, as it would without a cache.
                return Ok(false);
            }
        };
        let disposable = targets.iter().any(|target| self.blocked(&active, target, true));
        // An answer with more targets than a domain needs is checked, but not remembered.
        if targets.len() <= MAX_REMEMBERED_MX_TARGETS {
            mx.cache.insert(&host, targets);
        }
        Ok(disposable)
    }

    /// Whether `host` is disposable: not whitelisted, and on the list or the blacklist itself
    /// or, when `walk`, through a parent that is not whitelisted.
    fn blocked(&self, active: &State, host: &str, walk: bool) -> bool {
        let policy = &self.inner.policy;
        if policy.whitelist.has(host) {
            return false;
        }
        let listed = |domain: &str| active.domains.has(domain) || policy.blacklist.has(domain);
        listed(host) || (walk && parents(host).any(|parent| !policy.whitelist.has(parent) && listed(parent)))
    }

    /// [`DisposableDomains::adopt`] for a caller that holds the writer lock and has checked the
    /// list.
    fn adopt_checked(&self, list: ListSnapshot) -> bool {
        let (nothing_loaded, active) =
            self.with_active(|active| (active.source == ListSource::Empty, active.updated_at));
        if !nothing_loaded && !newer(list.updated_at, active) {
            return false;
        }
        self.swap(State::with_list(list, self.file_state()));
        true
    }

    fn state(&self) -> Arc<State> {
        Arc::clone(&read(&self.inner.state))
    }

    fn with_active<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state())
    }

    fn file_state(&self) -> FileState {
        self.with_active(|active| active.file)
    }

    fn set_file_state(&self, file: FileState) {
        let mut state = write(&self.inner.state);
        if state.file != file {
            let active = Arc::make_mut(&mut state);
            active.file = file;
        }
    }

    fn swap(&self, state: State) {
        *write(&self.inner.state) = Arc::new(state);
    }
}

/// Whether `updated_at` is later than the date of the list in effect. A list without a date is
/// never newer.
fn newer(updated_at: Option<i64>, active: Option<i64>) -> bool {
    match (updated_at, active) {
        (Some(updated_at), Some(active)) => updated_at > active,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The modification time a storage file gets for a list dated `updated_at`, in milliseconds
/// since the Unix epoch.
fn file_date(updated_at: Option<i64>) -> Option<SystemTime> {
    updated_at
        .filter(|updated_at| *updated_at >= 0)
        .map(|updated_at| UNIX_EPOCH + Duration::from_millis(updated_at as u64))
}

/// What the storage file is now. A path that cannot be a storage file counts as no file.
fn file_state_of(path: &Path) -> FileState {
    storage::state(path).unwrap_or(FileState::Absent)
}

impl fmt::Debug for DisposableDomains {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisposableDomains")
            .field("len", &self.len())
            .field("source", &self.list_source())
            .field("include_subdomains", &self.include_subdomains())
            .finish_non_exhaustive()
    }
}

/// The lists the sources returned, before [`DisposableDomains::commit_update`] stores them.
#[derive(Clone, Debug)]
pub struct Fetched {
    domains: Domains,
    per_source: Vec<(Source, usize)>,
    skipped: usize,
}

impl Fetched {
    /// The merged list.
    #[must_use]
    pub fn domains(&self) -> &Domains {
        &self.domains
    }

    /// Each source with the number of domain names it contributed.
    #[must_use]
    pub fn per_source(&self) -> &[(Source, usize)] {
        &self.per_source
    }

    /// How many strings in the sources were left out because they are not DNS names.
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

/// What an update did.
#[derive(Clone, Debug)]
pub struct UpdateReport {
    updated_at: i64,
    domains: usize,
    per_source: Vec<(Source, usize)>,
    skipped: usize,
    stored: Option<PathBuf>,
}

impl UpdateReport {
    /// The time the list was given, in milliseconds since the Unix epoch.
    #[must_use]
    pub fn updated_at(&self) -> i64 {
        self.updated_at
    }

    /// The number of domain names in the new list.
    #[must_use]
    pub fn domains(&self) -> usize {
        self.domains
    }

    /// Each source with the number of domain names it contributed.
    #[must_use]
    pub fn per_source(&self) -> &[(Source, usize)] {
        &self.per_source
    }

    /// How many strings in the sources were left out because they are not DNS names.
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// The file the list was stored in, when a storage path is configured.
    #[must_use]
    pub fn stored(&self) -> Option<&Path> {
        self.stored.as_deref()
    }
}

/// Builds a [`DisposableDomains`]. PHP's equivalent is the service provider reading
/// `config/disposable-email.php`, followed by the setters on `DisposableDomains`.
pub struct Builder {
    include_subdomains: bool,
    whitelist: Vec<String>,
    blacklist: Vec<String>,
    storage: Option<PathBuf>,
    domains: Option<Domains>,
    mx_resolver: Option<Box<dyn MxResolver>>,
    mx_disabled: bool,
    mx_cache_ttl: Duration,
    mx_cache_capacity: usize,
    max_bytes: usize,
    timeout: Duration,
    min_domains: usize,
    clock: Option<Clock>,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            include_subdomains: false,
            whitelist: Vec::new(),
            blacklist: Vec::new(),
            storage: None,
            domains: None,
            mx_resolver: None,
            mx_disabled: false,
            mx_cache_ttl: DEFAULT_MX_CACHE_TTL,
            mx_cache_capacity: DEFAULT_MX_CACHE_CAPACITY,
            max_bytes: DEFAULT_MAX_BYTES,
            timeout: DEFAULT_FETCH_TIMEOUT,
            min_domains: 1,
            clock: None,
        }
    }
}

impl fmt::Debug for Builder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Builder")
            .field("include_subdomains", &self.include_subdomains)
            .field("whitelist", &self.whitelist)
            .field("blacklist", &self.blacklist)
            .field("storage", &self.storage)
            .field("custom domains", &self.domains.as_ref().map(Domains::len))
            .field("mx resolver", &self.mx_resolver.as_ref().map(|_| "set"))
            .field("mx cache", &(self.mx_cache_ttl, self.mx_cache_capacity))
            .field("max_bytes", &self.max_bytes)
            .field("timeout", &self.timeout)
            .field("min_domains", &self.min_domains)
            .field("clock", &self.clock.as_ref().map(|_| "set"))
            .finish()
    }
}

impl Builder {
    /// Also treats subdomains of listed domains as disposable. PHP's `include_subdomains`, off by
    /// default. A dot marks the boundary: `subdomainmailinator.com` is not a subdomain of
    /// `mailinator.com`.
    #[must_use]
    pub fn include_subdomains(mut self, include: bool) -> Self {
        self.include_subdomains = include;
        self
    }

    /// Domains that are never disposable, even when a listed parent domain or a listed mail
    /// exchanger matches them. PHP's `whitelist` removes the exact entries from the list, so in
    /// PHP a whitelisted subdomain can still be disposable through its parent.
    #[must_use]
    pub fn whitelist<I, S>(mut self, domains: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.whitelist = domains
            .into_iter()
            .map(|domain| domain.as_ref().to_owned())
            .collect();
        self
    }

    /// Extra domains that are disposable, on top of the list. PHP has no such setting; add
    /// domains to the list itself there.
    #[must_use]
    pub fn blacklist<I, S>(mut self, domains: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.blacklist = domains
            .into_iter()
            .map(|domain| domain.as_ref().to_owned())
            .collect();
        self
    }

    /// The file that holds an updated list: PHP's `storage`, `storage/framework/disposable_domains.json`
    /// by default. When the file exists and the service accepts it, its list is loaded instead of
    /// the bundled list, unless the bundled list is newer.
    #[must_use]
    pub fn storage(mut self, path: impl Into<PathBuf>) -> Self {
        self.storage = Some(path.into());
        self
    }

    /// Starts from these domains instead of the storage file and the bundled list. An empty set
    /// loads no list.
    #[must_use]
    pub fn domains(mut self, domains: Domains) -> Self {
        self.domains = Some(domains);
        self
    }

    /// Looks mail exchangers up with this resolver. PHP's `DisposableDomains::setMxResolver`,
    /// which can also be called later on the service. Without a resolver, the `hickory` feature
    /// supplies [`HickoryMxResolver`](crate::HickoryMxResolver).
    #[must_use]
    pub fn mx_resolver(mut self, resolver: impl MxResolver) -> Self {
        self.mx_resolver = Some(Box::new(resolver));
        self
    }

    /// Turns MX inspection off: [`DisposableDomains::is_disposable_with_mx`] then fails with
    /// [`MxError::NoResolver`], so no validation path can reach DNS.
    #[must_use]
    pub fn without_mx(mut self) -> Self {
        self.mx_disabled = true;
        self
    }

    /// How long remembered mail exchangers are reused, and how many domains are remembered at
    /// most. A capacity of 0 remembers none. PHP's `$mxCache` remembers every domain for the
    /// lifetime of the object.
    #[must_use]
    pub fn mx_cache(mut self, ttl: Duration, capacity: usize) -> Self {
        self.mx_cache_ttl = ttl;
        self.mx_cache_capacity = capacity;
        self
    }

    /// The greatest size of a list, in bytes, and the longest time a fetch may take. The size
    /// limit applies to every fetched source, to the storage file, and to the list an update
    /// stores. PHP limits neither.
    #[must_use]
    pub fn fetch_limits(mut self, max_bytes: usize, timeout: Duration) -> Self {
        self.max_bytes = max_bytes;
        self.timeout = timeout;
        self
    }

    /// The smallest list the service puts in effect. A smaller one is refused wherever it comes
    /// from: an update, the storage file, the cache, or a list set in code while the service runs.
    /// Nothing is written. Zero counts as one: an empty list is never put in effect. PHP stores
    /// an empty list when no source is configured, after which every address passes.
    #[must_use]
    pub fn min_domains(mut self, min: usize) -> Self {
        self.min_domains = min.max(1);
        self
    }

    /// Tells the service what time it is: `now` returns milliseconds since the Unix epoch. With a
    /// clock, the service refuses a list from outside that is dated more than [`MAX_CLOCK_SKEW`]
    /// ahead, as a server with a wrong clock writes it. Without one, dates are not checked.
    #[must_use]
    pub fn clock(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Some(Arc::new(now));
        self
    }

    /// Builds the service. It loads the storage file when there is one and the service accepts
    /// it, else the bundled list, and takes the newer of the two. PHP's `new DisposableDomains`
    /// followed by `bootstrap()`.
    ///
    /// A storage file that cannot be used is an error; when the crate carries the bundled list,
    /// the service is built with that list instead and the problem is logged. With neither a
    /// storage file nor the bundled list, the service starts with no list, and a warning says so.
    pub fn build(self) -> Result<DisposableDomains, BuildError> {
        if self.timeout.is_zero() {
            return Err(BuildError::InvalidTimeout);
        }
        if self.max_bytes == 0 {
            return Err(BuildError::InvalidSizeLimit);
        }
        if self.mx_cache_capacity > 0 && self.mx_cache_ttl.is_zero() {
            return Err(BuildError::InvalidMxCacheTtl);
        }
        let limits = Limits {
            min_domains: self.min_domains,
            max_bytes: self.max_bytes,
            clock: self.clock.clone(),
        };
        let state = self.initial_snapshot(&limits)?;
        Ok(self.assemble(limits, state))
    }

    fn initial_snapshot(&self, limits: &Limits) -> Result<State, BuildError> {
        let path = self.storage.as_deref();
        let looked = path.map(storage::state).unwrap_or(Ok(FileState::Unknown));
        let mut state = State {
            domains: Domains::default(),
            updated_at: None,
            source: ListSource::Empty,
            file: looked.as_ref().copied().unwrap_or(FileState::Unknown),
        };
        if let Some(domains) = &self.domains {
            state.domains = domains.clone();
            state.source = ListSource::Custom;
            return Ok(state);
        }
        // A storage file that cannot be used is an error without the bundled list, and a warning
        // with it.
        let unusable = |error: StorageError| -> Result<Option<(PathBuf, StoredList)>, BuildError> {
            if !cfg!(feature = "bundled-domains") {
                return Err(error.into());
            }
            tracing::warn!(%error, "the domain list in storage is unusable; using the bundled list");
            Ok(None)
        };
        let stored = match (path, looked) {
            // Something is at the storage path that cannot be a storage file.
            (Some(path), Err(source)) => unusable(StorageError::Read {
                path: path.to_path_buf(),
                source,
            })?,
            (Some(path), Ok(FileState::Present(..))) => {
                match storage::read_list(path, limits.max_bytes, |domains, modified_at| {
                    limits.check(domains, modified_at)
                }) {
                    Ok(stored) => Some((path.to_path_buf(), stored)),
                    Err(error) => unusable(error)?,
                }
            }
            _ => None,
        };
        let bundled = bundled_snapshot();
        match (stored, bundled) {
            // The bundled list only wins when it is newer: a tie goes to the storage file, which
            // PHP loads whenever it exists.
            (Some((_, stored)), Some(bundled)) if bundled.updated_at > stored.modified_at => Ok(State {
                file: state.file,
                ..bundled
            }),
            (Some((path, stored)), _) => {
                state.domains = stored.domains;
                state.updated_at = stored.modified_at;
                state.source = ListSource::Storage(path);
                Ok(state)
            }
            (None, Some(bundled)) => Ok(State {
                file: state.file,
                ..bundled
            }),
            (None, None) => Ok(state),
        }
    }

    fn assemble(self, limits: Limits, state: State) -> DisposableDomains {
        let mx_resolver = match (self.mx_disabled, self.mx_resolver) {
            (true, _) => None,
            (false, Some(resolver)) => Some(resolver),
            (false, None) => default_mx_resolver(),
        };
        if state.domains.is_empty() {
            tracing::warn!(
                "no disposable domain list is loaded, so no address is disposable; run disposable:update or configure a storage file"
            );
        }
        DisposableDomains {
            inner: Arc::new(Inner {
                policy: Policy {
                    whitelist: Domains::new(self.whitelist),
                    blacklist: Domains::new(self.blacklist),
                    include_subdomains: self.include_subdomains,
                },
                storage: self.storage,
                timeout: self.timeout,
                limits,
                mx: mx_resolver.map(|resolver| Mx {
                    resolver,
                    cache: MxCache::new(self.mx_cache_ttl, self.mx_cache_capacity),
                }),
                state: RwLock::new(Arc::new(state)),
                writers: Mutex::new(()),
            }),
        }
    }
}

#[cfg(feature = "hickory")]
fn default_mx_resolver() -> Option<Box<dyn MxResolver>> {
    Some(Box::new(crate::HickoryMxResolver::new()) as Box<dyn MxResolver>)
}

#[cfg(not(feature = "hickory"))]
fn default_mx_resolver() -> Option<Box<dyn MxResolver>> {
    None
}

fn bundled_snapshot() -> Option<State> {
    #[cfg(feature = "bundled-domains")]
    {
        crate::bundled::snapshot()
    }
    #[cfg(not(feature = "bundled-domains"))]
    {
        None
    }
}

fn empty_state() -> State {
    State {
        domains: Domains::default(),
        updated_at: None,
        source: ListSource::Empty,
        file: FileState::Unknown,
    }
}

/// Moves a fetch error onto the source it came from, so custom fetchers get the source right.
/// `url` is the source as [`Source::redacted`] writes it.
fn rebased(error: FetchError, url: &str) -> FetchError {
    match error {
        FetchError::Status { status, .. } => FetchError::Status {
            url: url.to_owned(),
            status,
        },
        FetchError::TooLarge { limit, .. } => FetchError::TooLarge {
            url: url.to_owned(),
            limit,
        },
        FetchError::Timeout { .. } => FetchError::Timeout { url: url.to_owned() },
        // The fetcher's own error: its message is the fetcher's to word.
        error => error,
    }
}

/// Normalises MX targets: the null MX (`.`) and targets that are not DNS names are dropped, and
/// every target appears once.
fn normalize_targets(targets: Vec<String>) -> Vec<Box<str>> {
    let mut seen = HashSet::new();
    targets
        .into_iter()
        .filter_map(|target| normalize_domain(&target))
        .filter(|target| seen.insert(target.clone()))
        .map(String::into_boxed_str)
        .collect()
}

/// The normalised MX targets of one domain, shared between the cache and its readers.
type MxTargets = Arc<[Box<str>]>;

struct MxCache {
    ttl: Duration,
    capacity: usize,
    entries: Mutex<MxEntries>,
    /// The time now: the system's, or one a test sets.
    clock: Option<Arc<dyn Fn() -> Instant + Send + Sync>>,
}

#[derive(Default)]
struct MxEntries {
    by_domain: HashMap<Box<str>, (Instant, MxTargets)>,
    order: VecDeque<Box<str>>,
}

impl MxCache {
    fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            ttl,
            capacity,
            entries: Mutex::new(MxEntries::default()),
            clock: None,
        }
    }

    fn now(&self) -> Instant {
        self.clock.as_ref().map_or_else(Instant::now, |clock| clock())
    }

    #[cfg(test)]
    /// A cache that tells the time by `clock`, for tests.
    fn with_clock(ttl: Duration, capacity: usize, clock: Arc<dyn Fn() -> Instant + Send + Sync>) -> Self {
        Self {
            ttl,
            capacity,
            entries: Mutex::new(MxEntries::default()),
            clock: Some(clock),
        }
    }

    fn get(&self, domain: &str) -> Option<MxTargets> {
        if self.capacity == 0 {
            return None;
        }
        let mut entries = lock(&self.entries);
        let (fetched_at, targets) = entries.by_domain.get(domain)?;
        if self.now().saturating_duration_since(*fetched_at) > self.ttl {
            entries.by_domain.remove(domain);
            entries.order.retain(|key| key.as_ref() != domain);
            return None;
        }
        Some(Arc::clone(targets))
    }

    fn insert(&self, domain: &str, targets: MxTargets) {
        if self.capacity == 0 {
            return;
        }
        let mut entries = lock(&self.entries);
        if entries
            .by_domain
            .insert(domain.into(), (self.now(), Arc::clone(&targets)))
            .is_none()
        {
            entries.order.push_back(domain.into());
        }
        while entries.order.len() > self.capacity {
            if let Some(oldest) = entries.order.pop_front() {
                entries.by_domain.remove(&oldest);
            }
        }
    }

    fn clear(&self) {
        let mut entries = lock(&self.entries);
        entries.by_domain.clear();
        entries.order.clear();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mx_entries_expire_by_the_clock() {
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = {
            let now = Arc::clone(&now);
            move || *now.lock().unwrap()
        };
        let cache = MxCache::with_clock(Duration::from_secs(60), 10, Arc::new(clock));
        let targets: MxTargets = Arc::from(vec!["mx.example".into()]);
        cache.insert("a.example", Arc::clone(&targets));
        assert!(cache.get("a.example").is_some());

        // The entry is there for the whole time to live, its last moment included.
        *now.lock().unwrap() += Duration::from_secs(60);
        assert!(cache.get("a.example").is_some());
        // Past it the entry is gone, and it stays gone.
        *now.lock().unwrap() += Duration::from_secs(1);
        assert!(cache.get("a.example").is_none());
        assert!(cache.get("a.example").is_none());
    }
}
