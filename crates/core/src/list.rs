use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use serde_json::value::RawValue;

use crate::domain::{normalize_borrowed, normalize_domain};

/// An immutable set of normalised domain names. PHP's equivalent is the array behind
/// `DisposableDomains::getDomains()`.
///
/// Cloning is cheap: every clone shares the same set.
///
/// ```
/// use laravel_rust_disposable_domains_core::Domains;
///
/// let domains = Domains::new(["YOPMAIL.com", "mail.example"]);
///
/// assert!(domains.contains("yopmail.com"));
/// assert!(domains.contains("Mail.Example."));
/// assert!(!domains.contains("example"));
/// assert_eq!(domains.len(), 2);
/// assert_eq!(domains.to_json(), r#"["mail.example","yopmail.com"]"#);
/// ```
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Domains(Arc<HashSet<Box<str>>>);

impl std::fmt::Debug for Domains {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// The longest list that is read, counting the elements that are not domain names. The bundled
/// list has about 109,000 domains.
pub const MAX_ENTRIES: usize = 1_000_000;

/// Why a list of domains could not be parsed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ParseError {
    /// The data is not JSON.
    #[error("the data is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The JSON is not an array.
    #[error("the data must be a JSON array of domain names")]
    NotAnArray,
    /// An element of the array is not a string.
    #[error("element {index} of the list is not a string")]
    NotAString {
        /// The position of the element, from 0.
        index: usize,
    },
    /// The array has more elements than [`MAX_ENTRIES`].
    #[error("the list holds more than {MAX_ENTRIES} entries")]
    TooManyEntries,
    /// No element is a domain name.
    #[error("the list holds no domain name")]
    NoValidDomains,
}

impl Domains {
    /// Builds a set from domain names. Each name is [normalised](crate::normalize_domain); a name
    /// that is not a DNS name is left out.
    pub fn new<I, S>(domains: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        domains.into_iter().collect()
    }

    /// Parses a JSON array of domain names, the format of every source and of the storage file.
    ///
    /// Every element must be a string ([`ParseError::NotAString`]); a string that is not a DNS name
    /// is left out. A list without a single domain name is [`ParseError::NoValidDomains`], a list
    /// of more than [`MAX_ENTRIES`] elements is [`ParseError::TooManyEntries`].
    pub fn parse_json(bytes: &[u8]) -> Result<Self, ParseError> {
        Self::parse_json_counting(bytes).map(|(domains, _)| domains)
    }

    /// Parses a JSON array like [`Domains::parse_json`], and also returns how many strings were
    /// left out because they are not DNS names.
    ///
    /// The array is read in two passes: the first only finds its elements, the second reads and
    /// normalises each one. Nothing is reserved for an element count the data claims.
    pub fn parse_json_counting(bytes: &[u8]) -> Result<(Self, usize), ParseError> {
        let items: Vec<&RawValue> = serde_json::from_slice(bytes).map_err(|error| {
            if error.classify() == serde_json::error::Category::Data {
                ParseError::NotAnArray
            } else {
                ParseError::Json(error)
            }
        })?;
        if items.len() > MAX_ENTRIES {
            return Err(ParseError::TooManyEntries);
        }
        let mut set = HashSet::new();
        let mut invalid = 0;
        for (index, item) in items.iter().enumerate() {
            let text: String =
                serde_json::from_str(item.get()).map_err(|_| ParseError::NotAString { index })?;
            match normalize_borrowed(&text) {
                Some(Cow::Borrowed(name)) if name.len() == text.len() => {
                    set.insert(text.into_boxed_str());
                }
                Some(Cow::Borrowed(name)) => {
                    set.insert(name.into());
                }
                Some(Cow::Owned(name)) => {
                    set.insert(name.into_boxed_str());
                }
                None => invalid += 1,
            }
        }
        Self::finish(set, invalid)
    }

    /// Parses newline-separated domain names, the format of the bundled list: one name per line,
    /// blank lines skipped, with the same rules as [`Domains::parse_json`].
    pub fn parse_lines(text: &str) -> Result<(Self, usize), ParseError> {
        let mut set = HashSet::new();
        let mut invalid = 0;
        for (index, line) in text.lines().map(str::trim).enumerate() {
            if index == MAX_ENTRIES {
                return Err(ParseError::TooManyEntries);
            }
            match normalize_domain(line) {
                Some(domain) => {
                    set.insert(domain.into_boxed_str());
                }
                None => invalid += 1,
            }
        }
        Self::finish(set, invalid)
    }

    fn finish(set: HashSet<Box<str>>, invalid: usize) -> Result<(Self, usize), ParseError> {
        if set.is_empty() {
            return Err(ParseError::NoValidDomains);
        }
        Ok((Self(Arc::new(set)), invalid))
    }

    /// The number of domain names in the set.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set holds no domain name.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether `domain` is in the set, after [normalising](crate::normalize_domain) it.
    pub fn contains(&self, domain: &str) -> bool {
        normalize_borrowed(domain).is_some_and(|normalized| self.has(&normalized))
    }

