//! The adapter against the fixtures that PHP generated: every case of the `config`,
//! `storage_cache`, `fetcher_command` and `validation` groups runs through the adapter as it ran
//! through `propaganistas/laravel-disposable-email` 3.0.1 in a Laravel application, and the result
//! is compared with PHP's. Where the port differs on purpose, the case says what the port answers,
//! and the test checks that PHP's fixture records the other answer. The `matching` and `mx`
//! groups run through the core (`crates/core/tests/conformance.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Scratch;
use laravel::config::Env;
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::MakesConsoleRequests;
use laravel::validation::{Rule, Rules, Validate, ValidationError};
use laravel_rust_disposable_domains::testing::StaticMxResolver;
use laravel_rust_disposable_domains::*;
use serde_json::{Value, json};

const KEY: &str = "disposable_email:domains";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// The command's description, PHP's `$description`.
const DESCRIPTION: &str = "Updates to the latest disposable email domains list";
/// What PHP shows for a disposable address without a translation.
const PHP_UNTRANSLATED: &str = "validation.indisposable";

macro_rules! differs {
    ($failures:ident, $($arg:tt)*) => {
        $failures.push(format!($($arg)*))
    };
}

fn root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../conformance/{name}"))
}

fn cases(group: &str) -> Vec<(String, Value, Value)> {
    let path = root("fixtures").join(format!("{group}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let group: Value =
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    group["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            (
                case["id"].as_str().unwrap().to_owned(),
                case["input"].clone(),
                case["expected"].clone(),
            )
        })
        .collect()
}

/// Reports every failing case with its id.
fn check(results: Vec<Result<(), String>>) {
    let failures: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    assert!(
        failures.is_empty(),
        "{} case(s) differ:\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn set(values: &[String]) -> BTreeSet<String> {
    values.iter().cloned().collect()
}

fn same(failures: &mut Vec<String>, id: &str, field: &str, php: &Value, port: &BTreeSet<String>) {
    if &set(&strings(php)) != port {
        differs!(failures, "{id}: {field}: PHP {php:?}, port {port:?}");
    }
}

fn finish(id: &str, failures: Vec<String>) -> Result<(), String> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{id}: {}", failures.join("; ")))
    }
}

fn builder(
    scratch: &Scratch,
    provider: DisposableDomainsServiceProvider,
    envs: &[(&str, String)],
) -> ApplicationBuilder {
    common::configure(scratch, provider).with_envs(envs.iter().cloned())
}

fn application(
    scratch: &Scratch,
    provider: DisposableDomainsServiceProvider,
    envs: &[(&str, String)],
) -> laravel::Application {
    builder(scratch, provider, envs).create()
}

fn set_of(domains: &Inject<DisposableDomains>) -> BTreeSet<String> {
    domains.domains().iter().map(str::to_owned).collect()
}

/// The time now, in milliseconds since the Unix epoch.
fn now() -> i64 {
    laravel::now().timestamp().as_millisecond()
}

/// A date an hour ahead of the clock: later than any date in the cases, and one the service
/// trusts.
fn later() -> i64 {
    now() + 3_600_000
}

/// Puts a raw value under `key` of the cache store, as PHP's cache would hold it.
async fn put_raw(store: Option<&str>, key: &str, value: Value) {
    let ttl = DAY;
    match store {
        None => laravel::cache::put(key, value, ttl).await.unwrap(),
        Some(name) => laravel::cache::store(name)
            .unwrap()
            .put(key, value, ttl)
            .await
            .unwrap(),
    };
}

/// Stores a list in the cache as another process published it, with its stamp.
async fn cache_list(store: Option<&str>, updated_at: i64, domains: Value) {
    put_raw(
        store,
        KEY,
        json!({ "updated_at": updated_at, "domains": domains }),
    )
    .await;
    put_raw(
        store,
        &format!("{KEY}:stamp"),
        json!({ "updated_at": updated_at, "count": domains.as_array().map(Vec::len) }),
    )
    .await;
}

/// The list in the cache, or `None` when there is none.
async fn cached(store: Option<&str>) -> Option<BTreeSet<String>> {
    let value: Option<Value> = match store {
        None => laravel::cache::get(KEY).await.unwrap(),
        Some(name) => laravel::cache::store(name).unwrap().get(KEY).await.unwrap(),
    };
    value.map(|value| set(&strings(&value["domains"])))
}

// ---- config ----

#[laravel::test]
async fn config_matches_php_except_where_the_port_differs_on_purpose() {
    let mut results = Vec::new();
    for (id, input, expected) in cases("config") {
        results.push(
            run_config(&id, &input, &expected)
                .await
                .map_err(|error| format!("config #{error}")),
        );
    }
    check(results);
}

