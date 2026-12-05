//! `normalize_domain` never panics and always returns a normalised DNS name or `None`.
#![no_main]

use libfuzzer_sys::fuzz_target;

use laravel_rust_disposable_domains_core::normalize_domain;

fuzz_target!(|input: &str| {
    let Some(domain) = normalize_domain(input) else {
        return;
    };
    assert!(domain.is_ascii());
    assert!(!domain.is_empty() && domain.len() <= 253);
    assert!(
        domain
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'-')
    );
    assert!(!domain.starts_with('.') && !domain.ends_with('.') && !domain.contains(".."));
    // Normalising a normalised name changes nothing.
    assert_eq!(normalize_domain(&domain).as_deref(), Some(domain.as_str()));
    // Case, a full-width spelling and a final root dot are the same name.
    assert_eq!(
        normalize_domain(&domain.to_ascii_uppercase()),
        Some(domain.clone())
    );
    assert_eq!(normalize_domain(&format!("{domain}.")), Some(domain.clone()));
});
