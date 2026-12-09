use std::borrow::Cow;

use idna::domain_to_ascii;

/// The longest input that is read as a domain, in bytes: 4 KiB. Longer input is not a name, whatever
/// IDNA would make of it, so a caller can refuse it before any IDNA work.
pub const MAX_DOMAIN_INPUT: usize = 4096;
const MAX_DOMAIN: usize = 253;
const MAX_LABEL: usize = 63;

/// The domain of an email address: the part after its last `@`, when there is one and it is not
/// empty.
///
/// PHP's `DisposableDomains::isDisposable` takes the part after the *first* `@`, so a quoted local
/// part that contains an `@` (`"a@b"@example.com`) hides the domain from it.
///
/// ```
/// use laravel_rust_disposable_domains_core::email_domain;
///
/// assert_eq!(email_domain("user@example.com"), Some("example.com"));
/// assert_eq!(email_domain("\"a@b\"@example.com"), Some("example.com"));
/// assert_eq!(email_domain("example.com"), None);
/// assert_eq!(email_domain("user@"), None);
/// ```
pub fn email_domain(email: &str) -> Option<&str> {
    let (_, domain) = email.rsplit_once('@')?;
    (!domain.is_empty()).then_some(domain)
}

/// Normalises a domain for matching: IDNA to ASCII, lowercase, and without its final root dot.
///
/// Returns `None` for anything that is not a DNS name: an empty string, whitespace, a label longer
/// than 63 octets or empty, a name longer than 253 octets, a second trailing dot, an IP literal
/// in brackets, a character IDNA rejects, or input longer than 4 KiB. A single label such as
/// `localhost` is a name.
///
/// IDNA drops some characters, so a long spelling can be the same name as a short one. Input over
/// 4 KiB is not a name here, whatever it would map to; a validation rule must reject it, not pass it.
///
/// ```
/// use laravel_rust_disposable_domains_core::normalize_domain;
///
/// assert_eq!(normalize_domain("Example.COM.").as_deref(), Some("example.com"));
/// assert_eq!(normalize_domain("account.yahóo.com").as_deref(), Some("account.xn--yaho-sqa.com"));
/// assert_eq!(normalize_domain("example..com"), None);
/// assert_eq!(normalize_domain("example.com.."), None);
/// assert_eq!(normalize_domain("[127.0.0.1]"), None);
/// ```
pub fn normalize_domain(input: &str) -> Option<String> {
    normalize_borrowed(input).map(Cow::into_owned)
}

/// [`normalize_domain`] for the matching path: a name that is already normalised is borrowed.
pub(crate) fn normalize_borrowed(input: &str) -> Option<Cow<'_, str>> {
    if input.is_empty() || input.len() > MAX_DOMAIN_INPUT {
        return None;
    }
    if input.is_ascii() {
        // A name that is already lowercase, the common case, needs no copy.
        return if input.bytes().any(|byte| byte.is_ascii_uppercase()) {
            owned_name(input.to_ascii_lowercase())
        } else {
            dns_name(input).map(Cow::Borrowed)
        };
    }
    if input.chars().any(char::is_whitespace) {
        return None;
    }
    let mut ascii = domain_to_ascii(input).ok()?;
    ascii.make_ascii_lowercase();
    owned_name(ascii)
}

/// The DNS name in a lowercased string the caller owns: the whole string when nothing is stripped.
fn owned_name(text: String) -> Option<Cow<'static, str>> {
    let name = dns_name(&text)?;
    if name.len() == text.len() {
        Some(Cow::Owned(text))
    } else {
        Some(Cow::Owned(name.to_owned()))
    }
}

/// Checks a lowercased ASCII name against DNS host syntax and returns it without its root dot.
fn dns_name(name: &str) -> Option<&str> {
    if name.bytes().any(|byte| !is_domain_byte(byte)) || name.len() > MAX_DOMAIN + 1 {
        return None;
    }
    // One final root dot is not part of the name; the limit is on the name without it.
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() || name.len() > MAX_DOMAIN {
        return None;
    }
    name.split('.').all(valid_label).then_some(name)
}

const fn is_domain_byte(byte: u8) -> bool {
    matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.')
}

/// A DNS label: 1 to 63 octets, a letter or a digit first and last.
fn valid_label(label: &str) -> bool {
    match (label.as_bytes().first(), label.as_bytes().last()) {
        (Some(&first), Some(&last)) => {
            label.len() <= MAX_LABEL && first.is_ascii_alphanumeric() && last.is_ascii_alphanumeric()
        }
        _ => false,
    }
}

