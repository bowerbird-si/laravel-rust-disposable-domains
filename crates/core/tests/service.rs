//! The service against the truth tables of the README, and the PHP tests of 3.0.1. These tests
//! need the bundled list; `without_bundle.rs` covers the crate built without it.
#![cfg(feature = "bundled-domains")]
// Everything here is test code; `clippy.toml` only exempts `#[test]` functions from the unwrapping lints.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use laravel_rust_disposable_domains_core::testing::StaticFetcher;
use laravel_rust_disposable_domains_core::{
    BuildError, DEFAULT_MX_CACHE_TTL, DEFAULT_SOURCE, DisposableDomains, Domains, FetchError, FetchFuture,
    FetchRequest, Fetcher, ListError, ListSnapshot, ListSource, MAX_CLOCK_SKEW, MxError, MxFuture,
    MxLookupError, MxResolver, Source, StorageError, UpdateError, bundled,
};

const LIST: [&str; 3] = ["yopmail.com", "mailinator.com", "mail.mailinator.com"];
/// Later than the bundled list, so a list dated with it is newer. In milliseconds.
const NEWER: i64 = 1_800_000_000_000;
/// What the clock says in the tests that give the service one. In milliseconds.
const NOW: i64 = NEWER;

fn service(list: &[&str]) -> DisposableDomains {
    DisposableDomains::builder()
        .without_mx()
        .domains(Domains::new(list.iter().copied()))
        .build()
        .unwrap()
}

fn disposable(email: &str) -> bool {
    service(&LIST).is_disposable(email)
}

#[test]
fn matches_the_php_list_tests() {
    for listed in [
        "example@yopmail.com",
        "example@mailinator.com",
        "example@mail.mailinator.com",
        "EXAMPLE@YOPMAIL.COM",
        "User@Yopmail.Com.",
        "user@account.yahóo.com",
    ] {
        let mut list = LIST.to_vec();
        list.push("account.xn--yaho-sqa.com");
        assert!(service(&list).is_disposable(listed), "{listed}");
        assert!(!service(&list).is_not_disposable(listed), "{listed}");
        assert!(!service(&list).is_indisposable(listed), "{listed}");
    }
    for clean in [
        "example@gmail.com",
        "example@isnotdisposable.mailinator.com",
        "example@subdomain.mailinator.com",
    ] {
        assert!(!disposable(clean), "{clean}");
        assert!(service(&LIST).is_not_disposable(clean), "{clean}");
        assert!(service(&LIST).is_indisposable(clean), "{clean}");
    }
}

#[test]
fn a_value_without_a_domain_is_not_disposable() {
    for input in [
        "yopmail.com",
        "",
        "user@",
        "@",
        "user@0",
        "user@[127.0.0.1]",
        "user@exa mple.com",
        "user@yopmail..com",
    ] {
        assert!(!disposable(input), "{input:?}");
    }
    // PHP splits at the first `@` and misses the domain of a quoted local part that holds one.
    assert!(disposable("\"a@b\"@yopmail.com"));
    // PHP treats the domain `0` as missing; here a listed `0` is a domain.
    assert!(service(&["0"]).is_disposable("user@0"));
}

#[test]
fn subdomains_match_only_at_a_label_boundary_and_only_when_enabled() {
    let exact = service(&["mailinator.com"]);
    assert!(!exact.is_disposable("example@mail.mailinator.com"));
    assert!(!exact.is_disposable("example@a.b.mailinator.com"));

    let subdomains = DisposableDomains::builder()
        .without_mx()
        .include_subdomains(true)
        .domains(Domains::new(["mailinator.com"]))
        .build()
        .unwrap();
    assert!(subdomains.include_subdomains());
    assert!(subdomains.is_disposable("example@mailinator.com"));
    assert!(subdomains.is_disposable("example@subdomain.mailinator.com"));
    assert!(subdomains.is_disposable("example@a.b.mailinator.com"));
    // Not a subdomain of mailinator.com.
    assert!(!subdomains.is_disposable("example@subdomainmailinator.com"));
    assert!(!subdomains.is_disposable("example@mailinator.com.evil.example"));
    assert!(subdomains.is_disposable_domain("Subdomain.Mailinator.Com."));
    assert!(!subdomains.is_disposable_domain("not a domain"));
}

#[test]
fn whitelist_wins_and_blacklist_adds() {
    let whitelisted = DisposableDomains::builder()
        .without_mx()
        .include_subdomains(true)
        .whitelist(["YOPMAIL.com", "mail.mailinator.com"])
        .domains(Domains::new(LIST))
        .build()
        .unwrap();
    assert_eq!(
        whitelisted.whitelist(),
        &Domains::new(["yopmail.com", "mail.mailinator.com"])
    );
    assert!(!whitelisted.is_disposable("example@yopmail.com"));
    // A whitelisted parent lets its unlisted subdomains pass, as in PHP.
    assert!(!whitelisted.is_disposable("example@subdomain.yopmail.com"));
    // The exact whitelisted domain passes although its parent is listed. PHP still rejects it.
    assert!(!whitelisted.is_disposable("example@mail.mailinator.com"));
    // An unlisted sibling under the same parent is still disposable.
    assert!(whitelisted.is_disposable("example@forum.mailinator.com"));
    assert!(whitelisted.is_disposable("example@mailinator.com"));

    let blacklisted = DisposableDomains::builder()
        .without_mx()
        .blacklist(["throwaway.example"])
        .domains(Domains::default())
        .build()
        .unwrap();
    assert_eq!(blacklisted.blacklist(), &Domains::new(["throwaway.example"]));
    assert!(blacklisted.is_disposable("example@THROWAWAY.example"));
    assert!(!blacklisted.is_disposable("example@sub.throwaway.example"));
    assert!(!blacklisted.is_disposable("example@gmail.com"));
}

