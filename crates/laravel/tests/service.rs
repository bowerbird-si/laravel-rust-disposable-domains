//! The service: what it loads at start, and what it picks up while the application runs.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;
use std::time::Duration;

use common::Scratch;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_disposable_domains::testing::StaticMxResolver;
use laravel_rust_disposable_domains::{
    DEFAULT_SOURCE, DisposableDomains, DisposableDomainsConfig, DisposableDomainsServiceProvider, Domains,
    ListSnapshot, ListSource, MAX_CLOCK_SKEW, SourceError, cache_key, flush_cache, flush_storage, publish,
    refresh, reload,
};
use serde_json::json;

fn application(scratch: &Scratch) -> laravel::Application {
    common::configure(scratch, DisposableDomainsServiceProvider::new()).create()
}

async fn service(app: &laravel::Application) -> laravel::container::Inject<DisposableDomains> {
    app.resolve::<DisposableDomains>().await
}

async fn cached(key: &str) -> Option<serde_json::Value> {
    laravel::cache::get(key).await.unwrap()
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const KEY: &str = "disposable_email:domains";
const STAMP: &str = "disposable_email:domains:stamp";

#[laravel::test]
async fn starts_with_the_bundled_list_and_phps_settings() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    let config = app.config().section::<DisposableDomainsConfig>();

    assert_eq!(
        DisposableDomainsConfig::from_env(&laravel::config::Env::default()).sources,
        [DEFAULT_SOURCE]
    );
    assert!(config.cache_enabled && !config.include_subdomains);
    let domains = service(&app).await;
    assert_eq!(domains.list_source(), ListSource::Bundled);
    assert_eq!(domains.storage_path(), Some(scratch.storage().as_path()));
    assert!(domains.is_disposable("someone@yopmail.com"));
    assert!(!domains.is_disposable("someone@gmail.com"));
}

#[laravel::test]
async fn without_a_storage_setting_the_list_lives_under_the_storage_path() {
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DISPOSABLE_EMAIL_RELOAD_INTERVAL", "0".to_owned())])
        .with_providers(|providers| {
            providers.add(DisposableDomainsServiceProvider::new());
        })
        .create();
    let domains = service(&app).await;

    let expected =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("storage/framework/disposable_domains.json");
    assert_eq!(domains.storage_path(), Some(expected.as_path()));
}

#[laravel::test]
async fn reads_the_whitelist_the_blacklist_and_subdomains_from_the_environment() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([
            ("DISPOSABLE_EMAIL_WHITELIST", "yopmail.com".to_owned()),
            ("DISPOSABLE_EMAIL_BLACKLIST", "throwaway.example".to_owned()),
            ("DISPOSABLE_EMAIL_INCLUDE_SUBDOMAINS", "true".to_owned()),
        ])
        .create();
    let domains = service(&app).await;

    assert!(domains.include_subdomains());
    assert!(!domains.is_disposable("someone@yopmail.com"));
    assert!(domains.is_disposable("someone@subdomain.mailinator.com"));
    assert!(domains.is_disposable("someone@throwaway.example"));
}

#[laravel::test]
async fn a_list_set_in_code_replaces_every_other_source() {
    let scratch = Scratch::new();
    let app = common::configure(
        &scratch,
        DisposableDomainsServiceProvider::new().domains(Domains::new(["custom.example"])),
    )
    .create();
    let domains = service(&app).await;

    assert_eq!(domains.list_source(), ListSource::Custom);
    assert_eq!(domains.storage_path(), Some(scratch.storage().as_path()));
    assert!(!domains.is_disposable("someone@yopmail.com"));
    assert!(domains.is_disposable("someone@custom.example"));
}

#[laravel::test]
async fn a_start_list_and_a_resolver_given_to_the_provider_both_apply() {
    let scratch = Scratch::new();
    let resolver = StaticMxResolver::new().with("front.example", ["mx.custom.example"]);
    let list = Domains::new(["custom.example", "mx.custom.example"]);
    let app = common::configure(
        &scratch,
        DisposableDomainsServiceProvider::new()
            .domains(list)
            .mx_resolver(resolver),
    )
    .create();
    let domains = service(&app).await;

    assert_eq!(domains.list_source(), ListSource::Custom);
    assert!(domains.is_disposable("someone@custom.example"));
    assert!(
        domains
            .is_disposable_with_mx("someone@front.example")
            .await
            .unwrap()
    );
}