async fn run_config(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let scratch = Scratch::new();
    let app = application(&scratch, DisposableDomainsServiceProvider::new(), &[]);
    let config = app.config().section::<DisposableDomainsConfig>().clone();
    let mut fails = Vec::new();
    match id {
        "config-defaults" => {
            // PHP's defaults are the settings without environment variables; the test application
            // sets its own storage file and sources.
            let defaults = DisposableDomainsConfig::from_env(&Env::default());
            if defaults.sources != strings(&expected["sources"]) {
                differs!(
                    fails,
                    "sources: PHP {:?}, port {:?}",
                    expected["sources"],
                    defaults.sources
                );
            }
            let storage = app.config().app.storage_path("");
            let relative = defaults.storage_path(&app.config().app).display().to_string();
            let prefix = storage.display().to_string();
            if relative.strip_prefix(&prefix) != expected["storage_relative_to_storage_path"].as_str() {
                differs!(
                    fails,
                    "storage: PHP {}, port {relative:?}",
                    expected["storage_relative_to_storage_path"]
                );
            }
            if config.whitelist != strings(&expected["whitelist"]) {
                differs!(
                    fails,
                    "whitelist: PHP {:?}, port {:?}",
                    expected["whitelist"],
                    config.whitelist
                );
            }
            if config.include_subdomains != expected["include_subdomains"].as_bool().unwrap() {
                differs!(
                    fails,
                    "include_subdomains: PHP {}, port {}",
                    expected["include_subdomains"],
                    config.include_subdomains
                );
            }
            if config.cache_enabled != expected["cache"]["enabled"].as_bool().unwrap() {
                differs!(
                    fails,
                    "cache.enabled: PHP {}, port {}",
                    expected["cache"]["enabled"],
                    config.cache_enabled
                );
            }
            // PHP's `default` store is the application's default store, which is what an unset setting gives.
            if config.cache_store.is_some() {
                differs!(
                    fails,
                    "cache.store: PHP {}, port {:?}",
                    expected["cache"]["store"],
                    config.cache_store
                );
            }
            if config.cache_key != expected["cache"]["key"].as_str().unwrap() {
                differs!(
                    fails,
                    "cache.key: PHP {}, port {}",
                    expected["cache"]["key"],
                    config.cache_key
                );
            }
            // PHP's `fetcher` names a class; the port's default fetcher is `LaravelFetcher`.
            if expected["fetcher"] != "Propaganistas\\LaravelDisposableEmail\\Fetcher\\DefaultFetcher" {
                differs!(fails, "fetcher: PHP {}", expected["fetcher"]);
            }
        }
        "config-provider-binding" => {
            let first = app.resolve::<DisposableDomains>().await;
            let second = app.resolve::<DisposableDomains>().await;
            if expected["same_instance"] != json!(true) || !std::ptr::eq(&*first, &*second) {
                differs!(
                    fails,
                    "PHP {expected}, one instance: {}",
                    std::ptr::eq(&*first, &*second)
                );
            }
        }
        "config-facade-resolution" => {
            let email = input["email"].as_str().unwrap().to_owned();
            let inner = app
                .scope(|| async {
                    let mut inner = Vec::new();
                    let domains = domains().await.unwrap();
                    for (field, answer) in [
                        ("is_disposable", domains.is_disposable(&email)),
                        ("is_not_disposable", domains.is_not_disposable(&email)),
                        ("is_indisposable", domains.is_indisposable(&email)),
                    ] {
                        if expected[field].as_bool() != Some(answer) {
                            differs!(inner, "{field}: PHP {}, port {answer}", expected[field]);
                        }
                    }
                    inner
                })
                .await;
            fails.extend(inner);
        }
        "config-accessors-storage-path" => {
            let domains = app.resolve::<DisposableDomains>().await;
            if expected["initial_matches_config"] != json!(true)
                || domains.storage_path() != Some(scratch.storage().as_path())
            {
                differs!(
                    fails,
                    "storage path: PHP {expected}, port {:?}",
                    domains.storage_path()
                );
            }
        }
        "config-accessors-cache-key" => {
            // `getCacheKey()` is the setting; PHP's setter changes the setting before the service is built.
            let port = app.scope(|| async { cache_key() }).await;
            if expected["initial"].as_str() != Some(port.as_str()) || port != config.cache_key {
                differs!(
                    fails,
                    "cache key: PHP {}, port {}",
                    expected["initial"],
                    config.cache_key
                );
            }
        }
        "config-accessors-whitelist" => {
            let domains = app.resolve::<DisposableDomains>().await;
            if domains.whitelist() != &Domains::new(strings(&expected["initial"])) {
                differs!(
                    fails,
                    "whitelist: PHP {:?}, port {:?}",
                    expected["initial"],
                    domains.whitelist()
                );
            }
        }
        "config-accessors-include-subdomains" => {
            let domains = app.resolve::<DisposableDomains>().await;
            if domains.include_subdomains() != expected["initial"].as_bool().unwrap() {
                differs!(
                    fails,
                    "include_subdomains: PHP {}, port {}",
                    expected["initial"],
                    domains.include_subdomains()
                );
            }
        }
        "config-construct-null-cache" => {
            // PHP constructs the object without a cache; the port's service is built with the cache off.
            let scratch = Scratch::new();
            let app = application(
                &scratch,
                DisposableDomainsServiceProvider::new(),
                &[("DISPOSABLE_EMAIL_CACHE", "false".to_owned())],
            );
            let domains = app.resolve::<DisposableDomains>().await;
            if domains.len() as u64 != expected["domains_count"].as_u64().unwrap() {
                differs!(
                    fails,
                    "domains: PHP {}, port {}",
                    expected["domains_count"],
                    domains.len()
                );
            }
            if domains.is_disposable("example@yopmail.com")
                != expected["yopmail_disposable"].as_bool().unwrap()
            {
                differs!(fails, "yopmail: PHP {}", expected["yopmail_disposable"]);
            }
        }
        "config-provider-publish-tag" => {
            // PHP publishes its config file with `vendor:publish`; the port has no file to publish. Its
            // settings are the config section, and they start from PHP's defaults.
            let defaults = DisposableDomainsConfig::from_env(&Env::default());
            if defaults.sources.len() != 1 || !defaults.cache_enabled || defaults.include_subdomains {
                differs!(fails, "defaults: {defaults:?}");
            }
            if expected["publishes"] != json!({ "disposable-email.php": "disposable-email.php" }) {
                differs!(fails, "PHP: {expected}");
            }
        }
        "config-provider-composer-discovery" => {
            // PHP finds the provider through Composer; an application registers the port's provider itself.
            if expected["providers"]
                != json!(["Propaganistas\\LaravelDisposableEmail\\DisposableEmailServiceProvider"])
            {
                differs!(fails, "PHP: {expected}");
            }
            if app.resolve::<DisposableDomains>().await.list_source() != ListSource::Bundled {
                differs!(fails, "the registered provider did not build the service");
            }
        }
        "config-provider-boot" => {
            if expected["string_rule_registered"] != json!(true)
                || expected["command_registered"] != json!(true)
                || expected["command_description"] != DESCRIPTION
            {
                differs!(fails, "PHP: {expected}");
            }
            // PHP's `indisposable` string rule is the `Indisposable` rule object here.
            for (email, field) in [
                ("example@gmail.com", "clean_passes"),
                ("example@yopmail.com", "disposable_passes"),
            ] {
                let (passes, _) = validate(&app, &json!({ "value": email })).await;
                if expected[field].as_bool() != Some(passes) {
                    differs!(fails, "{field}: PHP {}, port {passes}", expected[field]);
                }
            }
            let listed = app.command("list").await;
            let text = format!("{}{}", listed.output(), listed.error_output());
            if !text.contains("disposable:update") || !text.contains(DESCRIPTION) {
                differs!(fails, "the command is not listed with its description: {text}");
            }
        }
        other => differs!(fails, "the adapter does not run `{other}`"),
    }
    finish(id, fails)
}

