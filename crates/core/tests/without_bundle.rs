//! The crate built without the bundled list.
#![cfg(not(feature = "bundled-domains"))]
// Everything here is test code; `clippy.toml` only exempts `#[test]` functions from the unwrapping lints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel_rust_disposable_domains_core::{BuildError, DisposableDomains, ListSource, StorageError};

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "laravel-rust-disposable-domains-nobundle-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory.join("disposable_domains.json"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

#[test]
fn without_a_list_the_service_starts_empty() {
    let disposable = DisposableDomains::bundled();
    assert!(disposable.is_empty());
    assert_eq!(disposable.list_source(), ListSource::Empty);
    assert!(!disposable.is_disposable("example@yopmail.com"));
    assert_eq!(disposable.updated_at(), None);
}

#[test]
fn the_storage_file_is_the_only_source_of_domains() {
    let scratch = Scratch::new();
    let storage = scratch.0.clone();
    std::fs::write(&storage, r#"["custom.example"]"#).unwrap();

    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .build()
        .unwrap();
    assert_eq!(disposable.list_source(), ListSource::Storage(storage.clone()));
    assert!(disposable.is_disposable("example@custom.example"));

    std::fs::write(&storage, "{corrupt json").unwrap();
    let error = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .build()
        .unwrap_err();
    assert!(
        matches!(error, BuildError::Storage(StorageError::Invalid { .. })),
        "{error}"
    );

    std::fs::write(&storage, r#"["custom.example"]"#).unwrap();
    let disposable = DisposableDomains::builder()
        .without_mx()
        .storage(&storage)
        .build()
        .unwrap();
    std::fs::remove_file(&storage).unwrap();
    disposable.flush_storage().unwrap();
    // With nothing else to load, a reload keeps the list in effect.
    assert_eq!(disposable.reload().unwrap(), ListSource::Storage(storage));
    assert!(disposable.is_disposable("example@custom.example"));
}