#[laravel::test]
async fn a_list_set_in_code_without_a_date_is_left_alone_by_the_reload() {
    let scratch = Scratch::new();
    let app = common::configure(
        &scratch,
        DisposableDomainsServiceProvider::new().domains(Domains::new(["custom.example"])),
    )
    .create();
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        let published = 4_000_000_000_000_i64;
        cached_list(published, &["published.example"]).await;
        fs::write(scratch.storage(), r#"["stored.example"]"#).unwrap();
        set_modified(&scratch.storage(), published);

        // Nothing to compare a list without a date with: neither takes over, and the cache is
        // not written over from a list set in code.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Custom);
        assert!(domains.is_disposable("someone@custom.example"));
        assert!(!domains.is_disposable("someone@published.example"));
        assert_eq!(
            cached(KEY).await.unwrap()["domains"],
            json!(["published.example"])
        );
    })
    .await;
}

#[laravel::test]
async fn settings_the_package_cannot_work_with_stop_the_application() {
    let scratch = Scratch::new();
    let error = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([(
            "DISPOSABLE_EMAIL_SOURCES",
            "http://lists.example.com/domains.json".to_owned(),
        )])
        .create()
        .boot()
        .await
        .expect_err("an insecure source must stop the application")
        .to_string();
    assert!(error.contains("https"), "{error}");

    let error = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_FETCH_TIMEOUT", "0".to_owned())])
        .create()
        .boot()
        .await
        .expect_err("a zero timeout must stop the application")
        .to_string();
    assert!(error.contains("DISPOSABLE_EMAIL_FETCH_TIMEOUT"), "{error}");
}

/// Puts a cached list and its stamp in the cache, as another process published them. The date is
/// in milliseconds since the Unix epoch.
async fn cached_list(updated_at: i64, domains: &[&str]) {
    laravel::cache::put(KEY, json!({ "updated_at": updated_at, "domains": domains }), DAY)
        .await
        .unwrap();
    stamp(updated_at, domains.len()).await;
}

async fn stamp(updated_at: i64, count: usize) {
    laravel::cache::put(STAMP, json!({ "updated_at": updated_at, "count": count }), DAY)
        .await
        .unwrap();
}

#[laravel::test]
async fn a_newer_list_in_the_cache_is_used_from_the_start() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        // Another process published a list a minute after the bundled one.
        cached_list(
            laravel_rust_disposable_domains::bundled::UPDATED_AT + 60_000,
            &["cached.example"],
        )
        .await;

        let domains = service(&app).await;
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@cached.example"));
        assert!(!domains.is_disposable("someone@yopmail.com"));
    })
    .await;
}

#[laravel::test]
async fn an_older_cached_list_loses_and_a_value_that_is_no_list_is_forgotten() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        cached_list(
            laravel_rust_disposable_domains::bundled::UPDATED_AT - 60_000,
            &["old.example"],
        )
        .await;
        let domains = service(&app).await;
        assert_eq!(domains.list_source(), ListSource::Bundled);
    })
    .await;

    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        laravel::cache::put(KEY, "not-a-list", DAY).await.unwrap();
        let domains = service(&app).await;
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert_eq!(cached(KEY).await, None);
    })
    .await;
}

#[laravel::test]
async fn a_cached_list_the_service_cannot_trust_is_refused() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_MIN_DOMAINS", "2".to_owned())])
        .create();
    app.scope(|| async {
        let now = laravel::now().timestamp().as_millisecond();
        // The clock of the server that published it is wrong: more than a day ahead.
        let ahead = ["ahead.example", "more.example"];
        cached_list(now + MAX_CLOCK_SKEW + 60_000, &ahead).await;
        let domains = service(&app).await;
        assert_eq!(domains.list_source(), ListSource::Bundled);

        // Too small for the configured minimum.
        cached_list(now, &["only.example"]).await;
        reload().await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);

        // On the tick too.
        cached_list(now + MAX_CLOCK_SKEW + 60_000, &ahead).await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert!(!domains.is_disposable("someone@ahead.example"));

        // Dated a day ahead at most, and large enough, it is used.
        cached_list(now + MAX_CLOCK_SKEW, &["edge.example", "more.example"]).await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@edge.example"));
    })
    .await;
}

#[laravel::test]
async fn a_list_another_process_published_is_taken_over_by_the_reload() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();

        // Nothing was published: the list stays.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);

        // The same date is not newer.
        cached_list(domains.updated_at().unwrap(), &["same.example"]).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);

        // A newer list, with its stamp.
        cached_list(domains.updated_at().unwrap() + 120_000, &["published.example"]).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@published.example"));
    })
    .await;
}

