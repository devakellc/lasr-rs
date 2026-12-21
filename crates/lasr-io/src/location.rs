//! Locations of sources (IO-2), and URLs that keep their query string and
//! their credentials to the requests (IO-3, IO-4).
//!
//! A [`Url`] holds the query string and the user information it was given
//! and sends them with every request (IO-3), including those for the URLs
//! derived from it with [`Url::resolve`] (IO-41); its `Display` and `Debug`
//! print neither (IO-4). Parsing does not depend on the feature `remote`: a
//! build without network access still recognises a remote location and
//! refuses to open it.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::Error;

/// Where a source is (IO-2): a local path, an `http` or `https` URL, or an
/// object of an S3 bucket.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Location {
    /// A path of the local file system.
    Local(PathBuf),
    /// An `http://` or `https://` URL, also written `/vsicurl/` followed by
    /// the URL.
    Http(Url),
    /// An object of an S3 bucket, `s3://bucket/key`, also written
    /// `/vsis3/bucket/key`.
    S3 {
        /// The bucket.
        bucket: String,
        /// The key of the object, which may hold `/`.
        key: String,
    },
}

impl Location {
    /// Parses a location as lasR pipelines give it (IO-2). A string is a URL
    /// when it starts with a scheme of two letters or more followed by
    /// `://`, so that Windows paths such as `C:\data` stay local paths. The
    /// GDAL prefixes `/vsicurl/` and `/vsis3/` map to the `http(s)://` and
    /// `s3://` forms; any other `/vsi…/` prefix is an error that names it,
    /// and so is a URL of another scheme.
    pub fn parse(text: &str) -> Result<Self, Error> {
        if text.is_empty() {
            return Err(Error::InvalidLocation {
                location: String::new(),
                reason: "the location is empty",
            });
        }
        if let Some(rest) = text.strip_prefix("/vsicurl/") {
            return match url_scheme(rest) {
                Some(scheme) if is_http(scheme) => Url::parse(rest).map(Self::Http),
                _ => Err(Error::InvalidLocation {
                    location: redact(text),
                    reason: "/vsicurl/ must be followed by an http or https URL",
                }),
            };
        }
        if let Some(rest) = text.strip_prefix("/vsis3/") {
            return s3(rest, text);
        }
        if let Some(prefix) = vsi_prefix(text) {
            return Err(Error::UnsupportedPrefix {
                prefix: prefix.to_string(),
            });
        }
        match url_scheme(text) {
            Some(scheme) if is_http(scheme) => Url::parse(text).map(Self::Http),
            Some(scheme) if scheme.eq_ignore_ascii_case("s3") => s3(&text[5..], text),
            Some(scheme) => Err(Error::UnsupportedScheme {
                scheme: scheme.to_ascii_lowercase(),
            }),
            None => Ok(Self::Local(PathBuf::from(text))),
        }
    }

    /// Whether reading the location needs the network.
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local(_))
    }

    /// The location of `relative`, a path with `/` separators taken from the
    /// directory of this location, as the files of an EPT dataset are found
    /// from its `ept.json` (IO-41). A URL keeps its query string (IO-3).
    pub fn resolve(&self, relative: &str) -> Self {
        match self {
            Self::Local(path) => {
                let mut resolved = path.parent().map(Path::to_path_buf).unwrap_or_default();
                for part in relative.split('/').filter(|part| !part.is_empty()) {
                    resolved.push(part);
                }
                Self::Local(resolved)
            }
            Self::Http(url) => Self::Http(url.resolve(relative)),
            Self::S3 { bucket, key } => {
                let directory = key.rfind('/').map_or("", |at| &key[..=at]);
                Self::S3 {
                    bucket: bucket.clone(),
                    key: format!("{directory}{relative}"),
                }
            }
        }
    }
}

/// Prints the location as a message may show it: a URL without its query
/// string and credentials (IO-4).
impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(path) => write!(f, "{}", path.display()),
            Self::Http(url) => write!(f, "{url}"),
            Self::S3 { bucket, key } => write!(f, "s3://{bucket}/{key}"),
        }
    }
}

/// An `http` or `https` URL. It keeps its query string and its user
/// information for the requests, and prints neither (IO-3, IO-4).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Url {
    https: bool,
    /// `user:password` before the host, without the `@`.
    userinfo: Option<String>,
    /// The host in lower case; an IPv6 address keeps its brackets.
    host: String,
    port: Option<u16>,
    /// The path, empty or starting with `/`.
    path: String,
    /// The query string, without the `?`.
    query: Option<String>,
}