/// Validates the case's value with the rule, as PHP's
/// `Validator::make(['email' => $value], ['email' => [new Indisposable]])`.
async fn validate(app: &laravel::Application, input: &Value) -> (bool, String) {
    let with_mx = input["inspect_mx"].as_bool().unwrap_or(false)
        || input["rule"]
            .as_str()
            .is_some_and(|rule| rule.to_ascii_lowercase().ends_with(":mx"));
    let rule = if with_mx {
        Indisposable::with_mx()
    } else {
        Indisposable::new()
    };
    validate_with(app, input, rule.into()).await
}

/// [`validate`] with a rule of the caller's.
async fn validate_with(app: &laravel::Application, input: &Value, rule: Rule) -> (bool, String) {
    let value = input["value"].clone();
    let omit = input["omit_field"].as_bool().unwrap_or(false);
    app.scope(move || async move {
        let mut values = serde_json::Map::new();
        if !omit {
            values.insert("email".into(), value);
        }
        match Rules::new().field("email", [rule]).validate(&values).await {
            Ok(()) => (true, String::new()),
            Err(ValidationError::Invalid(errors)) => {
                let first = errors
                    .errors()
                    .get("email")
                    .and_then(|messages| messages.first())
                    .cloned()
                    .unwrap_or_default();
                (false, first)
            }
            Err(ValidationError::Failed(error)) => panic!("validation stopped: {error}"),
        }
    })
    .await
}

// ---- validation ----

/// An address field that may be null, as PHP's `nullable` rule allows.
#[derive(serde::Deserialize, Validate)]
struct OptionalEmail {
    #[validate(Indisposable::new())]
    email: Option<String>,
}

#[laravel::test]
async fn validation_matches_php_except_where_the_port_differs_on_purpose() {
    let mut results = Vec::new();
    for (id, input, expected) in cases("validation") {
        results.push(
            run_validation(&id, &input, &expected)
                .await
                .map_err(|error| format!("validation #{error}")),
        );
    }
    check(results);
}