#[laravel::test]
async fn a_stamp_that_does_not_match_its_list_is_forgotten() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        let later = domains.updated_at().unwrap() + 120_000;

        // The stamp promises a list that is not there.
        stamp(later, 1).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert_eq!(cached(STAMP).await, None);

        // The list is older than its stamp says: two writers overlapped.
        stamp(later, 1).await;
        laravel::cache::put(KEY, json!({ "updated_at": 5, "domains": ["old.example"] }), DAY)
            .await
            .unwrap();
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert_eq!(cached(STAMP).await, None);

        // The list is newer than its stamp says, as when another writer published between the
        // two reads: the list's own date counts.
        stamp(later, 1).await;
        laravel::cache::put(
            KEY,
            json!({ "updated_at": later + 60_000, "domains": ["newest.example"] }),
            DAY,
        )
        .await
        .unwrap();
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@newest.example"));
    })
    .await;
}

#[laravel::test]
async fn a_stored_list_newer_than_the_cached_one_is_published_by_the_reload() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let stored = laravel::now().timestamp().as_millisecond() + 3_600_000;
        fs::write(scratch.storage(), r#"["stored.example"]"#).unwrap();
        set_modified(&scratch.storage(), stored);
        assert!(domains.refresh().unwrap());

        // The cache still holds an older list, as after a failed publish.
        cached_list(1, &["old.example"]).await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();

        let published = cached(KEY).await.unwrap();
        assert_eq!(
            published,
            json!({ "updated_at": stored, "domains": ["stored.example"] })
        );
        assert_eq!(
            cached(STAMP).await.unwrap(),
            json!({ "updated_at": stored, "count": 1 })
        );

        // A list in the cache that is as new is not written over.
        laravel::cache::put(
            KEY,
            json!({ "updated_at": stored, "domains": ["other.example"] }),
            DAY,
        )
        .await
        .unwrap();
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert_eq!(cached(KEY).await.unwrap()["domains"], json!(["other.example"]));
    })
    .await;
}

#[cfg(unix)]
fn set_modified(path: &std::path::Path, modified_at: i64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_millis(modified_at as u64))
        .unwrap();
}

#[cfg(not(unix))]
fn set_modified(path: &std::path::Path, modified_at: i64) {
    let _ = (path, modified_at);
}

#[laravel::test]
async fn sources_that_cannot_be_used_are_reported() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    let mut config = app.config().section::<DisposableDomainsConfig>().clone();
    config.sources = vec![
        "https://a.example/list.json".to_owned(),
        "/etc/lists.json".to_owned(),
    ];
    assert_eq!(config.sources().unwrap().len(), 2);
    config.sources = vec!["lists.json".to_owned()];
    assert!(matches!(config.sources(), Err(SourceError::RelativePath(_))));
}

/// PHP's `saveToStorage`, `flushStorage`, `bootstrap`, `saveToCache` and `flushCache`.
#[laravel::test]
async fn the_storage_and_cache_helpers_do_what_phps_methods_do() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        assert_eq!(cache_key(), "disposable_email:domains");

        // `saveToStorage`, then `flushStorage`: the file goes and the list in effect stays.
        let now = laravel::now().timestamp().as_millisecond();
        domains
            .save(ListSnapshot::new(
                Domains::new(["stored.example"]),
                Some(now),
                ListSource::Custom,
            ))
            .unwrap();
        assert!(domains.storage_file_exists());
        flush_storage().await.unwrap();
        assert!(!scratch.storage().exists() && !domains.storage_file_exists());
        assert!(domains.is_disposable("someone@stored.example"));
        // The reload does not put the deleted file's list back into the cache.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(cached(KEY).await, None);

        // `bootstrap`: with no storage file, the bundled list is back.
        assert_eq!(reload().await.unwrap(), ListSource::Bundled);
        assert!(!domains.is_disposable("someone@stored.example"));
        assert!(domains.is_disposable("someone@yopmail.com"));

        // `saveToCache`: the next `bootstrap` uses the cached list, as another process would.
        publish(Domains::new(["published.example"])).await.unwrap();
        assert_eq!(reload().await.unwrap(), ListSource::Cache);
        assert!(domains.is_disposable("someone@published.example"));
        // An empty set is not stored.
        publish(Domains::default()).await.unwrap();
        assert_eq!(reload().await.unwrap(), ListSource::Cache);
        assert!(domains.is_disposable("someone@published.example"));

        // `flushCache`.
        flush_cache().await.unwrap();
        assert_eq!(reload().await.unwrap(), ListSource::Bundled);
        assert_eq!(cached(KEY).await, None);
        assert_eq!(cached(STAMP).await, None);
    })
    .await;
}

