//! The core against the fixtures that PHP generated: every case of the `matching` and `mx`
//! groups runs here as it ran through `propaganistas/laravel-disposable-email` 3.0.1, and each
//! answer is compared with PHP's. Where the port differs on purpose, an override says what it
//! answers, and the test also checks that PHP's fixture records the other answer.
#![cfg(feature = "bundled-domains")]
// Everything here is test code; `clippy.toml` only exempts `#[test]` functions from the unwrapping lints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel_rust_disposable_domains_core::{
    DisposableDomains, Domains, MxError, MxFuture, MxResolver, bundled,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn group(name: &str) -> Vec<(String, String, Value, Value)> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../conformance/fixtures/{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let group: Value =
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    group["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            (
                name.to_owned(),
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

/// The strings of a JSON array; none when the field is missing.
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

fn flag(input: &Value, name: &str) -> bool {
    input[name].as_bool().unwrap_or(false)
}

/// A service as the case configures PHP's: the bundled list unless the case stores its own, with
/// PHP's `include_subdomains` and `whitelist`.
fn builder(input: &Value, resolver: impl MxResolver) -> laravel_rust_disposable_domains_core::Builder {
    let builder = DisposableDomains::builder()
        .include_subdomains(flag(input, "include_subdomains"))
        .whitelist(strings(&input["whitelist"]))
        .mx_resolver(resolver);
    match input.get("storage_domains") {
        Some(domains) => builder.domains(Domains::new(strings(domains))),
        None => builder,
    }
}

/// Answers to MX lookups by domain, with a count of the lookups.
#[derive(Clone, Default)]
struct Resolver {
    targets: BTreeMap<String, Vec<String>>,
    calls: Arc<AtomicUsize>,
}

impl Resolver {
    /// From the case's records, as PHP's resolver closure returns them: only MX records with a
    /// target count, and the target as written.
    fn from_case(input: &Value) -> Self {
        let empty = serde_json::Map::new();
        let targets = input["mx_records"]
            .as_object()
            .unwrap_or(&empty)
            .iter()
            .map(|(domain, records)| {
                (
                    domain.clone(),
                    records
                        .as_array()
                        .map(|records| mx_targets(records))
                        .unwrap_or_default(),
                )
            })
            .collect();
        Self {
            targets,
            calls: Arc::default(),
        }
    }

    /// The same targets for every domain.
    fn every(targets: &[&str]) -> Self {
        Self {
            targets: BTreeMap::new(),
            calls: Arc::default(),
        }
        .with("*", targets)
    }

    fn with(mut self, domain: &str, targets: &[&str]) -> Self {
        self.targets.insert(
            domain.to_owned(),
            targets.iter().map(|target| (*target).to_owned()).collect(),
        );
        self
    }
}

impl MxResolver for Resolver {
    fn mx_hosts(&self, domain: String) -> MxFuture {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let targets = self
            .targets
            .get(&domain)
            .or_else(|| self.targets.get("*"))
            .cloned()
            .unwrap_or_default();
        Box::pin(async move { Ok(targets) })
    }
}

/// What the port answers where it differs from PHP on purpose, for `is_disposable`,
/// `is_not_disposable` and `is_indisposable`. `None` keeps PHP's answer.
fn overrides(id: &str) -> [Option<bool>; 3] {
    let yes = [Some(true), Some(false), Some(false)];
    let no = [Some(false), Some(true), Some(true)];
    match id {
        // PHP splits at the first `@`, so the quoted local part hides the domain.
        "matching-quoted-at-in-local-part" => yes,
        // PHP only lowercases, so the Unicode spelling is not the listed punycode name.
        "matching-unicode-idn-equivalent" => yes,
        // PHP does not remove the root dot.
        "matching-trailing-dot-domain" => yes,
        // PHP treats the domain `0` as missing.
        "matching-domain-zero-falsy" => yes,
        // The whitelist always wins; PHP still rejects the whitelisted subdomain through its parent.
        "matching-whitelist-child-with-listed-parent" => no,
        // PHP compares whitelist entries as written, so `YOPMAIL.COM` whitelists nothing.
        "matching-whitelist-uppercase-entry" => no,
        _ => [None, None, None],
    }
}

/// Same for MX inspection: `is_disposable` without MX, with MX, `is_not_disposable` with MX and
/// `is_indisposable` with MX.
fn mx_overrides(id: &str) -> [Option<bool>; 4] {
    match id {
        // PHP deduplicates the target against the domain and then skips the parent walk.
        "mx-same-host-as-email-domain-include-subdomains-false" => {
            [None, Some(true), Some(false), Some(false)]
        }
        // The whitelist always wins; PHP still rejects the whitelisted domain through its exchanger.
        "mx-whitelisted-email-with-disposable-mx" => [None, Some(false), Some(true), Some(true)],
        _ => [None, None, None, None],
    }
}

/// Compares one answer with PHP's, or with the port's documented answer when there is one.
fn compare(id: &str, field: &str, php: Value, rust: bool, intended: Option<bool>) -> Result<(), String> {
    let php = php
        .as_bool()
        .unwrap_or_else(|| panic!("{id}: `{field}` is not a boolean in the fixture"));
    match intended {
        None if rust == php => Ok(()),
        None => Err(format!("{id}: {field}: PHP {php}, port {rust}")),
        Some(intended) if rust == intended && php != intended => Ok(()),
        Some(intended) => Err(format!(
            "{id}: {field}: PHP {php}, port {rust}; the documented difference is {intended} against PHP"
        )),
    }
}

fn all<const N: usize>(
    id: &str,
    expected: &Value,
    answers: [(&str, bool, Option<bool>); N],
) -> Result<(), String> {
    answers
        .into_iter()
        .try_for_each(|(field, rust, intended)| compare(id, field, expected[field].clone(), rust, intended))
}

/// The targets of the MX records that have one, as PHP's `mxTargets()` reads them.
fn mx_targets(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .filter(|record| {
            record["type"] == "MX" && record["target"].as_str().is_some_and(|target| !target.is_empty())
        })
        .filter_map(|record| record["target"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn matching_matches_php_except_where_the_port_differs_on_purpose() {
    let results = group("matching")
        .into_iter()
        .map(|(group, id, input, expected)| {
            run_matching(&id, &input, &expected).map_err(|e| format!("{group} #{e}"))
        })
        .collect();
    check(results);
}

fn run_matching(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    match input["op"].as_str().unwrap() {
        "bundled_summary" => {
            let provenance: Value = serde_json::from_str(include_str!("../data/PROVENANCE.json")).unwrap();
            let domains = bundled::domains();
            let mut failures = Vec::new();
            if expected["count"].as_u64() != Some(bundled::COUNT as u64) {
                failures.push(format!(
                    "count: PHP {}, port {}",
                    expected["count"],
                    bundled::COUNT
                ));
            }
            if expected["sha256"] != provenance["source"]["sha256"] {
                failures.push(format!(
                    "sha256: PHP {}, port {}",
                    expected["sha256"], provenance["source"]["sha256"]
                ));
            }
            for (field, listed) in [
                ("contains_yopmail", "yopmail.com"),
                ("contains_mailinator", "mailinator.com"),
                ("contains_mail_mailinator", "mail.mailinator.com"),
                ("contains_punycode_yahoo", "account.xn--yaho-sqa.com"),
                ("contains_gmail", "gmail.com"),
            ] {
                if expected[field].as_bool() != Some(domains.contains(listed)) {
                    failures.push(format!(
                        "{field}: PHP {}, port {}",
                        expected[field],
                        domains.contains(listed)
                    ));
                }
            }
            if failures.is_empty() {
                Ok(())
            } else {
                Err(format!("{id}: {}", failures.join("; ")))
            }
        }
        "check_email" => {
            let disposable = builder(input, Resolver::default()).build().unwrap();
            let email = input["email"].as_str().unwrap();
            let [yes, no, alias] = overrides(id);
            all(
                id,
                expected,
                [
                    ("is_disposable", disposable.is_disposable(email), yes),
                    ("is_not_disposable", disposable.is_not_disposable(email), no),
                    ("is_indisposable", disposable.is_indisposable(email), alias),
                ],
            )
        }
        "get_domains_filtered" => {
            // PHP's `getDomains()` is the list without the whitelisted entries. The port's
            // `domains()` is the list as it came, whitelist included: the whitelist is applied
            // when an address is checked. So the port's answer differs from PHP's on purpose.
            let disposable = builder(input, Resolver::default()).build().unwrap();
            let port: BTreeSet<String> = disposable.domains().iter().map(str::to_owned).collect();
            let listed: BTreeSet<String> = strings(&input["storage_domains"]).into_iter().collect();
            let whitelist: BTreeSet<String> = strings(&input["whitelist"]).into_iter().collect();
            let php: BTreeSet<String> = strings(&expected["domains"]).into_iter().collect();
            // PHP left the whitelisted entries out, and only those.
            let without_whitelist: BTreeSet<String> = listed.difference(&whitelist).cloned().collect();
            let mut failures = Vec::new();
            if port != listed {
                failures.push(format!("the list in effect is not the stored list: {port:?}"));
            }
            if php != without_whitelist || without_whitelist.len() == listed.len() {
                failures.push(format!("PHP {php:?}, stored {listed:?}, whitelist {whitelist:?}"));
            }
            for domain in &whitelist {
                if disposable.is_disposable(&format!("a@{domain}")) {
                    failures.push(format!("{domain} is disposable"));
                }
            }
            if failures.is_empty() {
                Ok(())
            } else {
                Err(format!("{id}: {}", failures.join("; ")))
            }
        }
        other => Err(format!("{id}: the core does not run `{other}`")),
    }
}

#[tokio::test]
async fn mx_inspection_matches_php_except_where_the_port_differs_on_purpose() {
    let mut results = Vec::new();
    for (group, id, input, expected) in group("mx") {
        let run = match input["op"].as_str().unwrap() {
            "check_mx" => run_mx(&id, &input, &expected).await,
            "mx_memoization" => run_mx_memoization(&id, &expected).await,
            other => Err(format!("{id}: the core does not run `{other}`")),
        };
        results.push(run.map_err(|error| format!("{group} #{error}")));
    }
    check(results);
}

async fn run_mx(id: &str, input: &Value, expected: &Value) -> Result<(), String> {
    let disposable = builder(input, Resolver::from_case(input)).build().unwrap();
    let email = input["email"].as_str().unwrap();
    let [without, with, not_with, indisposable_with] = mx_overrides(id);
    // Each answer comes from the method PHP has, not from the opposite of another answer.
    let answer = |result: Result<bool, MxError>| result.map_err(|error| format!("{id}: {error}"));
    let with_mx = answer(disposable.is_disposable_with_mx(email).await)?;
    let not_with_mx = answer(disposable.is_not_disposable_with_mx(email).await)?;
    let indisposable_with_mx = answer(disposable.is_indisposable_with_mx(email).await)?;
    all(
        id,
        expected,
        [
            (
                "is_disposable_without_mx",
                disposable.is_disposable(email),
                without,
            ),
            ("is_disposable_with_mx", with_mx, with),
            ("is_not_disposable_with_mx", not_with_mx, not_with),
            ("is_indisposable_with_mx", indisposable_with_mx, indisposable_with),
        ],
    )
}

async fn run_mx_memoization(id: &str, expected: &Value) -> Result<(), String> {
    let first = Resolver::every(&["mx.yopmail.com"]);
    let disposable = DisposableDomains::builder()
        .domains(Domains::new(["yopmail.com"]))
        .mx_resolver(first.clone())
        .build()
        .unwrap();
    let answers = [
        (
            "first",
            disposable.is_disposable_with_mx("a@memo.example").await.unwrap(),
        ),
        (
            "second",
            disposable.is_disposable_with_mx("b@memo.example").await.unwrap(),
        ),
    ];
    // PHP's `setMxResolver` starts with no remembered targets; here that is a new service.
    let second = Resolver::every(&["mx.clean.example"]);
    let reset = DisposableDomains::builder()
        .domains(Domains::new(["yopmail.com"]))
        .mx_resolver(second.clone())
        .build()
        .unwrap();
    let after_reset = reset.is_disposable_with_mx("a@memo.example").await.unwrap();
    let counts = [
        ("calls_before_reset", first.calls.load(Ordering::SeqCst)),
        ("calls_after_reset", second.calls.load(Ordering::SeqCst)),
    ];
    let mut failures = Vec::new();
    for (field, answer) in answers {
        if expected[field].as_bool() != Some(answer) {
            failures.push(format!("{field}: PHP {}, port {answer}", expected[field]));
        }
    }
    if expected["after_reset"].as_bool() != Some(after_reset) {
        failures.push(format!(
            "after_reset: PHP {}, port {after_reset}",
            expected["after_reset"]
        ));
    }
    for (field, count) in counts {
        if expected[field].as_u64() != Some(count as u64) {
            failures.push(format!("{field}: PHP {}, port {count}", expected[field]));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{id}: {}", failures.join("; ")))
    }
}

#[test]
fn the_fixtures_are_what_the_manifest_records() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fixtures/manifest.json");
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut total = 0;
    for entry in manifest["groups"].as_array().unwrap() {
        let text = std::fs::read_to_string(path.with_file_name(entry["file"].as_str().unwrap())).unwrap();
        let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
        assert_eq!(
            digest,
            entry["sha256"].as_str().unwrap(),
            "{} differs from the manifest",
            entry["file"]
        );
        assert!(
            text.ends_with('\n') && !text.ends_with("\n\n"),
            "{} does not end with one newline",
            entry["file"]
        );
        total += entry["count"].as_u64().unwrap();
    }
    assert_eq!(total, manifest["count"].as_u64().unwrap());
    assert_eq!(manifest["php"], "8.5.12");
    assert_eq!(
        manifest["packages"]["propaganistas/laravel-disposable-email"],
        "3.0.1"
    );
}