async fn run_validation(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let scratch = Scratch::new();
    let mut provider = DisposableDomainsServiceProvider::new();
    if let Some(records) = input["mx_records"].as_object() {
        let mut resolver = StaticMxResolver::new();
        for (domain, records) in records {
            let targets = records
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|record| record["target"].as_str());
            resolver = resolver.with(domain, targets);
        }
        provider = provider.mx_resolver(resolver);
    }
    let app = application(&scratch, provider, &[]);
    let mut fails = Vec::new();
    match id {
        // A quoted local part holding an `@`, the Unicode spelling and a full-width spelling of a
        // listed domain pass PHP's rule; the port rejects them.
        "validation-quoted-local-part-at-listed-domain"
        | "validation-unicode-spelling-at-listed-domain"
        | "validation-full-width-spelling-at-listed-domain" => {
            let (passes, first_error) = validate(&app, input).await;
            if expected["passes"] != json!(true) {
                differs!(fails, "PHP no longer passes the address: {expected}");
            }
            if passes || first_error != Indisposable::MESSAGE {
                differs!(fails, "port passes {passes} with `{first_error}`");
            }
        }
        "validation-rule-object-disposable-translated-message" => {
            // PHP shows the text its `validation.php` holds; the port shows the message given to
            // `Indisposable::message`. The case's text differs from the port's built-in message,
            // so the case tells a replaced message from the built-in one.
            // `Indisposable::message` takes a `&'static str`, so the case's text is repeated here.
            const TRANSLATION: &str = "No throwaway addresses here.";
            if input["translation"] != json!(TRANSLATION) {
                differs!(fails, "{id}: the case's translation is no longer {TRANSLATION:?}");
            }
            let rule = Indisposable::new().message(TRANSLATION);
            let (passes, first_error) = validate_with(&app, input, rule.into()).await;
            if expected["passes"].as_bool() != Some(passes) {
                differs!(fails, "passes: PHP {}, port {passes}", expected["passes"]);
            }
            if !passes && expected["first_error"] != json!(first_error) {
                differs!(
                    fails,
                    "first error: PHP {}, port `{first_error}`",
                    expected["first_error"]
                );
            }
        }
        "validation-null-with-nullable" => {
            // `null` on a nullable field is an `Option` without a value, which the rule skips.
            let none = OptionalEmail { email: None }.validate().await;
            if expected["passes"] != json!(true) || none.is_err() {
                differs!(fails, "PHP {expected}, port {none:?}");
            }
        }
        "validation-rule-set-parameters-variants" => {
            // PHP's `setParameters` parses strings; the port has typed constructors.
            for (field, rule) in [
                ("default", Indisposable::new()),
                ("array_lower", Indisposable::with_mx()),
                ("array_upper", Indisposable::with_mx()),
                ("variadic", Indisposable::new().inspect_mx_records()),
                ("unknown_only", Indisposable::new()),
                ("sticky_after_other", Indisposable::with_mx()),
            ] {
                if expected[field].as_bool() != Some(rule.inspects_mx_records()) {
                    differs!(
                        fails,
                        "{field}: PHP {}, port {}",
                        expected[field],
                        rule.inspects_mx_records()
                    );
                }
            }
        }
        _ => {
            let (passes, first_error) = validate(&app, input).await;
            // PHP's untranslated key is the port's built-in message.
            let message = if expected["first_error"] == PHP_UNTRANSLATED {
                Indisposable::MESSAGE.to_owned()
            } else {
                expected["first_error"].as_str().unwrap_or_default().to_owned()
            };
            if expected["passes"].as_bool() != Some(passes) {
                differs!(fails, "passes: PHP {}, port {passes}", expected["passes"]);
            }
            if !passes && message != first_error {
                differs!(fails, "first error: PHP `{message}`, port `{first_error}`");
            }
        }
    }
    finish(id, fails)
}

// ---- storage and cache ----

#[laravel::test]
async fn storage_and_cache_match_php_except_where_the_port_differs_on_purpose() {
    let mut results = Vec::new();
    for (id, input, expected) in cases("storage_cache") {
        results.push(
            run_storage(&id, &input, &expected)
                .await
                .map_err(|error| format!("storage_cache #{error}")),
        );
    }
    check(results);
}