#[laravel::test]
async fn a_flushed_cache_is_filled_again_from_the_storage_file_by_the_next_reload() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        let now = laravel::now().timestamp().as_millisecond();
        domains
            .save(ListSnapshot::new(
                Domains::new(["stored.example"]),
                Some(now),
                ListSource::Custom,
            ))
            .unwrap();
        publish(Domains::new(["stored.example"])).await.unwrap();
        flush_cache().await.unwrap();
        assert_eq!(cached(KEY).await, None);

        // PHP's `bootstrap()` stores the loaded list in the cache again on its next run.
        refresh(&domains, &config).await.unwrap();
        let published = cached(KEY).await.unwrap();
        assert_eq!(
            published,
            json!({ "updated_at": now, "domains": ["stored.example"] })
        );

        // After `flushStorage` there is no stored list to publish.
        flush_storage().await.unwrap();
        flush_cache().await.unwrap();
        refresh(&domains, &config).await.unwrap();
        assert_eq!(cached(KEY).await, None);
    })
    .await;
}

#[laravel::test]
async fn with_the_cache_off_nothing_is_read_written_or_forgotten() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_CACHE", "false".to_owned())])
        .create();
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();

        publish(Domains::new(["published.example"])).await.unwrap();
        flush_cache().await.unwrap();
        assert_eq!(cached(KEY).await, None);

        // A list another process left in the cache is not read, at the start or on the tick.
        cached_list(4_000_000_000_000, &["published.example"]).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert_eq!(reload().await.unwrap(), ListSource::Bundled);
    })
    .await;
}

/// Stores `names` as the list in effect, as an update does, and returns the date it was given.
async fn stored(domains: &laravel::container::Inject<DisposableDomains>, names: &[&str]) -> i64 {
    let now = laravel::now().timestamp().as_millisecond();
    domains
        .save(ListSnapshot::new(
            Domains::new(names.iter().copied()),
            Some(now),
            ListSource::Custom,
        ))
        .unwrap();
    now
}

#[laravel::test]
async fn a_stamp_that_is_not_a_stamp_is_forgotten_and_does_not_stop_the_repair() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        let now = stored(&domains, &["stored.example"]).await;

        // A stamp that cannot be read as one, and no list: a publication that went wrong. It is
        // forgotten, and the same look publishes the stored list.
        laravel::cache::put(STAMP, "not-a-stamp", DAY).await.unwrap();
        refresh(&domains, &config).await.unwrap();
        assert_eq!(
            cached(KEY).await.unwrap(),
            json!({ "updated_at": now, "domains": ["stored.example"] })
        );
        assert_eq!(
            cached(STAMP).await.unwrap(),
            json!({ "updated_at": now, "count": 1 })
        );
    })
    .await;
}

#[laravel::test]
async fn a_list_the_service_refuses_is_forgotten_and_the_stored_list_is_published() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_MIN_DOMAINS", "2".to_owned())])
        .create();
    app.scope(|| async {
        let domains = service(&app).await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        let now = stored(&domains, &["stored.example", "other.example"]).await;

        // Another process published a list that is too small, with a valid stamp.
        cached_list(now + 60_000, &["only.example"]).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Storage(scratch.storage()));
        assert_eq!((cached(KEY).await, cached(STAMP).await), (None, None));

        // The next look finds nothing in the cache and publishes the stored list.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(cached(STAMP).await.unwrap()["count"], 2);
    })
    .await;
}

#[laravel::test]
async fn publish_refuses_a_list_the_service_does_not_accept_and_never_replaces_a_newer_list() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_MIN_DOMAINS", "2".to_owned())])
        .create();
    app.scope(|| async {
        let error = publish(Domains::new(["only.example"]))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("fewer than the minimum of 2"), "{error}");
        assert_eq!(cached(KEY).await, None);

        // A list another server published a little ahead of this one's clock.
        let soon = laravel::now().timestamp().as_millisecond() + 3_600_000;
        cached_list(soon, &["soon.example", "more.example"]).await;
        publish(Domains::new(["mine.example", "more.example"]))
            .await
            .unwrap();
        assert_eq!(
            cached(KEY).await.unwrap()["domains"],
            json!(["soon.example", "more.example"])
        );
    })
    .await;
}

