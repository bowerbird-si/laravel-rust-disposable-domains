use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use crate::domain::{email_domain, normalize_domain, parents};
use crate::fetch::{FetchError, FetchRequest, Fetcher};
use crate::list::{Domains, ParseError};
use crate::mx::{MxError, MxResolver};
use crate::source::{Source, SourceError};
use crate::storage::{self, FileState, StorageError};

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

/// Where the list in effect came from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListSource {
    /// A list set in code: [`Builder::domains`], [`DisposableDomains::replace`], or an update
    /// that could not be stored because no storage path is configured.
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
    /// A source is not an `https` URL or the path of a file.
    #[error("`{0}` is not a usable source: {1}")]
    InvalidSource(String, #[source] SourceError),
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
        source: std::io::Error,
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
/// Create one with [`DisposableDomains::builder`].
#[derive(Clone)]
pub struct DisposableDomains {
    inner: Arc<Inner>,
}

struct Inner {
    policy: Policy,
    storage: Option<PathBuf>,
    max_bytes: usize,
    timeout: Duration,
    min_domains: usize,
    mx: Option<Mx>,
    state: RwLock<Arc<Snapshot>>,
    /// Serialises everything that changes the storage file or the list in effect.
    writers: Mutex<()>,
}

struct Policy {
    whitelist: Domains,
    blacklist: Domains,
    include_subdomains: bool,
}

struct Mx {
    resolver: Box<dyn MxResolver>,
    cache: MxCache,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) domains: Domains,
    /// When the list was updated, in seconds since the Unix epoch; `None` when unknown.
    pub(crate) updated_at: Option<i64>,
    pub(crate) source: ListSource,
    /// What the service last saw of the storage file.
    pub(crate) file: FileState,
}

impl DisposableDomains {
    /// A builder with PHP's defaults: no whitelist, no subdomains, no storage path, the bundled
    /// list.
    #[must_use]
    pub fn builder() -> Builder {
        Builder::default()
    }

    /// A service with PHP's defaults: the bundled list, no whitelist, no subdomain matching, and
    /// MX inspection with the system's DNS resolver.
    ///
    /// ```
    /// use laravel_rust_disposable_domains_core::DisposableDomains;
    ///
    /// let disposable = DisposableDomains::bundled();
    ///
    /// assert!(disposable.is_disposable("someone@yopmail.com"));
    /// assert!(!disposable.is_disposable("someone@gmail.com"));
    /// ```
    #[must_use]
    pub fn bundled() -> Self {
        Builder::default().assemble(bundled_snapshot().unwrap_or_else(empty_snapshot))
    }

    /// Whether `email` is on a disposable email service. A value without a domain, or with a
    /// domain that is not a DNS name, is not disposable. PHP's `DisposableDomains::isDisposable`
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
    /// blacklist.
    pub fn is_disposable_domain(&self, domain: &str) -> bool {
        let Some(host) = normalize_domain(domain) else {
            return false;
        };
        self.blocked(&self.snapshot(), &host, self.inner.policy.include_subdomains)
    }

