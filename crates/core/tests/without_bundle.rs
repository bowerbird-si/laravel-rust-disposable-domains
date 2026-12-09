//! The crate built without the bundled list.
#![cfg(not(feature = "bundled-domains"))]
// Everything here is test code; `clippy.toml` only exempts `#[test]` functions from the unwrapping lints.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use laravel_rust_disposable_domains_core::{
    BuildError, DisposableDomains, Domains, ListSnapshot, ListSource, StorageError,
};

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

#[test]
fn with_no_list_loaded_any_list_the_service_accepts_is_adopted() {
    let disposable = DisposableDomains::bundled();
    // Nothing is loaded, so even a list without a date is better than no list.
    let undated = ListSnapshot::new(Domains::new(["yopmail.com"]), None, ListSource::Cache);
    assert!(disposable.adopt(undated.clone()).unwrap());
    assert_eq!(disposable.snapshot(), undated);
    assert!(disposable.is_disposable("example@yopmail.com"));

    // Once a list is loaded, a list without a date never replaces it.
    let other = ListSnapshot::new(Domains::new(["other.example"]), None, ListSource::Cache);
    assert!(!disposable.adopt(other).unwrap());
    assert!(!disposable.is_disposable("example@other.example"));
}

#[test]
fn a_storage_path_that_cannot_be_a_file_is_an_error() {
    let scratch = Scratch::new();
    // A directory where the storage file should be, away from the path the other tests use.
    let storage = scratch.0.with_file_name("a-directory/disposable_domains.json");
    std::fs::create_dir_all(&storage).unwrap();

    // A directory where the storage file should be is not "no file": without the bundled list
    // the service does not start, rather than start with nothing blocked.
    let error = DisposableDomains::builder()
        .without_mx()
        .storage(storage)
        .build()
        .unwrap_err();
    assert!(
        matches!(&error, BuildError::Storage(StorageError::Read { source, .. }) if source.kind() == std::io::ErrorKind::InvalidInput),
        "{error}"
    );
}