#[laravel::test]
async fn an_update_never_replaces_a_newer_cached_list() {
    let scratch = Scratch::new();
    let source = scratch.file("list.json", r#"["fetched.example"]"#);
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_SOURCES", source)])
        .create();
    app.scope(|| async {
        let soon = laravel::now().timestamp().as_millisecond() + 3_600_000;
        cached_list(soon, &["soon.example"]).await;

        app.command("disposable:update").await.assert_successful();

        // This server stored and uses its own list; the cache keeps the newer one, and the
        // server takes it at its next look.
        assert_eq!(
            fs::read_to_string(scratch.storage()).unwrap(),
            r#"["fetched.example"]"#
        );
        assert_eq!(cached(KEY).await.unwrap()["domains"], json!(["soon.example"]));
        let domains = service(&app).await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@soon.example"));
    })
    .await;
}

#[laravel::test]
async fn a_list_the_size_limit_admits_is_read_back() {
    let scratch = Scratch::new();
    // The limit that admits `["a.example"]` exactly, stored or cached.
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_FETCH_MAX_BYTES", "13".to_owned())])
        .create();
    app.scope(|| async {
        publish(Domains::new(["a.example"])).await.unwrap();
        let domains = service(&app).await;
        let now = laravel::now().timestamp().as_millisecond();
        domains
            .replace(ListSnapshot::new(
                Domains::new(["old.example"]),
                Some(now - 60_000),
                ListSource::Cache,
            ))
            .unwrap();
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert!(domains.is_disposable("someone@a.example"));
    })
    .await;
}

#[laravel::test]
async fn with_the_cache_off_publish_checks_nothing() {
    let scratch = Scratch::new();
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([
            ("DISPOSABLE_EMAIL_CACHE", "false".to_owned()),
            ("DISPOSABLE_EMAIL_MIN_DOMAINS", "2".to_owned()),
        ])
        .create();
    app.scope(|| async {
        // As in PHP: with no cache there is nothing to check or to store.
        publish(Domains::new(["only.example"])).await.unwrap();
        assert_eq!(cached(KEY).await, None);
    })
    .await;
}

#[laravel::test]
async fn an_undated_list_from_the_cache_is_replaced_by_a_dated_publication() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = service(&app).await;
        // What a worker that started from PHP's bare cache array holds.
        domains
            .replace(ListSnapshot::new(
                Domains::new(["old.example"]),
                None,
                ListSource::Cache,
            ))
            .unwrap();
        cached_list(
            laravel::now().timestamp().as_millisecond(),
            &["published.example"],
        )
        .await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@published.example"));
        assert!(!domains.is_disposable("someone@old.example"));
    })
    .await;
}

#[laravel::test]
async fn a_newer_list_behind_an_older_stamp_is_never_written_over() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let now = laravel::now().timestamp().as_millisecond();
        // A publication whose list was written and whose stamp was not: the list is ahead of
        // its stamp.
        laravel::cache::put(
            KEY,
            json!({ "updated_at": now + 7_200_000, "domains": ["ahead.example"] }),
            DAY,
        )
        .await
        .unwrap();
        stamp(now - 3_600_000, 1).await;

        publish(Domains::new(["mine.example"])).await.unwrap();

        assert_eq!(cached(KEY).await.unwrap()["domains"], json!(["ahead.example"]));
        // The stamp is put back for the list that is there.
        assert_eq!(cached(STAMP).await.unwrap()["updated_at"], json!(now + 7_200_000));
    })
    .await;
}

#[laravel::test]
async fn a_publication_that_cannot_get_the_cache_lock_is_an_error() {
    use laravel::time::ToSpan;

    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let lock = laravel::cache::lock(&format!("{KEY}:lock"), 30.seconds()).unwrap();
        assert!(lock.acquire().await.unwrap());

        let error = publish(Domains::new(["mine.example"]))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("held the cache"), "{error}");
        assert_eq!(cached(KEY).await, None);
        lock.release().await.unwrap();
    })
    .await;
}

#[laravel::test]
async fn reload_takes_a_newer_cached_list_even_when_the_storage_file_cannot_be_read() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        fs::write(scratch.storage(), "not json").unwrap();
        cached_list(laravel::now().timestamp().as_millisecond(), &["cached.example"]).await;

        let error = reload().await.unwrap_err().to_string();
        assert!(error.contains("does not hold a domain list"), "{error}");
        assert!(service(&app).await.is_disposable("someone@cached.example"));
    })
    .await;
}
