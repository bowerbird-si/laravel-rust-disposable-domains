//! The domain list bundled by propaganistas/laravel-disposable-email 3.0.1.
//!
//! Source: `domains.json` of
//! [Propaganistas/Laravel-Disposable-Email](https://github.com/Propaganistas/Laravel-Disposable-Email)
//! at commit `c122db2140a329a63b1d4f1d6ac02c7870b0d750` (MIT), which is the list of
//! [disposable/disposable-email-domains](https://github.com/disposable/disposable-email-domains)
//! at commit `c1eff2e77919a7adaf1fcdd814e6f133fba092f8` (MIT). Their licence notices are in
//! `NOTICE`, and the list's own licence file is copied next to the data, in
//! `data/LICENSE-disposable-email-domains.txt`. `scripts/generate_domains.py` generates
//! `data/domains.json.gz` from that file and records the hashes in `data/PROVENANCE.json`; never
//! edit them by hand.

use std::io::Read;
use std::sync::LazyLock;

use flate2::read::GzDecoder;

use crate::list::Domains;
use crate::service::{ListSource, State};
use crate::storage::FileState;

static GZIP: &[u8] = include_bytes!("../data/domains.json.gz");

/// The number of domain names in the bundled list.
pub const COUNT: usize = 109_388;
/// The date of the list, the day its source was last updated: `YYYY-MM-DD`.
pub const UPDATED: &str = "2026-12-01";
/// When the source of the list was last updated, in milliseconds since the Unix epoch.
pub const UPDATED_AT: i64 = 1_796_105_642_000;
/// The SHA-256 of the decompressed list, as lowercase hexadecimal.
pub const SHA256: &str = "5d14a1651edacad3d56d04f040545eadf6e6d97b4148f591a06b57299824a359";

static DOMAINS: LazyLock<Domains> = LazyLock::new(|| {
    let mut text = String::new();
    if let Err(error) = GzDecoder::new(GZIP).read_to_string(&mut text) {
        tracing::error!(%error, "the bundled disposable domain list could not be decompressed");
        return Domains::default();
    }
    match Domains::parse_lines(&text) {
        Ok((domains, _)) => domains,
        Err(error) => {
            tracing::error!(%error, "the bundled disposable domain list could not be parsed");
            Domains::default()
        }
    }
});

/// The bundled list: the domains of disposable email services that
/// propaganistas/laravel-disposable-email 3.0.1 ships with. PHP loads it when the storage file
/// does not exist.
///
/// ```
/// use laravel_rust_disposable_domains_core::bundled;
///
/// let domains = bundled::domains();
///
/// assert_eq!(domains.len(), bundled::COUNT);
/// assert!(domains.contains("yopmail.com"));
/// assert!(domains.contains("mailinator.com"));
/// assert!(!domains.contains("gmail.com"));
/// ```
#[must_use]
pub fn domains() -> Domains {
    DOMAINS.clone()
}

pub(crate) fn snapshot() -> Option<State> {
    let domains = domains();
    (!domains.is_empty()).then_some(State {
        domains,
        updated_at: Some(UPDATED_AT),
        source: ListSource::Bundled,
        file: FileState::Unknown,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use sha2::{Digest, Sha256};

    use super::*;

    /// The committed bundle is what `scripts/generate_domains.py` wrote for the pinned source.
    #[test]
    fn bundle_is_the_generated_list() {
        let mut text = String::new();
        GzDecoder::new(GZIP).read_to_string(&mut text).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(text.as_bytes())), SHA256);
        assert_eq!(text.lines().count(), COUNT);
    }

    #[test]
    fn every_domain_is_normalised_lowercase_and_unique() {
        let domains = domains();
        let mut sorted: Vec<&str> = domains.iter().collect();
        sorted.sort_unstable();
        let unique: HashSet<&str> = sorted.iter().copied().collect();
        assert_eq!(unique.len(), COUNT);
        for domain in sorted {
            assert_eq!(domain, domain.to_ascii_lowercase(), "{domain}");
            assert_eq!(
                crate::normalize_domain(domain).as_deref(),
                Some(domain),
                "{domain}"
            );
        }
    }

    #[test]
    fn knows_the_services_the_php_tests_use() {
        let domains = domains();
        for listed in [
            "yopmail.com",
            "mailinator.com",
            "mail.mailinator.com",
            "account.xn--yaho-sqa.com",
        ] {
            assert!(domains.contains(listed), "{listed}");
        }
        for clean in [
            "gmail.com",
            "subdomain.mailinator.com",
            "subdomainmailinator.com",
            "example.com",
        ] {
            assert!(!domains.contains(clean), "{clean}");
        }
        assert_eq!(UPDATED_AT, 1_796_105_642_000);
    }

    /// The list's licence ships with the data, as its text asks, and `NOTICE` quotes it exactly.
    #[test]
    fn the_licence_of_the_list_is_shipped_with_it() {
        const LICENCE: &str = include_str!("../data/LICENSE-disposable-email-domains.txt");
        const NOTICE: &str = include_str!("../NOTICE");

        let output = std::process::Command::new(env!("CARGO"))
            .args(["package", "--list", "--offline", "--allow-dirty"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let files = String::from_utf8(output.stdout).unwrap();
        for path in [
            "NOTICE",
            "data/LICENSE-disposable-email-domains.txt",
            "data/domains.json.gz",
        ] {
            assert!(
                files.lines().any(|file| file == path),
                "{path} is missing from the package"
            );
        }

        assert!(LICENCE.starts_with("MIT License\n\nCopyright (c) 2017 Andrei Simionescu\n"));
        assert!(
            NOTICE.contains(LICENCE),
            "NOTICE and the shipped licence file differ"
        );
    }
}
