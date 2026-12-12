//! The `Indisposable` rule through the framework's validation, in a route.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use laravel::testing::prelude::*;
use laravel::validation::Valid;
use laravel_rust_disposable_domains::testing::StaticMxResolver;
use laravel_rust_disposable_domains::{DisposableDomainsServiceProvider, Indisposable};
use serde_json::json;

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(required, email, Indisposable::new())]
    email: String,
}

async fn signup(Valid(form): Valid<Signup>) -> String {
    format!("signed up {}", form.email)
}

#[laravel::input]
#[validate(anyone)]
struct WithWorkEmail {
    #[validate(required, email, Indisposable::new().message("Use a permanent address."))]
    email: String,
    #[validate(email, Indisposable::with_mx())]
    work_email: Option<String>,
}

async fn work(Valid(form): Valid<WithWorkEmail>) -> String {
    format!("{} / {}", form.email, form.work_email.unwrap_or_default())
}

fn routes(scratch: &common::Scratch, provider: DisposableDomainsServiceProvider) -> laravel::Application {
    common::configure(scratch, provider)
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/signup", signup);
                route.post("/work", work);
            });
        })
        .create()
}

#[laravel::test]
async fn a_disposable_address_is_rejected_with_the_message() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    app.post("/signup")
        .json(json!({ "email": "someone@yopmail.com" }))
        .await
        .assert_status(422)
        .assert_invalid_messages(&[("email", "Disposable email addresses are not allowed.")]);
}

#[laravel::test]
async fn a_permanent_address_passes() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    app.post("/signup")
        .json(json!({ "email": "someone@gmail.com" }))
        .await
        .assert_ok()
        .assert_see("signed up someone@gmail.com");
}

#[laravel::test]
async fn a_value_that_is_not_an_email_fails() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    // PHP's own test: an array value fails with the `email` rule's message. The framework reads
    // the field as a string and checks `required` first, so those fail with their own messages.
    for (value, message) in [
        (json!(["array-value"]), "must be a string"),
        (json!(12345), "must be a string"),
        (json!(null), "required"),
    ] {
        app.post("/signup")
            .json(json!({ "email": value }))
            .await
            .assert_invalid_messages(&[("email", message)]);
    }
    for value in [json!("not-an-email"), json!("someone@yopmail.com.")] {
        app.post("/signup")
            .json(json!({ "email": value }))
            .await
            .assert_invalid_messages(&[("email", "must be a valid email address")]);
    }
    app.post("/signup")
        .json(json!({}))
        .await
        .assert_invalid_messages(&[("email", "required")]);
}

#[laravel::test]
async fn spellings_php_misses_are_rejected() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    for email in [
        "\"a@b\"@yopmail.com".to_owned(),
        "someone@account.yahóo.com".to_owned(),
        "someone@ｙｏｐｍａｉｌ.com".to_owned(),
    ] {
        app.post("/signup")
            .json(json!({ "email": email }))
            .await
            .assert_invalid_messages(&[("email", "Disposable email addresses are not allowed.")]);
    }
}

#[laravel::test]
async fn a_custom_message_replaces_only_the_disposable_message() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    app.post("/work")
        .json(json!({ "email": "someone@yopmail.com", "work_email": null }))
        .await
        .assert_invalid_messages(&[("email", "Use a permanent address.")]);
    app.post("/work")
        .json(json!({ "email": "not-an-email", "work_email": null }))
        .await
        .assert_invalid_messages(&[("email", "must be a valid email address")]);
}

#[laravel::test]
async fn mx_inspection_rejects_a_front_domain_through_its_mail_exchanger() {
    let scratch = common::Scratch::new();
    // PHP's own test: a front domain whose mail exchanger is a listed subdomain.
    let resolver = StaticMxResolver::new().with("front-domain.example", ["mail.mailinator.com"]);
    let app = routes(
        &scratch,
        DisposableDomainsServiceProvider::new().mx_resolver(resolver),
    );

    // The list alone does not know the front domain.
    app.post("/work")
        .json(json!({ "email": "someone@gmail.com", "work_email": "someone@front-domain.example" }))
        .await
        .assert_invalid_messages(&[("work_email", "Disposable email addresses are not allowed.")]);
    app.post("/work")
        .json(json!({ "email": "someone@gmail.com", "work_email": "someone@example.org" }))
        .await
        .assert_ok();
}

#[laravel::test]
async fn an_address_whose_domain_the_service_cannot_read_is_rejected_not_passed() {
    let scratch = common::Scratch::new();
    let app = routes(&scratch, DisposableDomainsServiceProvider::new());

    // The `email` rule accepts both spellings: IDNA drops soft hyphens. The first is the listed
    // domain, and is rejected as disposable.
    let within = format!("someone@yopmail\u{ad}.com{}", "\u{ad}".repeat(2000));
    app.post("/signup")
        .json(json!({ "email": within }))
        .await
        .assert_invalid_messages(&[("email", "Disposable email addresses are not allowed.")]);
    // The second is too long for the service to read as a name. The rule never passes an address
    // it cannot judge: it fails with the `email` rule's message.
    let beyond = format!("a@yopmail\u{ad}.com{}", "\u{ad}".repeat(2042));
    assert_eq!(beyond.rsplit_once('@').unwrap().1.len(), 4097);
    app.post("/signup")
        .json(json!({ "email": beyond }))
        .await
        .assert_invalid_messages(&[("email", "must be a valid email address")]);
    app.post("/work")
        .json(json!({ "email": "someone@gmail.com", "work_email": beyond }))
        .await
        .assert_invalid_messages(&[("work_email", "must be a valid email address")]);
    // A label that starts with a hyphen is not a DNS name either.
    app.post("/signup")
        .json(json!({ "email": "someone@-mail.yopmail.com" }))
        .await
        .assert_invalid_messages(&[("email", "must be a valid email address")]);
}