impl Url {
    /// Parses an `http` or `https` URL. A fragment is dropped: it is never
    /// sent.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let invalid = |reason| Error::InvalidLocation {
            location: redact(text),
            reason,
        };
        let (scheme, rest) = text
            .split_once("://")
            .ok_or_else(|| invalid("a URL starts with http:// or https://"))?;
        let https = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return Err(Error::UnsupportedScheme {
                scheme: scheme.to_ascii_lowercase(),
            });
        };
        let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
        let (rest, query) = match rest.split_once('?') {
            Some((before, query)) => (before, Some(query.to_string())),
            None => (rest, None),
        };
        let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(at) => (Some(authority[..at].to_string()), &authority[at + 1..]),
            None => (None, authority),
        };
        // An IPv6 address is in brackets; the port follows the last colon
        // after them.
        let host_end = hostport.find(']').map_or(0, |at| at + 1);
        let (host, port) = match hostport[host_end..].rfind(':') {
            Some(at) => {
                let at = host_end + at;
                let digits = &hostport[at + 1..];
                let port = if digits.is_empty() {
                    None
                } else {
                    Some(
                        digits
                            .parse()
                            .map_err(|_| invalid("the port is not a number"))?,
                    )
                };
                (&hostport[..at], port)
            }
            None => (hostport, None),
        };
        if host.is_empty() {
            return Err(invalid("the URL has no host"));
        }
        Ok(Self {
            https,
            userinfo,
            host: host.to_ascii_lowercase(),
            port,
            path: path.to_string(),
            query,
        })
    }

    /// Whether the scheme is `https`.
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// The host, in lower case; an IPv6 address keeps its brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, the default of the scheme when the URL gives none.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(if self.https { 443 } else { 80 })
    }

    /// Whether the URL has a query string, which is sent with every request
    /// and never printed.
    pub fn has_query(&self) -> bool {
        self.query.is_some()
    }

    /// The URL of `relative`, a path with `/` separators taken from the
    /// directory of this URL, with the query string of this URL (IO-3,
    /// IO-41). Names are derived from the path alone.
    pub fn resolve(&self, relative: &str) -> Self {
        let directory = self.path.rfind('/').map_or("/", |at| &self.path[..=at]);
        Self {
            path: format!("{directory}{}", relative.trim_start_matches('/')),
            ..self.clone()
        }
    }

    /// The URL of a redirect's `Location`: absolute, relative to the scheme,
    /// to the host or to the directory of this URL. It carries its own query
    /// string, not this URL's. Dot segments are not removed.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn redirect(&self, location: &str) -> Result<Self, Error> {
        if url_scheme(location).is_some() {
            return Self::parse(location);
        }
        let scheme = if self.https { "https:" } else { "http:" };
        if location.starts_with("//") {
            return Self::parse(&format!("{scheme}{location}"));
        }
        let location = location
            .split_once('#')
            .map_or(location, |(before, _)| before);
        let (path, query) = match location.split_once('?') {
            Some((path, query)) => (path, Some(query.to_string())),
            None => (location, None),
        };
        let path = if path.starts_with('/') {
            path.to_string()
        } else {
            let directory = self.path.rfind('/').map_or("/", |at| &self.path[..=at]);
            format!("{directory}{path}")
        };
        Ok(Self {
            path,
            query,
            ..self.clone()
        })
    }

    /// The URL as it is requested: with user information and query string.
    /// Never to be printed.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn request_uri(&self) -> String {
        let mut uri = String::from(if self.https { "https://" } else { "http://" });
        if let Some(userinfo) = &self.userinfo {
            uri.push_str(userinfo);
            uri.push('@');
        }
        self.push_host_and_path(&mut uri);
        if let Some(query) = &self.query {
            uri.push('?');
            uri.push_str(query);
        }
        uri
    }

    fn push_host_and_path(&self, out: &mut String) {
        out.push_str(&self.host);
        if let Some(port) = self.port {
            out.push(':');
            out.push_str(&port.to_string());
        }
        out.push_str(&self.path);
    }
}

/// Prints the scheme, host, port and path: no query string and no user
/// information (IO-4).
impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = String::from(if self.https { "https://" } else { "http://" });
        self.push_host_and_path(&mut shown);
        f.write_str(&shown)
    }
}

/// The same text as `Display`, so that a derived `Debug` of a type that holds
/// a `Url` shows no query string or credential either.
impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Url({self})")
    }
}

