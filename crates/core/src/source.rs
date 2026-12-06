use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use url::Url;

/// A place a domain list is fetched from: an `https` URL, or a file on disk.
///
/// PHP's `sources` setting accepts anything `file_get_contents` can read: `http` URLs, stream
/// wrappers such as `php://`, relative paths. This type is stricter. A source is
///
/// - an URL that uses `https`, names a host, and carries no credentials and no fragment, or
/// - the path of a file, absolute or as a `file://` URL without a host, a query or a fragment.
///
/// Sources come from configuration, so reading a file is trusted: the file is not confined to a
/// directory. Create one with [`Source::parse`], [`Source::https`] or [`Source::file`]; every
/// constructor applies the same rules.
///
/// ```
/// use laravel_rust_disposable_domains_core::Source;
/// use std::str::FromStr;
///
/// let url = Source::parse("https://example.com/domains.json").unwrap();
/// assert!(url.is_https());
/// assert_eq!(url.as_str(), "https://example.com/domains.json");
///
/// let file = Source::parse("/etc/myapp/domains.json").unwrap();
/// assert!(!file.is_https());
///
/// assert!(Source::from_str("http://example.com/domains.json").is_err());
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Source {
    kind: SourceKind,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SourceKind {
    Https(Url),
    File(PathBuf),
}

/// Why a source is not accepted. Every URL in these errors is [redacted](Source::redacted), so
/// the error can be logged and shown.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SourceError {
    /// The source is empty.
    #[error("a source must not be empty")]
    Empty,
    /// The source is a URL that could not be parsed.
    #[error("`{0}` is not a valid URL")]
    InvalidUrl(String, #[source] url::ParseError),
    /// The URL does not use `https`.
    #[error("`{0}` must use https")]
    InsecureScheme(String),
    /// The URL names no host.
    #[error("`{0}` must name a host")]
    NoHost(String),
    /// The URL carries a username or a password.
    #[error("`{0}` must not carry credentials")]
    Credentials(String),
    /// The URL has a fragment.
    #[error("`{0}` must not have a fragment")]
    Fragment(String),
    /// The `file://` URL names a host, a query or a fragment, or has no path on this platform.
    #[error("`{0}` is not a file URL to an absolute path")]
    InvalidFileUrl(String),
    /// The path is not absolute.
    #[error("`{0}` is not an absolute path")]
    RelativePath(String),
    /// The path has no components.
    #[error("`{0}` is not a path to a file")]
    EmptyPath(String),
}

impl Source {
    /// Parses a source from configuration: an `https` URL, a `file://` URL, or an absolute path.
    pub fn parse(text: &str) -> Result<Self, SourceError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(SourceError::Empty);
        }
        if text.starts_with("file:") {
            return Self::file_url(text);
        }
        if text.contains("://") || text.starts_with("//") {
            return Self::https(text);
        }
        Self::file(text)
    }

    /// An `https` URL that names a host and carries no credentials and no fragment.
    pub fn https(url: &str) -> Result<Self, SourceError> {
        let parsed = Url::parse(url).map_err(|error| SourceError::InvalidUrl(redacted_url(url), error))?;
        if parsed.scheme() != "https" {
            return Err(SourceError::InsecureScheme(redacted_url(url)));
        }
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(SourceError::NoHost(redacted_url(url)));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(SourceError::Credentials(redacted_url(url)));
        }
        if parsed.fragment().is_some() {
            return Err(SourceError::Fragment(redacted_url(url)));
        }
        Ok(Self {
            kind: SourceKind::Https(parsed),
        })
    }

    /// The file at `path`, which must be absolute.
    pub fn file(path: impl Into<PathBuf>) -> Result<Self, SourceError> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(SourceError::RelativePath(path.display().to_string()));
        }
        let normalized: PathBuf = path.components().collect();
        if normalized.file_name().is_none() {
            return Err(SourceError::EmptyPath(path.display().to_string()));
        }
        Ok(Self {
            kind: SourceKind::File(normalized),
        })
    }

    fn file_url(url: &str) -> Result<Self, SourceError> {
        let invalid = || SourceError::InvalidFileUrl(redacted_url(url));
        let parsed = Url::parse(url).map_err(|_| invalid())?;
        if parsed.scheme() != "file" || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid());
        }
        let path = parsed.to_file_path().map_err(|_| invalid())?;
        Self::file(path).map_err(|_| invalid())
    }

    /// Whether the source is an `https` URL rather than a file.
    pub fn is_https(&self) -> bool {
        matches!(self.kind, SourceKind::Https(_))
    }

    /// The source as configuration writes it: the URL, or the path of the file.
    pub fn as_str(&self) -> &str {
        match &self.kind {
            SourceKind::Https(url) => url.as_str(),
            SourceKind::File(path) => path.to_str().unwrap_or_default(),
        }
    }

    /// The source for an error message or a log line: a URL without its credentials and without
    /// its query, which may hold a token.
    #[must_use]
    pub fn redacted(&self) -> String {
        match &self.kind {
            SourceKind::Https(url) => redacted_url(url.as_str()),
            SourceKind::File(path) => path.display().to_string(),
        }
    }

    pub(crate) fn file_path(&self) -> Option<&Path> {
        match &self.kind {
            SourceKind::File(path) => Some(path),
            SourceKind::Https(_) => None,
        }
    }
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Source {
    type Err = SourceError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

/// A URL for an error message or a log line: the credentials, if any, become `***`, and the
/// query and the fragment are left out, as they may hold a token. Anything without a scheme is
/// returned as it is.
///
/// ```
/// use laravel_rust_disposable_domains_core::redacted_url;
///
/// assert_eq!(redacted_url("https://user:secret@example.com/list.json?token=abc#x"), "https://***@example.com/list.json");
/// assert_eq!(redacted_url("https://example.com/list.json"), "https://example.com/list.json");
/// assert_eq!(redacted_url("/etc/lists/domains.json"), "/etc/lists/domains.json");
/// ```
#[must_use]
pub fn redacted_url(text: &str) -> String {
    let Some((scheme, rest)) = text.split_once("://") else {
        return text.to_owned();
    };
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => format!("***@{host}"),
        None => authority.to_owned(),
    };
    let path = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len())).0;
    format!("{scheme}://{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_urls() {
        let source = Source::parse("  https://example.com/domains.json?raw=1  ").unwrap();
        assert!(source.is_https());
        assert_eq!(source.as_str(), "https://example.com/domains.json?raw=1");
        assert_eq!(source.file_path(), None);
        assert_eq!(
            Source::parse("https://example.com:8443/list.json")
                .unwrap()
                .as_str(),
            "https://example.com:8443/list.json"
        );
        assert_eq!(source.to_string(), "https://example.com/domains.json?raw=1");
        // Debug output and errors never show the query, which may hold a token.
        assert_eq!(format!("{source:?}"), "https://example.com/domains.json");
        assert_eq!(source.redacted(), "https://example.com/domains.json");
        assert_eq!(
            "https://example.com/domains.json?raw=1"
                .parse::<Source>()
                .unwrap(),
            source
        );
    }

    #[test]
    fn errors_never_show_credentials_or_a_query() {
        let error = Source::parse("https://user:secret@example.com/list.json?token=abc").unwrap_err();
        assert_eq!(
            error.to_string(),
            "`https://***@example.com/list.json` must not carry credentials"
        );
        assert!(!format!("{error:?}").contains("secret"));
        assert!(!format!("{error:?}").contains("abc"));
    }

    #[test]
    fn rejects_other_urls() {
        for (text, expected) in [
            ("http://example.com/list.json", "InsecureScheme"),
            ("ftp://example.com/list.json", "InsecureScheme"),
            ("php://filter/resource=x", "InsecureScheme"),
            ("//example.com/list.json", "InvalidUrl"),
            ("https://user:pass@example.com/list.json", "Credentials"),
            ("https://user@example.com/list.json", "Credentials"),
            ("https://example.com/list.json#top", "Fragment"),
            ("", "Empty"),
            ("   ", "Empty"),
        ] {
            match Source::parse(text) {
                Err(error) => assert_eq!(kind(&error), expected, "{text}"),
                Ok(source) => panic!("{text:?} was accepted as {source}"),
            }
        }
    }

    fn kind(error: &SourceError) -> &'static str {
        match error {
            SourceError::Empty => "Empty",
            SourceError::InvalidUrl(..) => "InvalidUrl",
            SourceError::InsecureScheme(..) => "InsecureScheme",
            SourceError::NoHost(..) => "NoHost",
            SourceError::Credentials(..) => "Credentials",
            SourceError::Fragment(..) => "Fragment",
            SourceError::InvalidFileUrl(..) => "InvalidFileUrl",
            SourceError::RelativePath(..) => "RelativePath",
            SourceError::EmptyPath(..) => "EmptyPath",
        }
    }

    #[test]
    fn accepts_absolute_files() {
        let source = Source::parse("/etc/myapp//./domains.json").unwrap();
        assert!(!source.is_https());
        assert_eq!(source.as_str(), "/etc/myapp/domains.json");
        assert_eq!(source.file_path(), Some(Path::new("/etc/myapp/domains.json")));
        assert_eq!(Source::parse("file:///etc/myapp/domains.json").unwrap(), source);
        // The URL standard reads the host `localhost` as no host at all.
        assert_eq!(
            Source::parse("file://localhost/etc/myapp/domains.json").unwrap(),
            source
        );
        assert_eq!(Source::file("/etc/myapp/domains.json").unwrap(), source);
        assert_eq!(Source::parse("file:etc/myapp/domains.json").unwrap(), source);
        #[cfg(unix)]
        assert_eq!(
            Source::parse("file:///etc/myapp/a%20b.json").unwrap().as_str(),
            "/etc/myapp/a b.json"
        );
    }

    #[test]
    fn rejects_relative_paths_and_odd_file_urls() {
        for (text, expected) in [
            ("domains.json", "RelativePath"),
            ("./domains.json", "RelativePath"),
            ("", "Empty"),
            ("/", "EmptyPath"),
            ("file:///etc/list.json?x=1", "InvalidFileUrl"),
            ("file:///etc/list.json#x", "InvalidFileUrl"),
        ] {
            match Source::parse(text) {
                Err(error) => assert_eq!(kind(&error), expected, "{text}"),
                Ok(source) => panic!("{text:?} was accepted as {source}"),
            }
        }
    }
}