#[test]
fn the_whitelist_wins_over_the_blacklist() {
    let both = DisposableDomains::builder()
        .without_mx()
        .whitelist(["throwaway.example"])
        .blacklist(["throwaway.example"])
        .domains(Domains::default())
        .build()
        .unwrap();
    assert!(!both.is_disposable("example@throwaway.example"));
}

/// Counts lookups, answers what it was told, and can be told to fail.
#[derive(Clone, Default)]
struct CountingResolver {
    calls: Arc<AtomicUsize>,
    fail: Arc<AtomicBool>,
    targets: Vec<String>,
}

impl CountingResolver {
    fn new(targets: &[&str]) -> (Self, Arc<AtomicUsize>) {
        Self::owned(targets.iter().map(|target| (*target).to_owned()).collect())
    }

    fn owned(targets: Vec<String>) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: Arc::clone(&calls),
                fail: Arc::new(AtomicBool::new(false)),
                targets,
            },
            calls,
        )
    }

    fn build(self, list: &[&str]) -> DisposableDomains {
        DisposableDomains::builder()
            .domains(Domains::new(list.iter().copied()))
            .mx_resolver(self)
            .build()
            .unwrap()
    }
}

impl MxResolver for CountingResolver {
    fn mx_hosts(&self, _domain: String) -> MxFuture {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (targets, fail) = (self.targets.clone(), Arc::clone(&self.fail));
        Box::pin(async move {
            if fail.load(Ordering::SeqCst) {
                return Err(MxLookupError::new(std::io::Error::other("DNS is down")));
            }
            Ok(targets.clone())
        })
    }
}

