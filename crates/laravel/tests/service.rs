//! The service: what it loads at start, and what it picks up while the application runs.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;
use std::time::Duration;

use common::Scratch;
use laravel_rust_disposable_domains::{
    DEFAULT_SOURCE, DisposableDomains, DisposableDomainsConfig, DisposableDomainsServiceProvider, Domains,
    ListSource, SourceError, cache_key, flush_cache, flush_storage, publish, refresh, reload,
};
use serde_json::json;

fn application(scratch: &Scratch) -> laravel::Application {
    common::configure(scratch, DisposableDomainsServiceProvider::new()).create()
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const KEY: &str = "disposable_email:domains";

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
    let domains = app.resolve::<DisposableDomains>().await;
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
    let domains = app.resolve::<DisposableDomains>().await;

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
    let domains = app.resolve::<DisposableDomains>().await;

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
    let domains = app.resolve::<DisposableDomains>().await;

    assert_eq!(domains.list_source(), ListSource::Custom);
    assert!(!domains.is_disposable("someone@yopmail.com"));
    assert!(domains.is_disposable("someone@custom.example"));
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

/// Puts a cached list and its stamp in the cache, as another process published them.
async fn cached_list(updated_at: i64, domains: &[&str]) {
    laravel::cache::put(KEY, json!({ "updated_at": updated_at, "domains": domains }), DAY)
        .await
        .unwrap();
    laravel::cache::put(
        "disposable_email:domains:stamp",
        json!({ "updated_at": updated_at, "count": domains.len() }),
        DAY,
    )
    .await
    .unwrap();
}

#[laravel::test]
async fn a_newer_list_in_the_cache_is_used_from_the_start() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        // Another process published a list a little after the bundled one.
        cached_list(
            laravel_rust_disposable_domains::bundled::UPDATED_AT + 60,
            &["cached.example"],
        )
        .await;

        let domains = app.resolve::<DisposableDomains>().await;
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
            laravel_rust_disposable_domains::bundled::UPDATED_AT - 60,
            &["old.example"],
        )
        .await;
        let domains = app.resolve::<DisposableDomains>().await;
        assert_eq!(domains.list_source(), ListSource::Bundled);
    })
    .await;

    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        laravel::cache::put(KEY, "not-a-list", DAY).await.unwrap();
        let domains = app.resolve::<DisposableDomains>().await;
        assert_eq!(domains.list_source(), ListSource::Bundled);
        assert_eq!(laravel::cache::get::<String>(KEY).await.unwrap(), None);
    })
    .await;
}

#[laravel::test]
async fn a_list_another_process_published_is_taken_over_by_the_reload() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = app.resolve::<DisposableDomains>().await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();

        // Nothing was published: the list stays.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Bundled);

        // Another process published a newer list with its stamp.
        cached_list(domains.updated_at().unwrap() + 120, &["published.example"]).await;
        refresh(&domains, &config).await.unwrap();
        assert_eq!(domains.list_source(), ListSource::Cache);
        assert!(domains.is_disposable("someone@published.example"));
    })
    .await;
}

#[laravel::test]
async fn a_stored_list_newer_than_the_cached_one_is_published_by_the_reload() {
    let scratch = Scratch::new();
    let app = application(&scratch);
    app.scope(|| async {
        let domains = app.resolve::<DisposableDomains>().await;
        let stored = 4_000_000_000;
        fs::write(scratch.storage(), r#"["stored.example"]"#).unwrap();
        set_modified(&scratch.storage(), stored);
        assert!(domains.refresh().unwrap());

        // The cache still holds an older list, as after a failed publish.
        cached_list(1, &["old.example"]).await;
        refresh(&domains, app.config().section::<DisposableDomainsConfig>())
            .await
            .unwrap();

        let published: serde_json::Value = laravel::cache::get(KEY).await.unwrap().unwrap();
        assert_eq!(
            published,
            json!({ "updated_at": stored, "domains": ["stored.example"] })
        );
        let stamp: serde_json::Value = laravel::cache::get("disposable_email:domains:stamp")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stamp, json!({ "updated_at": stored, "count": 1 }));
    })
    .await;
}

#[cfg(unix)]
fn set_modified(path: &std::path::Path, seconds: i64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds as u64))
        .unwrap();
}

#[cfg(not(unix))]
fn set_modified(path: &std::path::Path, seconds: i64) {
    let _ = (path, seconds);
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
        let domains = app.resolve::<DisposableDomains>().await;
        let config = app.config().section::<DisposableDomainsConfig>().clone();
        assert_eq!(cache_key(), "disposable_email:domains");

        // `saveToStorage`, then `flushStorage`: the file goes and the list in effect stays.
        let now = laravel::now().timestamp().as_second();
        assert!(domains.save(&Domains::new(["stored.example"]), now).unwrap());
        assert!(domains.storage_file_exists());
        flush_storage().await.unwrap();
        assert!(!scratch.storage().exists() && !domains.storage_file_exists());
        assert!(domains.is_disposable("someone@stored.example"));
        // The reload does not put the deleted file's list back into the cache.
        refresh(&domains, &config).await.unwrap();
        assert_eq!(laravel::cache::get::<String>(KEY).await.unwrap(), None);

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
        assert_eq!(laravel::cache::get::<String>(KEY).await.unwrap(), None);
    })
    .await;
}