    /// [`DisposableDomains::is_disposable`], and when the address is not on the list, also
    /// checks each of its mail exchangers the way [`DisposableDomains::is_disposable_domain`]
    /// checks parents, whatever `include_subdomains` says. PHP's `isDisposable($email, true)`.
    ///
    /// The list is checked first, so a listed address costs no DNS query. A domain with no MX
    /// record, and a lookup that fails (which is logged), add no exchanger. An error means MX
    /// inspection is not available at all.
    pub async fn is_disposable_with_mx(&self, email: &str) -> Result<bool, MxError> {
        match email_domain(email).and_then(normalize_domain) {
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
        match normalize_domain(domain) {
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

    /// When the list in effect was updated, in seconds since the Unix epoch, when known.
    #[must_use]
    pub fn updated_at(&self) -> Option<i64> {
        self.with_active(|active| active.updated_at)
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
            .is_some_and(|path| matches!(storage::state(path), FileState::Present(..)))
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

    /// Makes `domains` the list in effect, whatever its date. PHP's `setWhitelist` and the other
    /// setters change the service in place; here the whitelist and the subdomain setting are
    /// fixed, and this is the way to change the list.
    pub fn replace(&self, domains: Domains, updated_at: Option<i64>, source: ListSource) {
        let _writer = lock(&self.inner.writers);
        self.swap(Snapshot {
            domains,
            updated_at,
            source,
            file: self.file_state(),
        });
    }

    /// Makes `domains` the list in effect when it is not older than the current one: the Laravel
    /// adapter uses it for a list published through the cache. Returns whether the list changed.
    pub fn adopt(&self, domains: Domains, updated_at: Option<i64>, source: ListSource) -> bool {
        let _writer = lock(&self.inner.writers);
        self.adopt_locked(domains, updated_at, source)
    }

    /// Reads the storage file again when it changed since the service last looked, and makes its
    /// list current when it is not older than the list in effect. Returns whether the list
    /// changed. A file that disappeared leaves the list in effect alone.
    pub fn refresh(&self) -> Result<bool, StorageError> {
        let _writer = lock(&self.inner.writers);
        let Some(path) = self.inner.storage.as_deref() else {
            return Ok(false);
        };
        let state = storage::state(path);
        if self.with_active(|active| active.file == state) {
            return Ok(false);
        }
        let changed = if let FileState::Present(..) = state {
            let stored = storage::read_list(path, self.inner.max_bytes)?;
            self.adopt_locked(
                stored.domains,
                stored.modified_at,
                ListSource::Storage(path.to_path_buf()),
            )
        } else {
            false
        };
        self.set_file_state(state);
        Ok(changed)
    }

    /// Loads the list the way the service loads it when it is built, whatever the dates: the
    /// storage file's list, or else the bundled list. PHP's `bootstrap()` reloads from the cache
    /// first; that part belongs to the Laravel adapter. Without a storage file and without the
    /// bundled list, the list in effect stays. Returns where the list in effect comes from.
    pub fn reload(&self) -> Result<ListSource, StorageError> {
        let _writer = lock(&self.inner.writers);
        let path = self.inner.storage.as_deref();
        let state = path.map(storage::state).unwrap_or(FileState::Unknown);
        let snapshot = match (path, state) {
            (Some(path), FileState::Present(..)) => {
                let stored = storage::read_list(path, self.inner.max_bytes)?;
                Snapshot {
                    domains: stored.domains,
                    updated_at: stored.modified_at,
                    source: ListSource::Storage(path.to_path_buf()),
                    file: stored.state,
                }
            }
            (_, state) => match bundled_snapshot() {
                Some(mut snapshot) => {
                    snapshot.file = state;
                    snapshot
                }
                None => return Ok(self.with_active(|active| active.source.clone())),
            },
        };
        let source = snapshot.source.clone();
        self.swap(snapshot);
        Ok(source)
    }

    /// Stores `domains` in the storage file and makes it current when it is not older than the
    /// list in effect. Returns whether the list in effect changed. PHP's `saveToStorage($domains)`
    /// stores without changing the list in memory until `bootstrap()` runs, and writes the file in
    /// place; here the write is atomic.
    pub fn save(&self, domains: &Domains, updated_at: i64) -> Result<bool, StorageError> {
        let _writer = lock(&self.inner.writers);
        let path = self
            .inner
            .storage
            .as_deref()
            .ok_or(StorageError::NotConfigured)?
            .to_path_buf();
        storage::write(&path, domains.to_json().as_bytes())?;
        let state = storage::state(&path);
        let changed = self.adopt_locked(domains.clone(), Some(updated_at), ListSource::Storage(path));
        self.set_file_state(state);
        Ok(changed)
    }

    /// Deletes the storage file, when it exists. The list in effect stays until it is replaced,
    /// reloaded or refreshed; the Laravel adapter also forgets the cached list.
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
    /// Reading a file source blocks the thread until the file is read.
    pub async fn fetch_sources<'a>(
        &self,
        fetcher: &'a (impl Fetcher + ?Sized),
        sources: &'a [Source],
    ) -> Result<Fetched, UpdateError> {
        if sources.is_empty() {
            return Err(UpdateError::NoSources);
        }
        let mut merged = HashSet::new();
        let mut per_source = Vec::with_capacity(sources.len());
        let mut skipped = 0;
        for source in sources {
            let url = source.as_str().to_owned();
            let bytes = match source.file_path() {
                Some(path) => {
                    storage::read_bytes(path, self.inner.max_bytes).map_err(|source| UpdateError::Read {
                        path: path.to_path_buf(),
                        source,
                    })?
                }
                None => fetcher
                    .fetch(FetchRequest::new(
                        source,
                        self.inner.max_bytes,
                        self.inner.timeout,
                    ))
                    .await
                    .map_err(|error| UpdateError::Fetch(rebased(error, &url)))?,
            };
            let (domains, invalid) = Domains::parse_json_counting(&bytes)
                .map_err(|error| UpdateError::Parse { source: url, error })?;
            skipped += invalid;
            per_source.push((source.clone(), domains.len()));
            merged.extend(domains.iter().map(Box::from));
        }
        Ok(Fetched {
            domains: Domains::from_set(merged),
            per_source,
            skipped,
        })
    }

    /// Stores a fetched list in the storage file and makes it the list in effect. A list smaller
    /// than the minimum ([`Builder::min_domains`]) is refused before anything is written.
    ///
    /// Writing blocks the thread until the file is on disk.
    pub fn commit_update(&self, fetched: &Fetched, updated_at: i64) -> Result<UpdateReport, UpdateError> {
        let count = fetched.domains.len();
        if count < self.inner.min_domains {
            return Err(UpdateError::TooFew {
                count,
                min: self.inner.min_domains,
            });
        }
        let _writer = lock(&self.inner.writers);
        let stored = match self.inner.storage.as_deref() {
            Some(path) => {
                storage::write(path, fetched.domains.to_json().as_bytes())?;
                Some(path.to_path_buf())
            }
            None => None,
        };
        let source = match &stored {
            Some(path) => ListSource::Storage(path.clone()),
            None => ListSource::Custom,
        };
        self.swap(Snapshot {
            domains: fetched.domains.clone(),
            updated_at: Some(updated_at),
            source,
            file: stored
                .as_deref()
                .map(storage::state)
                .unwrap_or(FileState::Unknown),
        });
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
    /// of the MX cache, and never across a change of list: the cache holds targets, not verdicts.
    pub fn clear_mx_cache(&self) {
        if let Some(mx) = &self.inner.mx {
            mx.cache.clear();
        }
    }

    async fn matches_with_mx(&self, host: String) -> Result<bool, MxError> {
        let active = self.snapshot();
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
        let targets: MxTargets = match mx.resolver.mx_hosts(host.clone()).await {
            Ok(records) => Arc::from(normalize_targets(records)),
            Err(error) => {
                tracing::warn!(domain = %host, %error, "the MX lookup failed; the domain is treated as having no mail exchangers");
                Arc::from(Vec::new())
            }
        };
        let disposable = targets.iter().any(|target| self.blocked(&active, target, true));
        mx.cache.insert(&host, targets);
        Ok(disposable)
    }

    /// Whether `host` is disposable: not whitelisted, and on the list or the blacklist itself
    /// or, when `walk`, through a parent that is not whitelisted.
    fn blocked(&self, active: &Snapshot, host: &str, walk: bool) -> bool {
        let policy = &self.inner.policy;
        if policy.whitelist.has(host) {
            return false;
        }
        let listed = |domain: &str| active.domains.has(domain) || policy.blacklist.has(domain);
        listed(host) || (walk && parents(host).any(|parent| !policy.whitelist.has(parent) && listed(parent)))
    }

    fn adopt_locked(&self, domains: Domains, updated_at: Option<i64>, source: ListSource) -> bool {
        let order = |at: Option<i64>| at.unwrap_or(i64::MIN);
        if order(updated_at) < order(self.with_active(|active| active.updated_at)) {
            return false;
        }
        self.swap(Snapshot {
            domains,
            updated_at,
            source,
            file: self.file_state(),
        });
        true
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&read(&self.inner.state))
    }

    fn with_active<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> T {
        read(&self.snapshot())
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

    fn swap(&self, snapshot: Snapshot) {
        *write(&self.inner.state) = Arc::new(snapshot);
    }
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
    /// The time the list was given, in seconds since the Unix epoch.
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
    /// by default. When the file exists, its list is loaded instead of the bundled list, unless
    /// the bundled list is newer.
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

    /// The greatest size of a fetched list, in bytes, and the longest time a fetch may take. The
    /// size limit also applies to the storage file. PHP limits neither.
    #[must_use]
    pub fn fetch_limits(mut self, max_bytes: usize, timeout: Duration) -> Self {
        self.max_bytes = max_bytes;
        self.timeout = timeout;
        self
    }

    /// The smallest list an update accepts; a smaller one is refused and nothing is written.
    /// PHP stores an empty list when no source is configured, after which every address passes.
    #[must_use]
    pub fn min_domains(mut self, min: usize) -> Self {
        self.min_domains = min;
        self
    }

    /// Builds the service. It loads the storage file when there is one, else the bundled list,
    /// and takes the newer of the two. PHP's `new DisposableDomains` followed by `bootstrap()`.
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
        let snapshot = self.initial_snapshot()?;
        Ok(self.assemble(snapshot))
    }

    fn initial_snapshot(&self) -> Result<Snapshot, BuildError> {
        let path = self.storage.as_deref();
        let state = path.map(storage::state).unwrap_or(FileState::Unknown);
        let mut snapshot = Snapshot {
            domains: Domains::default(),
            updated_at: None,
            source: ListSource::Empty,
            file: state,
        };
        if let Some(domains) = &self.domains {
            snapshot.domains = domains.clone();
            snapshot.source = ListSource::Custom;
            return Ok(snapshot);
        }
        let stored = match (path, state) {
            (Some(path), FileState::Present(..)) => match storage::read_list(path, self.max_bytes) {
                Ok(stored) => Some(stored),
                Err(error) => {
                    if !cfg!(feature = "bundled-domains") {
                        return Err(error.into());
                    }
                    tracing::warn!(path = %path.display(), %error, "the domain list in storage is unusable; using the bundled list");
                    None
                }
            },
            _ => None,
        };
        let bundled = bundled_snapshot();
        let (domains, updated_at, source) = match (stored, bundled) {
            (Some(stored), Some(bundled)) if bundled.updated_at > stored.modified_at => {
                (bundled.domains, bundled.updated_at, ListSource::Bundled)
            }
            (Some(stored), _) => {
                let source = path.map_or(ListSource::Custom, |path| ListSource::Storage(path.to_path_buf()));
                (stored.domains, stored.modified_at, source)
            }
            (None, Some(bundled)) => (bundled.domains, bundled.updated_at, ListSource::Bundled),
            (None, None) => return Ok(snapshot),
        };
        snapshot.domains = domains;
        snapshot.updated_at = updated_at;
        snapshot.source = source;
        Ok(snapshot)
    }

    fn assemble(self, snapshot: Snapshot) -> DisposableDomains {
        let mx_resolver = match (self.mx_disabled, self.mx_resolver) {
            (true, _) => None,
            (false, Some(resolver)) => Some(resolver),
            (false, None) => default_mx_resolver(),
        };
        if snapshot.domains.is_empty() {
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
                max_bytes: self.max_bytes,
                timeout: self.timeout,
                min_domains: self.min_domains,
                mx: mx_resolver.map(|resolver| Mx {
                    resolver,
                    cache: MxCache::new(self.mx_cache_ttl, self.mx_cache_capacity),
                }),
                state: RwLock::new(Arc::new(snapshot)),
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

fn bundled_snapshot() -> Option<Snapshot> {
    #[cfg(feature = "bundled-domains")]
    {
        crate::bundled::snapshot()
    }
    #[cfg(not(feature = "bundled-domains"))]
    {
        None
    }
}

fn empty_snapshot() -> Snapshot {
    Snapshot {
        domains: Domains::default(),
        updated_at: None,
        source: ListSource::Empty,
        file: FileState::Unknown,
    }
}

/// Moves a fetch error onto the source it came from, so custom fetchers get the source right.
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
        }
    }

    fn get(&self, domain: &str) -> Option<MxTargets> {
        if self.capacity == 0 {
            return None;
        }
        let mut entries = lock(&self.entries);
        let (fetched_at, targets) = entries.by_domain.get(domain)?;
        if fetched_at.elapsed() > self.ttl {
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
            .insert(domain.into(), (Instant::now(), Arc::clone(&targets)))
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