    pub(crate) fn has(&self, normalized: &str) -> bool {
        self.0.contains(normalized)
    }

    /// The domain names, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|domain| &**domain)
    }

    /// A new set with the domain names of both sets.
    pub fn union(&self, other: &Self) -> Self {
        self.0.union(&other.0).cloned().collect()
    }

    /// The set as a compact JSON array of domain names, sorted: the format of the storage file,
    /// which PHP's `disposable:update` writes too.
    pub fn to_json(&self) -> String {
        let mut names: Vec<&str> = self.iter().collect();
        names.sort_unstable();
        let mut json = String::with_capacity(2 + names.iter().map(|name| name.len() + 3).sum::<usize>());
        json.push('[');
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                json.push(',');
            }
            json.push('"');
            // Domain names are ASCII letters, digits, dots and hyphens: nothing to escape.
            json.push_str(name);
            json.push('"');
        }
        json.push(']');
        json
    }

    pub(crate) fn from_set(set: HashSet<Box<str>>) -> Self {
        Self(Arc::new(set))
    }
}

impl<S: AsRef<str>> FromIterator<S> for Domains {
    fn from_iter<I: IntoIterator<Item = S>>(iter: I) -> Self {
        Self(Arc::new(
            iter.into_iter()
                .filter_map(|domain| normalize_domain(domain.as_ref()))
                .map(String::into_boxed_str)
                .collect(),
        ))
    }
}

impl<S: AsRef<str>> Extend<S> for Domains {
    fn extend<I: IntoIterator<Item = S>>(&mut self, iter: I) {
        let set = Arc::make_mut(&mut self.0);
        for domain in iter {
            if let Some(normalized) = normalize_domain(domain.as_ref()) {
                set.insert(normalized.into_boxed_str());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_and_deduplicates() {
        let domains = Domains::new(["YOPMAIL.com", "yopmail.com.", "mail.example", "not a domain", ""]);
        assert_eq!(domains.len(), 2);
        assert!(domains.contains("yopmail.com"));
        assert!(domains.contains("Yopmail.Com."));
        assert!(!domains.contains("www.yopmail.com"));
        assert!(!domains.contains(""));
        assert!(!domains.contains("not a domain"));
    }

    #[test]
    fn parses_json() {
        let (domains, invalid) =
            Domains::parse_json_counting(br#"["a.example", "B.example.", "*.x.example"]"#).unwrap();
        assert_eq!(domains.len(), 2);
        assert_eq!(invalid, 1);
        assert!(domains.contains("a.example"));
        assert!(domains.contains("b.example"));
    }

    #[test]
    fn rejects_json_that_is_not_an_array_of_strings() {
        assert!(matches!(
            Domains::parse_json(b"null"),
            Err(ParseError::NotAnArray)
        ));
        assert!(matches!(
            Domains::parse_json(b"{\"a\":1}"),
            Err(ParseError::NotAnArray)
        ));
        assert!(matches!(
            Domains::parse_json(b"\"a.example\""),
            Err(ParseError::NotAnArray)
        ));
        assert!(matches!(
            Domains::parse_json(br#"["a.example", 5]"#),
            Err(ParseError::NotAString { index: 1 })
        ));
        assert!(matches!(Domains::parse_json(b""), Err(ParseError::Json(_))));
        assert!(matches!(
            Domains::parse_json(b"[]"),
            Err(ParseError::NoValidDomains)
        ));
        assert!(matches!(
            Domains::parse_json(br#"["*.example"]"#),
            Err(ParseError::NoValidDomains)
        ));
    }

    #[test]
    fn parses_lines() {
        let (domains, invalid) = Domains::parse_lines("a.example\n\n B.Example. \nbad name\n").unwrap();
        assert_eq!((domains.len(), invalid), (2, 2));
    }

    #[test]
    fn writes_sorted_json() {
        let domains = Domains::new(["b.example", "a.example", "c.example"]);
        assert_eq!(domains.to_json(), r#"["a.example","b.example","c.example"]"#);
        assert_eq!(Domains::default().to_json(), "[]");
    }

    #[test]
    fn unions_and_extends() {
        let a = Domains::new(["a.example"]);
        let b = Domains::new(["b.example", "a.example"]);
        assert_eq!(a.union(&b), Domains::new(["a.example", "b.example"]));

        let mut extended = a.clone();
        extended.extend(["c.example"]);
        assert_eq!(extended, Domains::new(["a.example", "c.example"]));
        assert_eq!(a, Domains::new(["a.example"]));

        let mut empty = Domains::default();
        empty.extend(["d.example"]);
        assert_eq!(empty, Domains::new(["d.example"]));
        assert!(Domains::default().is_empty());
    }

    #[test]
    fn shares_one_set_between_clones() {
        let a = Domains::new(["a.example"]);
        let b = a.clone();
        assert!(Arc::ptr_eq(&a.0, &b.0));
        assert_eq!(format!("{a:?}"), "{\"a.example\"}");
    }
}
