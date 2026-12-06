//! The `disposable:update` command.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;

use common::Scratch;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_disposable_domains::{DisposableDomains, DisposableDomainsServiceProvider};
use serde_json::json;

fn application(scratch: &Scratch, sources: &str) -> laravel::Application {
    common::configure(scratch, DisposableDomainsServiceProvider::new())
        .with_envs([("DISPOSABLE_EMAIL_SOURCES", sources.to_owned())])
        .create()
}

#[laravel::test]
async fn fetches_merges_and_stores_file_sources() {
    let scratch = Scratch::new();
    let a = scratch.file("a.json", r#"["alpha.example","beta.example"]"#);
    let b = scratch.file("b.json", r#"["BETA.example","gamma.example"]"#);
    let app = application(&scratch, &format!("{a},{b}"));

    app.command("disposable:update")
        .await
        .assert_successful()
        .assert_output_contains("Fetching from source...")
        .assert_output_contains("Saving response to storage...")
        .assert_error_output_contains("Disposable domains list updated successfully.");

    assert_eq!(
        fs::read_to_string(scratch.storage()).unwrap(),
        r#"["alpha.example","beta.example","gamma.example"]"#
    );
    let domains = app.resolve::<DisposableDomains>().await;
    assert!(domains.is_disposable("someone@gamma.example"));
    assert!(!domains.is_disposable("someone@yopmail.com"));
}

#[laravel::test]
async fn fetches_an_https_source_through_the_http_client_and_publishes_to_the_cache() {
    let scratch = Scratch::new();
    let app = application(&scratch, "https://lists.example.com/domains.json");

    app.scope(|| async {
        let _http =
            laravel::http::client::fake().with("lists.example.com/domains.json", json!(["fetched.example"]));
        app.command("disposable:update").await.assert_successful();

        let published: serde_json::Value = laravel::cache::get("disposable_email:domains")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(published["domains"], json!(["fetched.example"]));
        let stamp: serde_json::Value = laravel::cache::get("disposable_email:domains:stamp")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stamp["count"], 1);
        assert_eq!(stamp["updated_at"], published["updated_at"]);
    })
    .await;
    let domains = app.resolve::<DisposableDomains>().await;
    assert!(domains.is_disposable("someone@fetched.example"));
}

#[laravel::test]
async fn a_failed_fetch_leaves_the_stored_list_and_says_why() {
    let scratch = Scratch::new();
    fs::write(scratch.storage(), r#"["stored.example"]"#).unwrap();
    let app = application(&scratch, "https://lists.example.com/domains.json");

    app.scope(|| async {
        let _http = laravel::http::client::fake().with("lists.example.com/*", 404);
        app.command("disposable:update")
            .await
            .assert_exit_code(1)
            .assert_error_output_contains(
                "the server answered 404 for `https://lists.example.com/domains.json`",
            );
    })
    .await;

    assert_eq!(
        fs::read_to_string(scratch.storage()).unwrap(),
        r#"["stored.example"]"#
    );
    let domains = app.resolve::<DisposableDomains>().await;
    assert!(domains.is_disposable("someone@stored.example"));
}

#[laravel::test]
async fn one_bad_source_aborts_the_whole_update() {
    let scratch = Scratch::new();
    let good = scratch.file("good.json", r#"["good.example"]"#);
    let app = application(
        &scratch,
        &format!("{good},https://lists.example.com/domains.json"),
    );

    app.scope(|| async {
        let _http = laravel::http::client::fake().with("lists.example.com/*", "not json");
        app.command("disposable:update")
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("does not hold a domain list");
    })
    .await;

    assert!(!scratch.storage().exists());
}

#[laravel::test]
async fn refuses_redirects_and_oversized_bodies() {
    let scratch = Scratch::new();
    let source = "https://lists.example.com/domains.json";
    let app = application(&scratch, source);
    app.scope(|| async {
        let _http = laravel::http::client::fake().with("lists.example.com/*", 301);
        app.command("disposable:update")
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("answered 301");
    })
    .await;

    let small_limit = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([
            ("DISPOSABLE_EMAIL_SOURCES", source.to_owned()),
            ("DISPOSABLE_EMAIL_FETCH_MAX_BYTES", "20".to_owned()),
        ])
        .create();
    small_limit
        .scope(|| async {
            let _http = laravel::http::client::fake().with("lists.example.com/*", "x".repeat(100));
            small_limit
                .command("disposable:update")
                .await
                .assert_exit_code(1)
                .assert_error_output_contains("larger than the 20-byte limit");
        })
        .await;

    assert!(!scratch.storage().exists());
}

#[laravel::test]
async fn an_unknown_cache_store_stops_the_application() {
    let scratch = Scratch::new();
    let source = scratch.file("list.json", r#"["fetched.example"]"#);
    let error = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([
            ("DISPOSABLE_EMAIL_SOURCES", source),
            ("DISPOSABLE_EMAIL_CACHE_STORE", "nowhere".to_owned()),
        ])
        .create()
        .boot()
        .await
        .expect_err("a store that does not exist must stop the application")
        .to_string();

    assert!(error.contains("DISPOSABLE_EMAIL_CACHE_STORE"), "{error}");
    assert!(!scratch.storage().exists());
}

#[laravel::test]
async fn with_the_cache_off_the_command_needs_no_cache_store_and_publishes_nothing() {
    let scratch = Scratch::new();
    let source = scratch.file("list.json", r#"["fetched.example"]"#);
    let app = common::configure(&scratch, DisposableDomainsServiceProvider::new())
        .with_envs([
            ("DISPOSABLE_EMAIL_SOURCES", source),
            ("DISPOSABLE_EMAIL_CACHE", "false".to_owned()),
            ("DISPOSABLE_EMAIL_CACHE_STORE", "nowhere".to_owned()),
        ])
        .create();
    app.scope(|| async {
        app.command("disposable:update")
            .await
            .assert_successful()
            .assert_error_output_contains("Disposable domains list updated successfully.");
        assert_eq!(
            laravel::cache::get::<String>("disposable_email:domains")
                .await
                .unwrap(),
            None
        );
    })
    .await;
    assert_eq!(
        fs::read_to_string(scratch.storage()).unwrap(),
        r#"["fetched.example"]"#
    );
}

#[laravel::test]
async fn an_error_never_shows_the_query_of_a_source() {
    let scratch = Scratch::new();
    let app = application(
        &scratch,
        "https://lists.example.com/domains.json?token=secret-token",
    );

    app.scope(|| async {
        let _http = laravel::http::client::fake().with("lists.example.com/*", 404);
        let ran = app.command("disposable:update").await;
        ran.assert_exit_code(1);
        let (output, errors) = (ran.output(), ran.error_output());
        assert!(
            errors.contains("https://lists.example.com/domains.json"),
            "{errors}"
        );
        assert!(
            !format!("{output}{errors}").contains("secret-token"),
            "{output}{errors}"
        );
    })
    .await;
}