/// The proper parents of a normalised domain, nearest first: `a.b.c` yields `b.c`, then `c`.
pub(crate) fn parents(domain: &str) -> impl Iterator<Item = &str> {
    let mut rest = domain;
    std::iter::from_fn(move || {
        let (_, parent) = rest.split_once('.')?;
        rest = parent;
        Some(parent)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normalized(input: &str) -> Option<String> {
        normalize_domain(input)
    }

    #[test]
    fn accepts_dns_names() {
        assert_eq!(normalized("example.com").as_deref(), Some("example.com"));
        assert_eq!(normalized("EXAMPLE.COM").as_deref(), Some("example.com"));
        assert_eq!(normalized("a.b.c.example").as_deref(), Some("a.b.c.example"));
        assert_eq!(normalized("localhost").as_deref(), Some("localhost"));
        assert_eq!(normalized("0").as_deref(), Some("0"));
        assert_eq!(normalized("127.0.0.1").as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn removes_one_root_dot() {
        assert_eq!(normalized("example.com.").as_deref(), Some("example.com"));
        assert_eq!(normalized("example.com.."), None);
        assert_eq!(normalized("."), None);
        assert_eq!(normalized(".."), None);
        assert_eq!(normalized(".example.com"), None);
    }

    #[test]
    fn applies_idna() {
        assert_eq!(
            normalized("account.yahóo.com").as_deref(),
            Some("account.xn--yaho-sqa.com")
        );
        assert_eq!(
            normalized("ACCOUNT.YAHÓO.COM").as_deref(),
            Some("account.xn--yaho-sqa.com")
        );
        assert_eq!(
            normalized("account.xn--yaho-sqa.com").as_deref(),
            Some("account.xn--yaho-sqa.com")
        );
        // Unicode full stops are label separators.
        assert_eq!(normalized("example。com").as_deref(), Some("example.com"));
    }

    #[test]
    fn idna_names_are_lowercased_and_shared_with_their_punycode_form() {
        let unicode = normalized("exämple.com").unwrap();
        assert!(
            unicode.starts_with("xn--") && unicode.ends_with(".com"),
            "{unicode}"
        );
        assert_eq!(normalized("EXÄMPLE.COM").as_deref(), Some(unicode.as_str()));
    }

    #[test]
    fn rejects_non_names() {
        for input in [
            "",
            " ",
            "example .com",
            "example.com\n",
            "exa\tmple.com",
            "[127.0.0.1]",
            "[::1]",
            "example..com",
            "exa_mple.com",
            "example.com/path",
            "user@example.com",
            "example.com:443",
            "-example.com",
            "example-.com",
            "exam ple.com",
            "*.example.com",
            "https://example.com",
        ] {
            assert!(normalized(input).is_none(), "{input:?}");
        }
        let long_label = format!("{}.com", "a".repeat(64));
        assert!(normalized(&long_label).is_none());
        let max_label = format!("{}.com", "a".repeat(63));
        assert_eq!(normalized(&max_label).as_deref(), Some(max_label.as_str()));
        let long_name = format!("{}.com", "a".repeat(253 - 4));
        assert!(normalized(&long_name).is_none());
    }

    #[test]
    fn accepts_a_name_of_253_octets() {
        let labels = ["a"; 125];
        let name = format!("{}.com", labels.join("."));
        assert_eq!(name.len(), 253);
        assert_eq!(normalized(&name).as_deref(), Some(name.as_str()));
    }

    #[test]
    fn refuses_a_name_of_254_octets_with_or_without_a_root_dot() {
        let name = format!("aa.{}.com", ["a"; 124].join("."));
        assert_eq!(name.len(), 254);
        assert_eq!(normalized(&name), None);
        assert_eq!(normalized(&format!("{name}.")), None);
    }

    #[test]
    fn extracts_the_domain_after_the_last_at() {
        assert_eq!(email_domain("user@example.com"), Some("example.com"));
        assert_eq!(email_domain("\"a@b\"@example.com"), Some("example.com"));
        assert_eq!(email_domain("a@b@example.com"), Some("example.com"));
        assert_eq!(email_domain("@example.com"), Some("example.com"));
        assert_eq!(email_domain("user@"), None);
        assert_eq!(email_domain("example.com"), None);
        assert_eq!(email_domain(""), None);
    }

    #[test]
    fn walks_parents_nearest_first() {
        assert_eq!(
            parents("a.b.c.example").collect::<Vec<_>>(),
            ["b.c.example", "c.example", "example"]
        );
        assert_eq!(parents("example").collect::<Vec<_>>(), Vec::<&str>::new());
    }

    #[test]
    fn a_normalised_name_is_borrowed_and_a_long_spelling_is_the_same_name() {
        // IDNA drops soft hyphens, so 2,000 of them (4,000 bytes) before a listed name still are
        // that name, and an email rule that accepts the address must find it on the list.
        let long = format!("yopmail\u{ad}.com{}", "\u{ad}".repeat(2000));
        assert!(normalize_borrowed("yopmail.com").is_some_and(|name| matches!(name, Cow::Borrowed(_))));
        assert_eq!(normalize_domain(&long).as_deref(), Some("yopmail.com"));
    }

    #[test]
    fn input_over_the_limit_is_not_a_name_whatever_it_maps_to() {
        let too_long = format!("yopmail\u{ad}.com{}", "\u{ad}".repeat(3000));
        assert!(normalize_domain(&too_long).is_none());
        assert!(normalize_borrowed(&too_long).is_none());
    }
}
