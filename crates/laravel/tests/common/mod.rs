//! Shared test setup: an application with the provider and a scratch directory for its storage file.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::foundation::{Application, ApplicationBuilder};
use laravel_rust_disposable_domains::DisposableDomainsServiceProvider;

/// A directory that removes itself, holding the application's storage file and its sources.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "laravel-rust-disposable-domains-adapter-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    /// The path the application uses as its storage file.
    pub fn storage(&self) -> PathBuf {
        self.0.join("disposable_domains.json")
    }

    /// The scratch directory itself.
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    /// A file with `contents` in the scratch directory, as a path for the sources.
    pub fn file(&self, name: &str, contents: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, contents).unwrap();
        path.display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An application with `provider` and its storage file in `scratch`. Its sources point at a file
/// that does not exist, so nothing reaches the network unless a test sets its own sources. Add
/// environment variables and routes, then call `create`.
pub fn configure(scratch: &Scratch, provider: DisposableDomainsServiceProvider) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            (
                "DISPOSABLE_EMAIL_STORAGE",
                scratch.storage().display().to_string(),
            ),
            (
                "DISPOSABLE_EMAIL_SOURCES",
                "/nonexistent/laravel-rust-disposable-domains-test-list.json".to_owned(),
            ),
        ])
        .with_providers(move |providers| {
            providers.add(provider);
        })
}
