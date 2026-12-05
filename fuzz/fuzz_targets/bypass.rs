//! No spelling of a listed domain gets an address past the rule.
//!
//! The fuzz input picks a domain from the bundled list, a local part (quoted or not, holding an
//! `@` or not) and a set of spelling changes: upper case, full-width letters and dots, a final
//! root dot, and the Unicode form of a punycode name. Whatever it picks, the address is
//! disposable, and the same local part on an unlisted domain is not.
#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;

use laravel_rust_disposable_domains_core::{DisposableDomains, Domains, bundled};

static BUNDLED: LazyLock<Domains> = LazyLock::new(bundled::domains);
static SERVICE: LazyLock<DisposableDomains> = LazyLock::new(DisposableDomains::bundled);
static NAMES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut names: Vec<&'static str> = BUNDLED.iter().collect();
    names.sort_unstable();
    names
});

/// What a local part is built from, so an unquoted one is still a valid local part.
const SAFE: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789._%+-";

fuzz_target!(|input: (&[u8], &[u8])| {
    let (selector, noise) = input;
    let names = &*NAMES;
    if names.is_empty() {
        return;
    }
    let (mut index, mut flags) = (0usize, 0u8);
    for byte in selector {
        index = (index * 31 + usize::from(*byte)) % names.len();
        flags ^= *byte;
    }
    let listed = names[index];

    let text: String = noise
        .iter()
        .take(32)
        .map(|byte| char::from(SAFE[usize::from(*byte) % SAFE.len()]))
        .collect();
    // A quoted local part may hold an `@`: the domain is still the part after the last one.
    let local = if flags & 1 == 0 {
        text
    } else {
        format!("\"{text}@{text}\"")
    };

    for domain in spellings(listed, flags) {
        assert!(
            SERVICE.is_disposable(&format!("{local}@{domain}")),
            "{local}@{domain} ({listed}) passes"
        );
        assert!(
            !SERVICE.is_disposable(&format!("{local}@{domain}.invalid")),
            "{local}@{domain}.invalid is disposable"
        );
    }
});

/// The domain as listed, then the spellings the flags select.
fn spellings(listed: &str, flags: u8) -> Vec<String> {
    let mut spellings = vec![listed.to_owned()];
    let mut spelled = listed.to_owned();
    if flags & 2 != 0 {
        spelled = spelled.to_ascii_uppercase();
    }
    if flags & 4 != 0 {
        spelled = full_width(&spelled);
    }
    if flags & 8 != 0 {
        spelled.push('.');
    }
    if spelled != listed {
        spellings.push(spelled);
    }
    if flags & 16 != 0 {
        let (unicode, errors) = idna::domain_to_unicode(listed);
        if errors.is_ok() && unicode != listed {
            spellings.push(unicode.clone());
            spellings.push(unicode.to_uppercase());
            spellings.push(full_width(&unicode));
        }
    }
    spellings
}

/// ASCII digits, letters, dots and hyphens as their full-width forms (U+FF01 block).
fn full_width(domain: &str) -> String {
    domain
        .chars()
        .map(|character| match character {
            digit @ '0'..='9' => char::from_u32(0xFF10 + digit as u32 - '0' as u32),
            letter @ 'A'..='Z' => char::from_u32(0xFF21 + letter as u32 - 'A' as u32),
            letter @ 'a'..='z' => char::from_u32(0xFF41 + letter as u32 - 'a' as u32),
            '.' => Some('．'),
            '-' => Some('－'),
            other => Some(other),
        })
        .map(|character| character.unwrap_or('.'))
        .collect()
}