async fn run_storage(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let scratch = Scratch::new();
    let mut envs: Vec<(&str, String)> = Vec::new();
    let mut store: Option<&str> = None;
    match id {
        "cache-disabled-skips-cache" => envs.push(("DISPOSABLE_EMAIL_CACHE", "false".to_owned())),
        "cache-named-store" => {
            envs.push(("DISPOSABLE_EMAIL_CACHE_STORE", "secondary".to_owned()));
            store = Some("secondary");
        }
        "cache-whitelist-bypassed-when-cached" => {
            envs.push(("DISPOSABLE_EMAIL_WHITELIST", "yopmail.com".to_owned()))
        }
        _ => {}
    }
    let stored = input["storage_domains"]
        .as_array()
        .map(|domains| json!(domains).to_string());
    let contents = match id {
        "storage-flush-removes-existing-file" => Some(r#"["temp.example"]"#.to_owned()),
        "storage-corrupt-json" => Some("{corrupt json".to_owned()),
        _ => stored,
    };
    if let Some(contents) = contents {
        fs::write(scratch.storage(), contents).unwrap();
    }
    let app = builder(&scratch, DisposableDomainsServiceProvider::new(), &envs)
        .with_config(|config, _| {
            config
                .section_mut::<laravel::config::cache::Cache>()
                .add_store("secondary", laravel::config::cache::StoreConfig::Memory);
        })
        .create();
    let fails = app
        .scope(|| async {
            let mut fails = Vec::new();
            match id {
                "storage-load-precedence-over-bundled" => {
                    let domains = app.resolve::<DisposableDomains>().await;
                    same(&mut fails, id, "domains", &expected["domains"], &set_of(&domains));
                    if domains.is_disposable("a@custom-storage.example")
                        != expected["custom_disposable"].as_bool().unwrap()
                    {
                        differs!(fails, "{id}: custom: PHP {}", expected["custom_disposable"]);
                    }
                    if domains.is_disposable("a@yopmail.com")
                        != expected["bundled_yopmail_disposable"].as_bool().unwrap()
                    {
                        differs!(
                            fails,
                            "{id}: bundled: PHP {}",
                            expected["bundled_yopmail_disposable"]
                        );
                    }
                }
                "storage-save-writes-file-and-evicts-cache" => {
                    // PHP's cache held a list before the save; so does the port's.
                    cache_list(store, now() - 60_000, json!(input["initial_cache"])).await;
                    let domains = app.resolve::<DisposableDomains>().await;
                    same(
                        &mut fails,
                        id,
                        "before the save",
                        &expected["before_save_domains"],
                        &set_of(&domains),
                    );
                    // A save always makes the saved list current.
                    domains
                        .save(ListSnapshot::new(
                            Domains::new(strings(&input["save_domains"])),
                            Some(now()),
                            ListSource::Custom,
                        ))
                        .unwrap();
                    // PHP's `saveToStorage` evicts the cache; the port leaves that to `flush_cache`.
                    flush_cache().await.unwrap();
                    let file: Value =
                        serde_json::from_str(&fs::read_to_string(scratch.storage()).unwrap()).unwrap();
                    same(
                        &mut fails,
                        id,
                        "file",
                        &expected["file_contents"],
                        &set(&strings(&file)),
                    );
                    if cached(store).await.is_some() {
                        differs!(fails, "{id}: the cache was not evicted");
                    }
                    // PHP keeps the previous list until `bootstrap()`; the port's save makes the new list current.
                    if expected["in_memory_before_bootstrap"] == expected["file_contents"] {
                        differs!(fails, "{id}: PHP now changes the list on save: {expected}");
                    }
                    same(
                        &mut fails,
                        id,
                        "after the save",
                        &expected["in_memory_after_bootstrap"],
                        &set_of(&domains),
                    );
                }
                "storage-flush-removes-existing-file" => {
                    let domains = app.resolve::<DisposableDomains>().await;
                    flush_storage().await.unwrap();
                    if scratch.storage().exists() {
                        differs!(fails, "{id}: the file is still there");
                    }
                    // The list in effect stays, as in PHP.
                    same(
                        &mut fails,
                        id,
                        "after the flush",
                        &expected["in_memory_after_flush"],
                        &set_of(&domains),
                    );
                }
                "storage-flush-missing-is-noop" => {
                    flush_storage().await.unwrap();
                    if scratch.storage().exists() {
                        differs!(fails, "{id}: a file appeared");
                    }
                }
                "cache-load-precedence-over-storage" => {
                    // PHP's cache always wins; the port takes the newer list, which this cached list is.
                    cache_list(store, later(), json!(["cached-only.example"])).await;
                    let domains = app.resolve::<DisposableDomains>().await;
                    if domains.list_source() != ListSource::Cache
                        || !domains.is_disposable("a@cached-only.example")
                        || domains.is_disposable("a@storage-only.example")
                    {
                        differs!(
                            fails,
                            "{id}: the cached list is not in effect: {:?}",
                            domains.list_source()
                        );
                    }
                }
                "cache-disabled-skips-cache" => {
                    let domains = app.resolve::<DisposableDomains>().await;
                    if domains.list_source() != ListSource::Bundled || !domains.is_disposable("a@yopmail.com")
                    {
                        differs!(fails, "{id}: the list is not the bundled one");
                    }
                    if expected["contains_yopmail"] != json!(true) {
                        differs!(fails, "{id}: PHP: {expected}");
                    }
                }
                "cache-save-and-flush" => {
                    flush_cache().await.unwrap();
                    if cached(store).await.is_some() {
                        differs!(fails, "{id}: the cache held a list before the test put one");
                    }
                    laravel_rust_disposable_domains::publish(Domains::new(["one.example", "two.example"]))
                        .await
                        .unwrap();
                    same(
                        &mut fails,
                        id,
                        "after the save",
                        &expected["after_save"],
                        &cached(store).await.unwrap_or_default(),
                    );
                    // An empty list is not stored, as in PHP.
                    laravel_rust_disposable_domains::publish(Domains::default())
                        .await
                        .unwrap();
                    same(
                        &mut fails,
                        id,
                        "after the empty save",
                        &expected["after_empty_save"],
                        &cached(store).await.unwrap_or_default(),
                    );
                    flush_cache().await.unwrap();
                    if cached(store).await.is_some() || !expected["after_second_flush"].is_null() {
                        differs!(fails, "{id}: the cache was not flushed: PHP {expected}");
                    }
                }
                "cache-invalid-string-recovered" | "cache-empty-array-recovered" => {
                    put_raw(store, KEY, input["invalid_value"].clone()).await;
                    let domains = app.resolve::<DisposableDomains>().await;
                    same(&mut fails, id, "domains", &expected["domains"], &set_of(&domains));
                    // PHP puts the storage list back into the cache as it reads it; the port does so at the next reload.
                    refresh(&domains, app.config().section::<DisposableDomainsConfig>())
                        .await
                        .unwrap();
                    same(
                        &mut fails,
                        id,
                        "cache after",
                        &expected["cached_after_bootstrap"],
                        &cached(store).await.unwrap_or_default(),
                    );
                }
                "cache-whitelist-bypassed-when-cached" => {
                    // A cached list bypasses PHP's whitelist; the port applies the whitelist when it checks.
                    cache_list(store, later(), json!(input["cache_domains"])).await;
                    let domains = app.resolve::<DisposableDomains>().await;
                    if expected["yopmail_disposable"] != json!(true) || domains.is_disposable("a@yopmail.com")
                    {
                        differs!(
                            fails,
                            "{id}: PHP {}, port {}",
                            expected["yopmail_disposable"],
                            domains.is_disposable("a@yopmail.com")
                        );
                    }
                    if set_of(&domains) != set(&strings(&input["cache_domains"])) {
                        differs!(fails, "{id}: the cached list is not the list in effect");
                    }
                }
                "cache-named-store" => {
                    cache_list(store, later(), json!(["from-secondary.example"])).await;
                    let domains = app.resolve::<DisposableDomains>().await;
                    if !domains.is_disposable("a@from-secondary.example") {
                        differs!(fails, "{id}: the named store's list is not in effect");
                    }
                    if expected["default_store_value"].is_null() && cached(None).await.is_some() {
                        differs!(fails, "{id}: the default store holds a list");
                    }
                }
                "storage-corrupt-json-error" => {
                    // PHP throws a `TypeError`; the port falls back to the bundled list.
                    if expected["error"] != json!("TypeError") {
                        differs!(fails, "{id}: PHP: {expected}");
                    }
                    let domains = app.resolve::<DisposableDomains>().await;
                    if domains.list_source() != ListSource::Bundled {
                        differs!(
                            fails,
                            "{id}: the port did not fall back: {:?}",
                            domains.list_source()
                        );
                    }
                }
                other => differs!(fails, "the adapter does not run `{other}`"),
            }
            fails
        })
        .await;
    finish(id, fails)
}

// ---- fetching and the command ----

/// PHP's test fetcher answers every source. This one answers each source with the domain its URL
/// names, so the stored list is PHP's, and it records every request it was given.
#[derive(Clone, Default)]
struct CustomFetcher {
    requests: Arc<Mutex<Vec<String>>>,
}

impl Fetcher for CustomFetcher {
    fn fetch(&self, request: FetchRequest<'_>) -> FetchFuture<'_> {
        let url = request.source().as_str().to_owned();
        self.requests.lock().unwrap().push(url.clone());
        let domain = url.rsplit('/').next().unwrap_or_default().to_owned();
        Box::pin(async move { Ok(format!(r#"["{domain}"]"#).into_bytes()) })
    }
}

/// What running the command left behind.
struct Run {
    exit_code: u8,
    output: String,
    /// The sources the custom fetcher was asked for, in order.
    requests: Vec<String>,
    storage: Option<BTreeSet<String>>,
    active: BTreeSet<String>,
}

#[laravel::test]
async fn fetching_and_the_command_match_php_except_where_the_port_differs_on_purpose() {
    let mut results = Vec::new();
    for (id, input, expected) in cases("fetcher_command") {
        let run = match input["op"].as_str().unwrap() {
            "fetcher_default" => run_fetcher_default(&id, &input, &expected).await,
            "command_update" => run_command(&id, &input, &expected).await,
            other => Err(format!("{id}: the adapter does not run `{other}`")),
        };
        results.push(run.map_err(|error| format!("fetcher_command #{error}")));
    }
    check(results);
}

async fn run_fetcher_default(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let scratch = Scratch::new();
    let app = application(&scratch, DisposableDomainsServiceProvider::new(), &[]);
    let domains = app.resolve::<DisposableDomains>().await;
    // PHP's `DefaultFetcher` reads any path or URL; the port reads files itself and fetches `https` URLs.
    let outcome = match input["source"].as_str().filter(|source| !source.is_empty()) {
        Some(path) => {
            let source = Source::parse(&root("cases").join(path).display().to_string())
                .map_err(|error| format!("{id}: {error}"))?;
            domains.fetch_sources(&LaravelFetcher, &[source]).await
        }
        None => domains.fetch_sources(&LaravelFetcher, &[]).await,
    };
    let (port_ok, port_domains, port_error) = match outcome {
        Ok(fetched) => (
            true,
            fetched
                .domains()
                .iter()
                .map(str::to_owned)
                .collect::<BTreeSet<_>>(),
            String::new(),
        ),
        Err(error) => (false, BTreeSet::new(), error.to_string()),
    };
    let mut fails = Vec::new();
    match id {
        "fetcher-default-valid-local" => {
            if expected["ok"] != json!(true)
                || !port_ok
                || port_domains != set(&strings(&expected["domains"]))
            {
                differs!(
                    fails,
                    "{id}: PHP {expected}, port {port_ok} {port_domains:?} {port_error}"
                );
            }
        }
        "fetcher-default-mixed-array" => {
            // PHP passes the number and the null along; the port refuses a list that is not all strings.
            if expected["ok"] != json!(true) {
                differs!(fails, "{id}: PHP now refuses the list: {expected}");
            }
            if port_ok || !port_error.contains("element 1 of the list is not a string") {
                differs!(fails, "{id}: port {port_ok} `{port_error}`");
            }
        }
        other => {
            let reason = match other {
                "fetcher-default-null-url" | "fetcher-default-empty-url" => "no source is configured",
                "fetcher-default-missing-file" => "could not be read",
                "fetcher-default-invalid-json" => "is not valid JSON",
                "fetcher-default-empty-array" => "holds no domain name",
                "fetcher-default-json-object" => "must be a JSON array",
                _ => "nothing",
            };
            if expected["ok"] != json!(false) {
                differs!(fails, "{id}: PHP {expected}");
            }
            if port_ok || !port_error.contains(reason) {
                differs!(fails, "{id}: port {port_ok} `{port_error}`, expected `{reason}`");
            }
        }
    }
    finish(id, fails)
}

async fn run_command(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let mut fails = Vec::new();
    let scratch = Scratch::new();
    // `sources/x.json` in a case is a file under the cases directory. PHP's custom fetcher takes
    // bare strings; the port's fetcher only sees `https` URLs, so those become URLs of their own.
    let sources: Vec<String> = match input.get("sources") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str())
            .map(|source| {
                if source.starts_with("sources/") {
                    root("cases").join(source).display().to_string()
                } else {
                    format!("https://custom.invalid/{source}")
                }
            })
            .collect(),
        Some(Value::String(text)) => vec![text.clone()],
        _ => Vec::new(),
    };
    let mut storage = scratch.storage();
    if input["unwritable_storage"].as_bool() == Some(true) {
        // PHP fails because the directory does not exist; the port creates it, so make the path impossible.
        scratch.file("blocker", "a file where a directory should be");
        storage = scratch.path().join("blocker/disposable_domains.json");
    }
    if input["storage_is_directory"].as_bool() == Some(true) {
        // The storage path is a directory, which neither PHP nor the port can write.
        storage = scratch.path().join("occupied/disposable_domains.json");
        fs::create_dir_all(&storage).unwrap();
    }
    if let Some(initial) = input.get("initial_storage") {
        fs::write(&storage, json!(initial).to_string()).unwrap();
    }
    // The sources come from the configuration, so an empty list stays empty.
    let envs = [("DISPOSABLE_EMAIL_STORAGE", storage.display().to_string())];
    let urls: Vec<String> = sources
        .iter()
        .filter(|source| source.starts_with("https://"))
        .cloned()
        .collect();
    let fetcher = CustomFetcher::default();
    let provider = match input["fetcher"].as_str() {
        Some("custom") => DisposableDomainsServiceProvider::new().fetcher(fetcher.clone()),
        Some("invalid") => {
            // PHP's command checks that the fetcher class implements the contract while it runs.
            // The port's provider takes a `Fetcher`, so an object that cannot fetch cannot be
            // given: nothing runs, and the case checks PHP's answer.
            let mut fails = Vec::new();
            if expected["exit_code"] != json!(1) || expected["storage_contents"] != json!(["keep.example"]) {
                differs!(fails, "{id}: PHP: {expected}");
            }
            if !strings(&expected["output_lines"])
                .iter()
                .any(|line| line.contains("should implement"))
            {
                differs!(
                    fails,
                    "{id}: PHP's output no longer names the contract: {expected}"
                );
            }
            return finish(id, fails);
        }
        _ => DisposableDomainsServiceProvider::new(),
    };
    let app = builder(&scratch, provider, &envs)
        .with_config(move |config, _| {
            config.section_mut::<DisposableDomainsConfig>().sources = sources;
        })
        .try_create()
        .map_err(|error| format!("{id}: the application did not start: {error}"))?;
    if let Err(error) = app.boot().await
        && id == "command-update-non-array-sources-fails"
        && expected["exit_code"] == json!(1)
        && error.to_string().contains("source 1 is not usable")
    {
        // PHP fails inside the command ("Source URLs should be defined in an array"); the port refuses to boot.
        return Ok(());
    }
    let active_before = set_of(&app.resolve::<DisposableDomains>().await);
    let run = app.command("disposable:update").await;
    let requests = fetcher.requests.lock().unwrap().clone();
    let active = set_of(&app.resolve::<DisposableDomains>().await);
    let port = Run {
        exit_code: run.exit_code(),
        output: format!("{}{}", run.output(), run.error_output()),
        requests,
        storage: fs::read_to_string(&storage)
            .ok()
            .map(|text| set(&strings(&serde_json::from_str::<Value>(&text).unwrap()))),
        active,
    };
    match id {
        "command-update-single-source"
        | "command-update-overwrites-existing-storage"
        | "command-update-multiple-sources-merged"
        | "command-update-custom-fetcher" => {
            let stored = set(&strings(&expected["storage_contents"]));
            if expected["exit_code"] != json!(0) || port.exit_code != 0 {
                differs!(
                    fails,
                    "{id}: PHP {}, port {}: {}",
                    expected["exit_code"],
                    port.exit_code,
                    port.output
                );
            }
            // The same lines, in the same order, and nothing else.
            let lines: Vec<String> = port
                .output
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect();
            if lines != strings(&expected["output_lines"]) {
                differs!(
                    fails,
                    "{id}: PHP {:?}, port {:?}",
                    expected["output_lines"],
                    lines
                );
            }
            // The custom fetcher was asked for every source once, in order.
            if id == "command-update-custom-fetcher" && port.requests != urls {
                differs!(fails, "{id}: asked for {:?}, not {urls:?}", port.requests);
            }
            // PHP keeps duplicates and the order of the sources; the port stores the list sorted and unique.
            if port.storage.as_ref() != Some(&stored) || port.active != stored {
                differs!(
                    fails,
                    "{id}: PHP {stored:?}, file {:?}, list {:?}",
                    port.storage,
                    port.active
                );
            }
            if id == "command-update-single-source"
                && (expected["description"] != DESCRIPTION || expected["storage_exists"] != json!(true))
            {
                differs!(fails, "{id}: PHP: {expected}");
            }
        }
        "command-update-fetch-failure-preserves-storage"
        | "command-update-second-source-fails-preserves-storage" => {
            // PHP's fetcher throws and the command stops; the stored list stays.
            if expected["storage_contents"] != json!(["keep.example"]) || port.exit_code != 1 {
                differs!(
                    fails,
                    "{id}: PHP {expected}, port {}: {}",
                    port.exit_code,
                    port.output
                );
            }
            if port.storage.as_ref() != Some(&set(&["keep.example".to_owned()])) {
                differs!(fails, "{id}: the stored list changed: {:?}", port.storage);
            }
            if port.active != active_before {
                differs!(fails, "{id}: the list in effect changed after the fetch failed");
            }
        }
        "command-update-empty-sources-no-legacy" => {
            // PHP stores an empty list, after which every address passes; the port refuses.
            if expected["exit_code"] != json!(0) || expected["storage_contents"] != json!([]) {
                differs!(fails, "{id}: PHP {expected}");
            }
            if port.exit_code != 1
                || port.storage.is_some()
                || !port.output.contains("no source is configured")
            {
                differs!(
                    fails,
                    "{id}: port {}, file {:?}: {}",
                    port.exit_code,
                    port.storage,
                    port.output
                );
            }
        }
        "command-update-legacy-source-fallback" => {
            // PHP reads the legacy `source` key when `sources` is empty; the port only knows `sources`.
            if expected["exit_code"] != json!(0) {
                differs!(fails, "{id}: PHP: {expected}");
            }
            let env = Env::from_iter([(
                "DISPOSABLE_EMAIL_SOURCE",
                "https://lists.example.com/domains.json",
            )]);
            let config = DisposableDomainsConfig::from_env(&env);
            if config.sources != [DEFAULT_SOURCE] {
                differs!(
                    fails,
                    "{id}: the legacy variable changed the sources: {:?}",
                    config.sources
                );
            }
        }
        "command-update-unwritable-storage-fails" | "command-update-storage-is-a-directory-fails" => {
            if expected["exit_code"] != json!(1) || port.exit_code != 1 || port.storage.is_some() {
                differs!(
                    fails,
                    "{id}: PHP {}, port {}, file {:?}",
                    expected["exit_code"],
                    port.exit_code,
                    port.storage
                );
            }
            if port.active != active_before {
                differs!(fails, "{id}: the list in effect changed after the write failed");
            }
            // PHP has its own line for it; the port prints the storage error.
            if !strings(&expected["output_lines"])
                .iter()
                .any(|line| line.contains("Could not write to storage"))
            {
                differs!(fails, "{id}: PHP's output no longer says so: {expected}");
            }
            if !port.output.contains("Saving response to storage...")
                || !port.output.contains("could not be written")
            {
                differs!(fails, "{id}: {}", port.output);
            }
        }
        other => differs!(fails, "the adapter does not run `{other}`"),
    }
    finish(id, fails)
}