/// Removes the query string, the fragment and the user information of a
/// location that could not be parsed, for a message (IO-4).
pub(crate) fn redact(text: &str) -> String {
    let text = text.split(['?', '#']).next().unwrap_or_default();
    let Some(at) = text.find("://") else {
        return text.to_string();
    };
    let authority_start = at + 3;
    let authority_end = text[authority_start..]
        .find('/')
        .map_or(text.len(), |end| authority_start + end);
    match text[authority_start..authority_end].rfind('@') {
        Some(user_end) => format!(
            "{}{}",
            &text[..authority_start],
            &text[authority_start + user_end + 1..]
        ),
        None => text.to_string(),
    }
}

fn is_http(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

/// The scheme of `text` when it starts with `scheme://`, the scheme being two
/// characters or more of RFC 3986 that start with a letter.
fn url_scheme(text: &str) -> Option<&str> {
    let (scheme, _) = text.split_once("://")?;
    let mut chars = scheme.chars();
    let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_valid = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (scheme.len() >= 2 && starts_with_letter && rest_valid).then_some(scheme)
}

/// The prefix of a GDAL virtual file system, `/vsi` and a name, then `/` or
/// `?`: `/vsizip/`, `/vsicurl?`.
fn vsi_prefix(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("/vsi")?;
    let name_len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    match rest[name_len..].chars().next() {
        Some('/' | '?') if name_len > 0 => Some(&text[..4 + name_len + 1]),
        _ => None,
    }
}

/// An S3 location from `bucket/key`, the rest of `s3://` or `/vsis3/`.
fn s3(rest: &str, text: &str) -> Result<Location, Error> {
    let invalid = |reason| Error::InvalidLocation {
        location: redact(text),
        reason,
    };
    let (bucket, key) = rest
        .split_once('/')
        .ok_or_else(|| invalid("an S3 location needs a bucket and a key"))?;
    if bucket.is_empty() {
        return Err(invalid("the S3 location has no bucket"));
    }
    if key.is_empty() {
        return Err(invalid("the S3 location has no key"));
    }
    Ok(Location::S3 {
        bucket: bucket.to_string(),
        key: key.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vsi_prefixes_are_found_with_their_separator() {
        assert_eq!(vsi_prefix("/vsizip/a.zip/b.las"), Some("/vsizip/"));
        assert_eq!(
            vsi_prefix("/vsis3_streaming/b/k"),
            Some("/vsis3_streaming/")
        );
        assert_eq!(vsi_prefix("/vsicurl?url=x"), Some("/vsicurl?"));
        assert_eq!(vsi_prefix("/vsi/a"), None);
        assert_eq!(vsi_prefix("/vsistdin"), None);
        assert_eq!(vsi_prefix("/data/vsizip/a"), None);
    }

    #[test]
    fn schemes_have_two_characters_or_more() {
        assert_eq!(url_scheme("https://h/p"), Some("https"));
        assert_eq!(url_scheme("git+ssh://h/p"), Some("git+ssh"));
        assert_eq!(url_scheme("C://data/a.las"), None);
        assert_eq!(url_scheme("C:\\data\\a.las"), None);
        assert_eq!(url_scheme("1a://x"), None);
        assert_eq!(url_scheme("data/a.las"), None);
    }

    #[test]
    fn redaction_removes_query_fragment_and_credentials() {
        assert_eq!(
            redact("https://user:secret@h:8/p/a.las?sig=secret#frag"),
            "https://h:8/p/a.las"
        );
        assert_eq!(redact("https://h/p@q?x=1"), "https://h/p@q");
        assert_eq!(redact("/vsicurl/ftp://u:secret@h/x"), "/vsicurl/ftp://h/x");
        assert_eq!(redact("plain/path"), "plain/path");
    }

    #[test]
    fn redirect_locations_are_resolved_against_the_url() {
        let base = Url::parse("https://u:p@h:8443/a/b/ept.json?sig=1").unwrap();
        let cases = [
            ("http://other/x?y=2", "http://other/x?y=2"),
            ("//cdn.example/x", "https://cdn.example/x"),
            ("/root?q", "https://u:p@h:8443/root?q"),
            ("c.json", "https://u:p@h:8443/a/b/c.json"),
            ("c.json#frag", "https://u:p@h:8443/a/b/c.json"),
        ];
        for (location, expected) in cases {
            assert_eq!(base.redirect(location).unwrap().request_uri(), expected);
        }
    }
}