#[tokio::test]
async fn mx_targets_match_at_label_boundaries_whatever_the_subdomain_setting() {
    let (resolver, calls) = CountingResolver::new(&["MAIL.YOPMAIL.COM."]);
    let disposable = resolver.build(&LIST);
    let front = "user@front-domain.example";

    assert!(!disposable.is_disposable(front));
    assert!(disposable.is_disposable_with_mx(front).await.unwrap());
    assert!(!disposable.is_not_disposable_with_mx(front).await.unwrap());
    assert!(!disposable.is_indisposable_with_mx(front).await.unwrap());
    assert!(
        disposable
            .is_disposable_domain_with_mx("front-domain.example")
            .await
            .unwrap()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_listed_address_costs_no_lookup_and_the_whitelist_skips_dns() {
    let (resolver, calls) = CountingResolver::new(&["mx.example"]);
    let disposable = resolver.build(&LIST);
    assert!(
        disposable
            .is_disposable_with_mx("example@yopmail.com")
            .await
            .unwrap()
    );
    assert!(!disposable.is_disposable_with_mx("no-domain").await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let (resolver, calls) = CountingResolver::new(&["mx.yopmail.com"]);
    let whitelisted = DisposableDomains::builder()
        .whitelist(["yopmail.com"])
        .domains(Domains::new(LIST))
        .mx_resolver(resolver)
        .build()
        .unwrap();
    // PHP would still reject it through its mail exchanger.
    assert!(
        !whitelisted
            .is_disposable_with_mx("example@yopmail.com")
            .await
            .unwrap()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn mx_targets_are_normalised_and_the_null_mx_is_dropped() {
    let (resolver, _) =
        CountingResolver::new(&["", ".", "not a domain", "MAIL.YOPMAIL.COM.", "mail.yopmail.com"]);
    let disposable = resolver.build(&LIST);
    assert!(
        disposable
            .is_disposable_with_mx("user@front.example")
            .await
            .unwrap()
    );

    let (resolver, _) = CountingResolver::new(&["."]);
    let null_mx = resolver.build(&LIST);
    assert!(!null_mx.is_disposable_with_mx("user@front.example").await.unwrap());
}

#[tokio::test]
async fn the_mail_exchanger_of_a_subdomain_counts_even_when_it_is_the_subdomain_itself() {
    // PHP deduplicates the target against the domain and then skips the parent walk.
    let (resolver, _) = CountingResolver::new(&["subdomain.mailinator.com."]);
    let disposable = resolver.build(&["mailinator.com"]);
    assert!(
        disposable
            .is_disposable_with_mx("user@subdomain.mailinator.com")
            .await
            .unwrap()
    );
    assert!(!disposable.is_disposable("user@subdomain.mailinator.com"));
}

#[tokio::test]
async fn a_failed_lookup_adds_no_exchanger_and_is_not_remembered() {
    let calls = Arc::new(AtomicUsize::new(0));
    let dns_is_down = Arc::new(AtomicBool::new(true));
    let disposable = DisposableDomains::builder()
        .domains(Domains::new(LIST))
        .mx_resolver(CountingResolver {
            calls: Arc::clone(&calls),
            fail: Arc::clone(&dns_is_down),
            targets: vec!["mx.yopmail.com".to_owned()],
        })
        .build()
        .unwrap();
    // The lookup fails: no exchanger is added, so the address passes for now.
    assert!(
        !disposable
            .is_disposable_with_mx("user@front.example")
            .await
            .unwrap()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // PHP keeps the empty answer for the rest of the object's life. Here the next check asks
    // DNS again, and finds the exchanger.
    dns_is_down.store(false, Ordering::SeqCst);
    assert!(
        disposable
            .is_disposable_with_mx("user@front.example")
            .await
            .unwrap()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn without_a_resolver_mx_inspection_is_an_error_and_the_list_still_works() {
    let disposable = service(&LIST);
    let error = disposable
        .is_disposable_with_mx("example@gmail.com")
        .await
        .unwrap_err();
    assert!(matches!(error, MxError::NoResolver));
    assert!(disposable.is_disposable("example@yopmail.com"));
}

#[tokio::test]
async fn targets_are_remembered_per_domain_not_per_verdict() {
    let (resolver, calls) = CountingResolver::new(&["mx.yopmail.com"]);
    let disposable = resolver.build(&LIST);
    assert!(disposable.is_disposable_with_mx("a@front.example").await.unwrap());
    assert!(
        disposable
            .is_disposable_with_mx("b@FRONT.example.")
            .await
            .unwrap()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // A new list changes the verdict without a new lookup.
    disposable
        .replace(ListSnapshot::new(
            Domains::new(["gmail.com"]),
            None,
            ListSource::Custom,
        ))
        .unwrap();
    assert!(!disposable.is_disposable_with_mx("c@front.example").await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    disposable.clear_mx_cache();
    assert!(!disposable.is_disposable_with_mx("d@front.example").await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_mx_cache_is_bounded() {
    let uncached = DisposableDomains::builder()
        .domains(Domains::new(LIST))
        .mx_cache(DEFAULT_MX_CACHE_TTL, 0)
        .mx_resolver(CountingResolver::new(&[]).0)
        .build()
        .unwrap();
    assert!(!uncached.is_disposable_with_mx("a@front.example").await.unwrap());
    assert!(!uncached.is_disposable_with_mx("a@front.example").await.unwrap());

    let (resolver, calls) = CountingResolver::new(&[]);
    let one_slot = DisposableDomains::builder()
        .domains(Domains::new(LIST))
        .mx_cache(Duration::from_secs(60), 1)
        .mx_resolver(resolver)
        .build()
        .unwrap();
    for domain in ["a.example", "b.example", "a.example"] {
        assert!(
            !one_slot
                .is_disposable_with_mx(&format!("user@{domain}"))
                .await
                .unwrap()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

/// A directory that removes itself, with a storage path inside it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "laravel-rust-disposable-domains-tests-{}-{name}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    fn storage(&self) -> PathBuf {
        self.0.join("storage/disposable_domains.json")
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_list(path: &Path, domains: &[&str], modified: Option<SystemTime>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, Domains::new(domains.iter().copied()).to_json()).unwrap();
    if let Some(modified) = modified {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }
}

fn builder_at(path: &Path) -> laravel_rust_disposable_domains_core::Builder {
    DisposableDomains::builder().without_mx().storage(path)
}

fn past() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)
}

fn future() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000)
}

#[test]
fn loads_the_storage_file_else_the_bundled_list() {
    let scratch = Scratch::new("load");
    let storage = scratch.storage();

    let from_bundled = builder_at(&storage).build().unwrap();
    assert_eq!(from_bundled.list_source(), ListSource::Bundled);
    assert_eq!(from_bundled.len(), bundled::COUNT);
    assert_eq!(from_bundled.updated_at(), Some(bundled::UPDATED_AT));
    assert_eq!(from_bundled.storage_path(), Some(storage.as_path()));

    write_list(&storage, &["custom.example"], None);
    let from_storage = builder_at(&storage).build().unwrap();
    assert_eq!(from_storage.list_source(), ListSource::Storage(storage.clone()));
    assert_eq!(from_storage.domains(), Domains::new(["custom.example"]));
    assert!(from_storage.is_disposable("example@custom.example"));
    assert!(!from_storage.is_disposable("example@yopmail.com"));
    assert!(from_storage.updated_at().unwrap() > bundled::UPDATED_AT);
}

#[test]
fn the_newer_of_the_storage_file_and_the_bundled_list_wins() {
    let scratch = Scratch::new("newer");
    let storage = scratch.storage();

    write_list(&storage, &["stale.example"], Some(past()));
    let stale = builder_at(&storage).build().unwrap();
    assert_eq!(stale.list_source(), ListSource::Bundled);
    assert!(!stale.is_disposable("example@stale.example"));

    write_list(&storage, &["fresh.example"], Some(future()));
    let fresh = builder_at(&storage).build().unwrap();
    assert_eq!(fresh.list_source(), ListSource::Storage(storage.clone()));
    assert!(fresh.is_disposable("example@fresh.example"));
}

#[test]
fn an_unusable_storage_file_falls_back_to_the_bundled_list() {
    let scratch = Scratch::new("corrupt");
    let storage = scratch.storage();
    std::fs::create_dir_all(storage.parent().unwrap()).unwrap();
    std::fs::write(&storage, "{corrupt json").unwrap();
    let disposable = builder_at(&storage).build().unwrap();
    assert_eq!(disposable.list_source(), ListSource::Bundled);

    std::fs::write(&storage, "[]").unwrap();
    let empty = builder_at(&storage).build().unwrap();
    assert_eq!(empty.list_source(), ListSource::Bundled);
    assert!(!empty.refresh().unwrap());
    assert_eq!(empty.list_source(), ListSource::Bundled);
}

#[test]
fn saves_flushes_reloads_and_refreshes() {
    let scratch = Scratch::new("storage");
    let storage = scratch.storage();
    let disposable = builder_at(&storage).build().unwrap();

    disposable
        .save(ListSnapshot::new(
            Domains::new(["b.example", "a.example"]),
            Some(NEWER + 10),
            ListSource::Custom,
        ))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&storage).unwrap(),
        r#"["a.example","b.example"]"#
    );
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert!(disposable.is_disposable("example@A.Example"));
    assert_eq!(disposable.updated_at(), Some(NEWER + 10));

    // `save` is explicit: a list older than the one in effect is stored and takes over too.
    disposable
        .save(ListSnapshot::new(
            Domains::new(["old.example"]),
            Some(NEWER),
            ListSource::Custom,
        ))
        .unwrap();
    assert!(disposable.is_disposable("example@old.example"));
    assert!(!disposable.is_disposable("example@a.example"));
    assert_eq!(disposable.updated_at(), Some(NEWER));
    assert_eq!(std::fs::read_to_string(&storage).unwrap(), r#"["old.example"]"#);

    // The service does not notice a file that did not change.
    assert!(!disposable.refresh().unwrap());
    // It takes over a file someone else made newer.
    write_list(&storage, &["edited.example"], Some(future()));
    assert!(disposable.refresh().unwrap());
    assert!(disposable.is_disposable("example@edited.example"));
    assert!(!disposable.refresh().unwrap());

    // Flushing removes the file and leaves the list; reload goes back to the bundled list.
    disposable.flush_storage().unwrap();
    disposable.flush_storage().unwrap();
    assert!(!storage.exists());
    assert!(disposable.is_disposable("example@edited.example"));
    assert!(!disposable.refresh().unwrap());
    assert_eq!(disposable.reload().unwrap(), ListSource::Bundled);
    assert!(!disposable.is_disposable("example@edited.example"));
    assert!(disposable.is_disposable("example@yopmail.com"));

    let unconfigured = service(&LIST);
    assert_eq!(unconfigured.storage_path(), None);
    assert!(matches!(
        unconfigured.flush_storage(),
        Err(StorageError::NotConfigured)
    ));
    assert!(matches!(
        unconfigured.save(ListSnapshot::new(
            Domains::new(["a.example"]),
            Some(1),
            ListSource::Custom
        )),
        Err(StorageError::NotConfigured)
    ));
}

#[test]
fn reload_loads_the_storage_file_whatever_the_dates() {
    let scratch = Scratch::new("reload");
    let storage = scratch.storage();
    write_list(&storage, &["explicit.example"], Some(past()));
    let disposable = builder_at(&storage).build().unwrap();
    assert_eq!(disposable.list_source(), ListSource::Bundled);

    assert_eq!(disposable.reload().unwrap(), ListSource::Storage(storage.clone()));
    assert!(disposable.is_disposable("example@explicit.example"));

    std::fs::write(&storage, "not json").unwrap();
    assert!(matches!(disposable.reload(), Err(StorageError::Invalid { .. })));
    assert!(disposable.is_disposable("example@explicit.example"));
}

/// A dated list, as the Laravel adapter gets it from the cache.
fn list(domains: &[&str], updated_at: i64) -> ListSnapshot {
    ListSnapshot::new(
        Domains::new(domains.iter().copied()),
        Some(updated_at),
        ListSource::Cache,
    )
}

#[test]
fn adopt_takes_only_a_list_that_is_newer() {
    let disposable = service(&LIST);
    let start = ListSnapshot::new(Domains::new(LIST), None, ListSource::Custom);
    assert_eq!(disposable.snapshot(), start);

    // A list without a date never replaces a loaded list.
    let undated = ListSnapshot::new(Domains::new(["undated.example"]), None, ListSource::Cache);
    assert!(!disposable.adopt(undated).unwrap());
    assert_eq!(disposable.snapshot(), start);
    // A date is newer than no date.
    assert!(disposable.adopt(list(&["first.example"], NEWER)).unwrap());
    assert_eq!(disposable.snapshot(), list(&["first.example"], NEWER));
    // An older list, and one with the same date, leave the list in effect alone.
    assert!(!disposable.adopt(list(&["older.example"], NEWER - 1)).unwrap());
    assert!(!disposable.adopt(list(&["same.example"], NEWER)).unwrap());
    assert!(disposable.is_disposable("example@first.example"));
    // A newer list takes over.
    assert!(disposable.adopt(list(&["second.example"], NEWER + 1)).unwrap());
    assert!(!disposable.is_disposable("example@first.example"));
    assert!(disposable.is_disposable("example@second.example"));
}

#[test]
fn the_minimum_size_holds_for_every_list_but_the_one_the_builder_starts_with() {
    let scratch = Scratch::new("minimum-size");
    let storage = scratch.storage();
    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .min_domains(2)
        .domains(Domains::new(["only.example"]))
        .build()
        .unwrap();
    let too_small = list(&["only.example"], NEWER);
    assert_eq!(
        disposable.adopt(too_small.clone()),
        Err(ListError::TooFew { count: 1, min: 2 })
    );
    let empty = ListSnapshot::new(Domains::default(), Some(NEWER), ListSource::Cache);
    assert_eq!(
        disposable.replace(empty.clone()),
        Err(ListError::TooFew { count: 0, min: 2 })
    );
    assert!(matches!(
        disposable.save(empty),
        Err(StorageError::TooFew {
            path,
            count: 0,
            min: 2
        }) if path == storage
    ));
    assert!(!storage.exists());
    assert_eq!(disposable.snapshot().domains(), &Domains::new(["only.example"]));

    // The default minimum is one domain, so an empty list is refused there too.
    let refused = ListSnapshot::new(Domains::default(), None, ListSource::Custom);
    assert_eq!(
        service(&LIST).replace(refused),
        Err(ListError::TooFew { count: 0, min: 1 })
    );

    // A storage file with too few domains is not loaded, from the start, by the tick, or by
    // `reload`.
    write_list(&storage, &["only.example"], None);
    let fallen_back = builder_at(&storage).min_domains(2).build().unwrap();
    assert_eq!(fallen_back.list_source(), ListSource::Bundled);
    assert!(matches!(
        fallen_back.reload(),
        Err(StorageError::TooFew { count: 1, min: 2, .. })
    ));
    assert_eq!(fallen_back.list_source(), ListSource::Bundled);
    // The file changes, and still holds too few domains: the tick refuses it too.
    write_list(&storage, &["only.example"], Some(past()));
    assert!(matches!(
        fallen_back.refresh(),
        Err(StorageError::TooFew { count: 1, min: 2, .. })
    ));
    assert_eq!(fallen_back.list_source(), ListSource::Bundled);
}

#[test]
fn a_list_dated_far_ahead_of_the_clock_is_refused_unless_it_is_loaded_explicitly() {
    let scratch = Scratch::new("clock");
    let storage = scratch.storage();
    let edge = NOW + MAX_CLOCK_SKEW;
    write_list(
        &storage,
        &["edge.example"],
        Some(SystemTime::UNIX_EPOCH + Duration::from_millis(edge as u64)),
    );
    // Exactly a day ahead is still possible.
    let disposable = builder_at(&storage).clock(|| NOW).build().unwrap();
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));

    // Further ahead, the clock of the server that wrote the list is wrong: the list is not used.
    let ahead = edge + 1;
    let further = SystemTime::UNIX_EPOCH + Duration::from_millis((ahead + 1000) as u64);
    write_list(&storage, &["changed.example"], Some(further));
    assert!(matches!(
        disposable.refresh(),
        Err(StorageError::DatedAhead { updated_at, .. }) if updated_at == ahead + 1000
    ));
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert!(!disposable.is_disposable("example@changed.example"));
    assert_eq!(
        disposable.adopt(list(&["ahead.example"], ahead)),
        Err(ListError::DatedAhead { updated_at: ahead })
    );
    let ahead_of_a_wrong_clock = builder_at(&storage).clock(|| NOW).build().unwrap();
    assert_eq!(ahead_of_a_wrong_clock.list_source(), ListSource::Bundled);

    // `reload` takes the file whatever its age, but not a date that far ahead: the list in
    // effect stays.
    assert!(matches!(
        disposable.reload(),
        Err(StorageError::DatedAhead { updated_at, .. }) if updated_at == ahead + 1000
    ));
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert!(!disposable.is_disposable("example@changed.example"));

    // `save` and `replace` are the caller's decision: they take the list whatever its date.
    disposable.save(list(&["saved.example"], ahead)).unwrap();
    assert!(disposable.is_disposable("example@saved.example"));
    disposable.replace(list(&["replaced.example"], ahead)).unwrap();

    // Without a clock, no date is checked, at the start or on a reload.
    let no_clock = builder_at(&storage).build().unwrap();
    assert_eq!(no_clock.list_source(), ListSource::Storage(storage.clone()));
    assert!(no_clock.is_disposable("example@saved.example"));
    assert_eq!(no_clock.reload().unwrap(), ListSource::Storage(storage.clone()));
}

#[test]
fn the_tick_leaves_a_list_set_in_code_without_a_date_alone() {
    let scratch = Scratch::new("set-in-code");
    let storage = scratch.storage();
    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .domains(Domains::new(LIST))
        .build()
        .unwrap();
    write_list(&storage, &["stored.example"], Some(future()));
    assert!(!disposable.refresh().unwrap());
    assert!(disposable.is_disposable("example@yopmail.com"));
    assert!(!disposable.is_disposable("example@stored.example"));

    // With a date, the list can be replaced by a newer one.
    disposable.replace(list(&LIST, NEWER)).unwrap();
    assert!(disposable.refresh().unwrap());
    assert!(disposable.is_disposable("example@stored.example"));
}

#[tokio::test]
async fn an_update_whose_list_does_not_fit_the_size_limit_is_refused() {
    let scratch = Scratch::new("too-large");
    let storage = scratch.storage();
    // Each source fits the limit; the merged list, stored as JSON, does not.
    std::fs::write(scratch.file("a.json"), r#"["aaaa.example"]"#).unwrap();
    std::fs::write(scratch.file("b.json"), r#"["bbbb.example"]"#).unwrap();
    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .fetch_limits(28, Duration::from_secs(1))
        .build()
        .unwrap();
    let files = sources(&[
        &scratch.file("a.json").display().to_string(),
        &scratch.file("b.json").display().to_string(),
    ]);

    let error = disposable
        .update(&StaticFetcher::new("[]"), &files, NEWER)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the sources hold a list larger than the 28-byte limit"
    );
    assert!(matches!(error, UpdateError::TooLarge { limit: 28 }));
    assert!(!storage.exists());
    assert_eq!(disposable.list_source(), ListSource::Bundled);
}

#[tokio::test]
async fn a_fetcher_that_ignores_the_size_limit_is_stopped() {
    struct Unlimited;
    impl Fetcher for Unlimited {
        fn fetch(&self, _request: FetchRequest<'_>) -> FetchFuture<'_> {
            Box::pin(async { Ok(br#"["one.example","two.example"]"#.to_vec()) })
        }
    }
    let disposable = DisposableDomains::builder()
        .without_mx()
        .fetch_limits(20, Duration::from_secs(1))
        .build()
        .unwrap();
    let url = Source::parse("https://example.com/list.json").unwrap();

    let error = disposable
        .fetch_sources(&Unlimited, std::slice::from_ref(&url))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            UpdateError::Fetch(FetchError::TooLarge { url, limit: 20 }) if url == "https://example.com/list.json"
        ),
        "{error}"
    );
}

#[tokio::test]
async fn a_file_source_must_be_a_regular_file() {
    let scratch = Scratch::new("directory-source");
    let directory = Source::parse(&scratch.0.display().to_string()).unwrap();
    let disposable = service(&LIST);

    let error = disposable
        .fetch_sources(&StaticFetcher::new("[]"), &[directory])
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            UpdateError::Read { path, source }
                if *path == scratch.0 && source.kind() == std::io::ErrorKind::InvalidInput
        ),
        "{error}"
    );
}

#[tokio::test]
async fn errors_name_a_source_without_its_query() {
    struct Refusing;
    impl Fetcher for Refusing {
        fn fetch(&self, _request: FetchRequest<'_>) -> FetchFuture<'_> {
            Box::pin(async {
                Err(FetchError::Status {
                    url: "https://elsewhere.example/".to_owned(),
                    status: 404,
                })
            })
        }
    }
    let disposable = service(&LIST);
    let url = Source::parse("https://example.com/list.json?token=secret-token").unwrap();

    let error = disposable
        .update(&Refusing, std::slice::from_ref(&url), NEWER)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the server answered 404 for `https://example.com/list.json`"
    );
    assert!(!format!("{error:?}").contains("secret-token"), "{error:?}");
}

#[test]
fn a_long_spelling_of_a_listed_domain_is_disposable_up_to_the_input_limit() {
    let disposable = service(&LIST);
    // IDNA drops soft hyphens: 2,000 of them (4,000 bytes) do not change the domain.
    let within = format!("user@yopmail\u{ad}.com{}", "\u{ad}".repeat(2000));
    assert!(disposable.is_disposable(&within));
    // Over 4 KiB the domain is not a name: it is not disposable here, and the Laravel rule
    // rejects the address.
    let beyond = format!("user@yopmail\u{ad}.com{}", "\u{ad}".repeat(3000));
    assert!(!disposable.is_disposable(&beyond));
}

fn sources(names: &[&str]) -> Vec<Source> {
    names.iter().map(|name| Source::parse(name).unwrap()).collect()
}

#[tokio::test]
async fn an_update_fetches_mergers_and_stores() {
    let scratch = Scratch::new("update");
    std::fs::write(scratch.file("a.json"), r#"["alpha.example","beta.example"]"#).unwrap();
    std::fs::write(scratch.file("b.json"), r#"["BETA.example","gamma.example"]"#).unwrap();
    let storage = scratch.storage();
    let disposable = builder_at(&storage).build().unwrap();
    let urls = sources(&["https://one.example/list.json", "https://two.example/list.json"]);

    let fetched = disposable
        .fetch_sources(
            &StaticFetcher::new(r#"["one.example","two.example","*.skipped.example"]"#),
            &urls,
        )
        .await
        .unwrap();
    assert_eq!(fetched.domains(), &Domains::new(["one.example", "two.example"]));
    assert_eq!(fetched.skipped(), 2);
    assert_eq!(fetched.per_source().len(), 2);
    assert_eq!(disposable.list_source(), ListSource::Bundled);

    let report = disposable.commit_update(&fetched, 50).unwrap();
    assert_eq!(report.domains(), 2);
    assert_eq!(report.updated_at(), 50);
    assert_eq!(report.skipped(), 2);
    assert_eq!(report.stored(), Some(storage.as_path()));
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert_eq!(disposable.updated_at(), Some(50));
    assert_eq!(
        std::fs::read_to_string(&storage).unwrap(),
        r#"["one.example","two.example"]"#
    );

    let files = sources(&[
        &scratch.file("a.json").display().to_string(),
        &scratch.file("b.json").display().to_string(),
    ]);
    let report = disposable
        .update(&StaticFetcher::new("[]"), &files, 60)
        .await
        .unwrap();
    assert_eq!(report.domains(), 3);
    assert_eq!(
        report
            .per_source()
            .iter()
            .map(|(_, count)| *count)
            .collect::<Vec<_>>(),
        [2, 2]
    );
    assert!(disposable.is_disposable("example@gamma.example"));
    assert!(!disposable.is_disposable("example@one.example"));
    assert!(!disposable.refresh().unwrap());

    // The default source is PHP's.
    assert_eq!(
        DEFAULT_SOURCE,
        "https://cdn.jsdelivr.net/gh/disposable/disposable-email-domains@master/domains.json"
    );
    assert!(Source::parse(DEFAULT_SOURCE).unwrap().is_https());
}

#[tokio::test]
async fn a_failed_update_leaves_the_stored_list_untouched() {
    struct Refusing;
    impl Fetcher for Refusing {
        fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_> {
            let url = request.source().as_str().to_owned();
            Box::pin(async move { Err(FetchError::Status { url, status: 404 }) })
        }
    }

    let scratch = Scratch::new("failed-update");
    let storage = scratch.storage();
    let good = scratch.file("good.json");
    std::fs::write(&good, r#"["good.example"]"#).unwrap();
    write_list(&storage, &["stored.example"], None);
    let disposable = builder_at(&storage).build().unwrap();
    let url = Source::parse("https://example.com/list.json").unwrap();
    let good = Source::parse(&good.display().to_string()).unwrap();

    let refused = disposable
        .update(&Refusing, std::slice::from_ref(&url), 70)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &refused,
            UpdateError::Fetch(FetchError::Status { status: 404, .. })
        ),
        "{refused}"
    );
    assert!(refused.to_string().contains("404"));

    let second_source_fails = disposable
        .update(&Refusing, &[good.clone(), url.clone()], 70)
        .await;
    assert!(matches!(second_source_fails, Err(UpdateError::Fetch(_))));

    for (body, expected) in [
        ("not json", "is not valid JSON"),
        (r#"{"a":1}"#, "must be a JSON array"),
        (r#"["a.example", 5]"#, "element 1 of the list is not a string"),
        ("[]", "holds no domain name"),
    ] {
        let error = disposable
            .update(&StaticFetcher::new(body), std::slice::from_ref(&url), 70)
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::Parse { .. }), "{error}");
        assert!(error.to_string().contains(expected), "{error}");
    }

    assert!(matches!(
        disposable.update(&StaticFetcher::new("[]"), &[], 70).await,
        Err(UpdateError::NoSources)
    ));
    let missing = Source::parse(&scratch.file("missing.json").display().to_string()).unwrap();
    assert!(matches!(
        disposable
            .fetch_sources(&StaticFetcher::new("[]"), &[missing])
            .await,
        Err(UpdateError::Read { .. })
    ));

    assert_eq!(
        std::fs::read_to_string(&storage).unwrap(),
        r#"["stored.example"]"#
    );
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert!(disposable.is_disposable("example@stored.example"));
    assert!(!disposable.is_disposable("example@new.example"));
}

#[tokio::test]
async fn the_minimum_size_guards_the_list_and_a_missing_storage_path_keeps_the_update_in_memory() {
    let scratch = Scratch::new("minimum");
    let storage = scratch.storage();
    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .min_domains(2)
        .build()
        .unwrap();
    let url = Source::parse("https://example.com/list.json").unwrap();

    let fetched = disposable
        .fetch_sources(
            &StaticFetcher::new(r#"["only.example"]"#),
            std::slice::from_ref(&url),
        )
        .await
        .unwrap();
    assert!(matches!(
        disposable.commit_update(&fetched, 80),
        Err(UpdateError::TooFew { count: 1, min: 2 })
    ));
    assert!(!storage.exists());

    let in_memory = service(&LIST);
    let report = in_memory
        .update(
            &StaticFetcher::new(r#"["one.example","two.example"]"#),
            std::slice::from_ref(&url),
            90,
        )
        .await
        .unwrap();
    assert_eq!(report.stored(), None);
    assert_eq!(in_memory.list_source(), ListSource::Custom);
    assert_eq!(in_memory.len(), 2);
}

#[test]
fn the_builder_rejects_impossible_settings_and_clones_share_the_service() {
    assert!(matches!(
        DisposableDomains::builder()
            .fetch_limits(10, Duration::ZERO)
            .build(),
        Err(BuildError::InvalidTimeout)
    ));
    assert!(matches!(
        DisposableDomains::builder()
            .fetch_limits(0, Duration::from_secs(1))
            .build(),
        Err(BuildError::InvalidSizeLimit)
    ));
    assert!(matches!(
        DisposableDomains::builder().mx_cache(Duration::ZERO, 1).build(),
        Err(BuildError::InvalidMxCacheTtl)
    ));

    let scratch = Scratch::new("clone");
    let storage = scratch.storage();
    let original = builder_at(&storage).build().unwrap();
    let clone = original.clone();
    original
        .replace(ListSnapshot::new(
            Domains::new(["shared.example"]),
            None,
            ListSource::Custom,
        ))
        .unwrap();
    assert!(clone.is_disposable("example@shared.example"));
    assert_eq!(clone.len(), 1);
    assert!(format!("{original:?}").contains("Custom"));

    let custom = DisposableDomains::builder()
        .without_mx()
        .domains(Domains::default())
        .build()
        .unwrap();
    assert!(custom.is_empty());
    assert_eq!(custom.list_source(), ListSource::Custom);
    assert_eq!(custom.domains().to_json(), "[]");
    assert_eq!(DisposableDomains::bundled().len(), bundled::COUNT);
}

/// PHP takes the part after the first `@` and only lowercases it, so each of these passes there.
#[test]
fn quoted_local_parts_and_other_spellings_of_a_listed_domain_are_disposable() {
    let mut list = LIST.to_vec();
    list.push("account.xn--yaho-sqa.com");
    let disposable = service(&list);
    for email in [
        "\"a@b\"@yopmail.com",
        "\"@\"@yopmail.com",
        "a@b@yopmail.com",
        "user@ｙｏｐｍａｉｌ.com",
        "user@ＹＯＰＭＡＩＬ．ＣＯＭ",
        "user@ＹＯＰＭＡＩＬ．ＣＯＭ。",
        "user@account.yahóo.com",
        "user@ACCOUNT.YAHÓO.COM",
    ] {
        assert!(disposable.is_disposable(email), "{email}");
    }
    assert!(DisposableDomains::bundled().is_disposable("\"a@b\"@yopmail.com"));
    assert!(DisposableDomains::bundled().is_disposable("user@ｙｏｐｍａｉｌ．ｃｏｍ"));
    // The spelling of a domain that is not listed changes nothing.
    assert!(!disposable.is_disposable("\"a@b\"@gmail.com"));
    assert!(!disposable.is_disposable("user@gｍａｉｌ.com"));
}

/// ASCII digits, letters, dots and hyphens as their full-width forms, as in the fuzz target.
fn full_width(domain: &str) -> String {
    domain
        .chars()
        .map(|character| match character {
            digit @ '0'..='9' => char::from_u32(0xFF10 + digit as u32 - '0' as u32),
            letter @ 'A'..='Z' => char::from_u32(0xFF21 + letter as u32 - 'A' as u32),
            letter @ 'a'..='z' => char::from_u32(0xFF41 + letter as u32 - 'a' as u32),
            '.' => Some('．'),
            '-' => Some('－'),
            other => Some(other),
        })
        .map(|character| character.unwrap_or('.'))
        .collect()
}

/// A fixed generator, so the sample is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x0123_4567_89AB_CDEF);
        let mut bits = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        bits ^ (bits >> 31)
    }
}

/// The two bypasses of the PHP package, over a sample of the whole bundled list: the local part
/// is quoted with an `@` in it, and the domain is spelled in upper case, full width, or with a
/// final root dot. The `bypass` fuzz target runs the same check on any input.
#[test]
fn every_spelling_of_a_sample_of_the_bundled_list_is_disposable() {
    let disposable = DisposableDomains::bundled();
    let mut names: Vec<String> = disposable.domains().iter().map(str::to_owned).collect();
    names.sort_unstable();
    let step = (names.len() / 2000).max(1);
    let mut rng = Rng(0x5EED_5EED_5EED_5EED);
    let mut checked = 0;
    for name in names.into_iter().step_by(step) {
        let spellings = [
            name.clone(),
            name.to_ascii_uppercase(),
            full_width(&name),
            format!("{name}."),
            format!("{}.", full_width(&name)),
        ];
        for domain in spellings {
            let local = match rng.next() % 3 {
                0 => "user".to_owned(),
                1 => "\"a@b\"".to_owned(),
                _ => "\"@\"".to_owned(),
            };
            assert!(
                disposable.is_disposable(&format!("{local}@{domain}")),
                "{local}@{domain}"
            );
            assert!(
                !disposable.is_disposable(&format!("{local}@{domain}.invalid")),
                "{local}@{domain}.invalid"
            );
            checked += 1;
        }
    }
    assert!(checked >= 10_000, "{checked}");
}

#[test]
fn no_list_is_ever_empty_however_the_service_is_built() {
    // The quick start has the builder's limits: an empty list cannot switch its matching off.
    let quick_start = DisposableDomains::bundled();
    let empty = ListSnapshot::new(Domains::default(), None, ListSource::Custom);
    assert_eq!(
        quick_start.replace(empty.clone()),
        Err(ListError::TooFew { count: 0, min: 1 })
    );
    assert_eq!(
        quick_start.adopt(ListSnapshot::new(
            Domains::default(),
            Some(i64::MAX),
            ListSource::Cache
        )),
        Err(ListError::TooFew { count: 0, min: 1 })
    );
    assert!(quick_start.is_disposable("example@yopmail.com"));

    // A minimum of zero counts as one, and every way in is guarded.
    let disposable = DisposableDomains::builder()
        .without_mx()
        .domains(Domains::new(LIST))
        .min_domains(0)
        .build()
        .unwrap();
    assert_eq!(
        disposable.replace(empty.clone()),
        Err(ListError::TooFew { count: 0, min: 1 })
    );
    assert_eq!(
        disposable.check_list(&Domains::default()),
        Err(ListError::TooFew { count: 0, min: 1 })
    );
    assert!(disposable.check_list(&Domains::new(LIST)).is_ok());

    // A list with more names than the service reads is refused too, and so is one too large to
    // store, before anything is serialised.
    let small = DisposableDomains::builder()
        .without_mx()
        .fetch_limits(100, Duration::from_secs(1))
        .build()
        .unwrap();
    assert_eq!(
        small.check_list(&Domains::new((0..10).map(|i| format!("name{i:02}.example")))),
        Err(ListError::TooLarge { limit: 100 })
    );
    assert!(small.check_list(&Domains::new(["a.example"])).is_ok());
}

#[tokio::test]
async fn a_merge_with_more_names_than_the_service_reads_is_refused() {
    let scratch = Scratch::new("too-many");
    let storage = scratch.storage();
    // Each source fits the byte limit on its own; together they hold more names than are read.
    for (name, from) in [("a.json", 0), ("b.json", 600_000)] {
        let path = scratch.file(name);
        let mut text = String::from("[");
        for i in from..from + 600_000 {
            if i > from {
                text.push(',');
            }
            text.push_str(&format!("\"n{i}.x\""));
        }
        text.push(']');
        std::fs::write(path, text).unwrap();
    }
    let files = sources(&[
        &scratch.file("a.json").display().to_string(),
        &scratch.file("b.json").display().to_string(),
    ]);
    let disposable = builder_at(&storage).build().unwrap();

    let error = disposable
        .update(&StaticFetcher::new("[]"), &files, NEWER)
        .await
        .unwrap_err();
    assert!(
        matches!(error, UpdateError::TooMany { limit: 1_000_000 }),
        "{error}"
    );
    assert!(!storage.exists());
    assert_eq!(disposable.list_source(), ListSource::Bundled);
}

#[tokio::test]
async fn a_stored_list_keeps_its_date_on_disk() {
    let scratch = Scratch::new("date-on-disk");
    let storage = scratch.storage();
    let disposable = builder_at(&storage).build().unwrap();
    let url = Source::parse("https://example.com/list.json").unwrap();
    let fetched = disposable
        .fetch_sources(
            &StaticFetcher::new(r#"["fresh.example"]"#),
            std::slice::from_ref(&url),
        )
        .await
        .unwrap();
    let date = bundled::UPDATED_AT + 3_600_000;
    disposable.commit_update(&fetched, date).unwrap();

    // A process that starts later, or looks at the file, dates the list as the update did.
    let later = builder_at(&storage).build().unwrap();
    assert_eq!(later.list_source(), ListSource::Storage(storage.clone()));
    assert_eq!(later.updated_at(), Some(date));
    assert!(!later.refresh().unwrap());
}

#[tokio::test]
async fn an_answer_with_more_exchangers_than_a_domain_needs_is_not_remembered() {
    let names: Vec<String> = (0..101).map(|i| format!("mx{i}.example")).collect();
    let (resolver, calls) = CountingResolver::owned(names.clone());
    let disposable = resolver.build(&LIST);
    for _ in 0..2 {
        assert!(!disposable.is_disposable_with_mx("a@front.example").await.unwrap());
    }
    // Checked both times, remembered neither.
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let (resolver, calls) = CountingResolver::owned(names[..100].to_vec());
    let disposable = resolver.build(&LIST);
    for _ in 0..2 {
        assert!(!disposable.is_disposable_with_mx("b@front.example").await.unwrap());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
