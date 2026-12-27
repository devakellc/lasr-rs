//! Locations of sources (IO-2), and URLs that keep their query string and
//! their credentials to the requests (IO-3, IO-4).
//!
//! A [`Url`] holds the query string and the user information it was given
//! and sends them with every request (IO-3), including those for the
//! locations derived from it with [`Location::resolve`] (IO-41); its
//! `Display` and `Debug` print neither (IO-4), and a location that cannot be
//! parsed is printed without any character that could belong to either. So
//! `Debug` prints a local path too, which may be a URL that lost its scheme;
//! `Display` prints it whole, as that of a file that is there.
//! References are resolved as RFC 3986 section 5.2 says, dot segments
//! removed. Parsing does not depend on the feature `remote`: a build without
//! network access still recognises a remote location and refuses to open it.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::Error;

/// Where a source is (IO-2): a local path, an `http` or `https` URL, or an
/// object of an S3 bucket.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Location {
    /// A path of the local file system.
    Local(LocalPath),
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

/// A path of the local file system: how it was given, which is what every message and
/// every result shows, and where it is.
///
/// A program that has lasr-rs inside may change its current directory while a run goes
/// on (BN-5). So the names of a run are bound to the directory in which it was started,
/// and neither way of taking the path is the one that comes by itself.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LocalPath {
    given: PathBuf,
    /// Of a relative one: the directory that it starts in, instead of the current one.
    from: Option<Arc<Path>>,
}

impl LocalPath {
    /// The path as it was given.
    pub fn given(&self) -> &Path {
        &self.given
    }

    /// The path for the system: absolute, once it is known where it starts.
    pub fn on_disk(&self) -> Cow<'_, Path> {
        match &self.from {
            Some(from) => from.join(&self.given).into(),
            None => (&*self.given).into(),
        }
    }

    /// A relative one that has no directory yet starts in this one.
    #[must_use]
    pub fn starting_in(self, directory: &Arc<Path>) -> Self {
        let from = self.from.clone();
        let from = from.or_else(|| self.given.is_relative().then(|| Arc::clone(directory)));
        Self { from, ..self }
    }

    /// The path that `name` makes of this one, which starts where this one does.
    #[must_use]
    pub fn renamed(&self, name: impl FnOnce(&Path) -> PathBuf) -> Self {
        Self {
            given: name(&self.given),
            from: self.from.clone(),
        }
    }
}

impl<P: Into<PathBuf>> From<P> for LocalPath {
    fn from(path: P) -> Self {
        Self {
            given: path.into(),
            from: None,
        }
    }
}

impl Location {
    /// A path of the local file system.
    pub fn local(path: impl Into<LocalPath>) -> Self {
        Self::Local(path.into())
    }

    /// A relative path starts in this directory ([`LocalPath::starting_in`]).
    #[must_use]
    pub fn starting_in(self, directory: &Arc<Path>) -> Self {
        match self {
            Self::Local(path) => Self::Local(path.starting_in(directory)),
            remote => remote,
        }
    }

    /// Parses a location as lasR pipelines give it (IO-2). A string is a URL
    /// when it starts with a scheme of two letters or more followed by
    /// `://`, so that Windows paths such as `C:\data` stay local paths. The
    /// GDAL prefixes `/vsicurl/` and `/vsis3/` map to the `http(s)://` and
    /// `s3://` forms; any other `/vsi…/` prefix is an error that names it,
    /// and so is a URL of another scheme. Spaces around the location are
    /// ignored. `http`, `https` or `s3` followed by `:` but not `://`, or by
    /// `//` without `:`, is an error, whose message shows the scheme alone,
    /// rather than a local path; so is any other text that holds `://`. An
    /// `http` or `https` URL with an `@` after its host is an error too
    /// (see [`Url::parse`]).
    pub fn parse(text: &str) -> Result<Self, Error> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::InvalidLocation {
                location: String::new(),
                reason: "the location is empty",
            });
        }
        if let Some(rest) = text.strip_prefix("/vsicurl/") {
            if let Some(start) = broken_scheme(rest) {
                return Err(broken(&format!("/vsicurl/{start}")));
            }
            return match url_scheme(rest) {
                Some(scheme) if is_http(scheme) => Url::parse(rest).map(Self::Http),
                _ => Err(Error::InvalidLocation {
                    location: redact(text),
                    reason: "/vsicurl/ must be followed by an http or https URL",
                }),
            };
        }
        if let Some(start) = broken_scheme(text) {
            return Err(broken(start));
        }
        if let Some(rest) = text.strip_prefix("/vsis3/") {
            return s3(rest, text, false);
        }
        if let Some(prefix) = vsi_prefix(text) {
            return Err(Error::UnsupportedPrefix {
                prefix: prefix.to_string(),
            });
        }
        match url_scheme(text) {
            Some(scheme) if is_http(scheme) => Url::parse(text).map(Self::Http),
            Some(scheme) if scheme.eq_ignore_ascii_case("s3") => s3(&text[5..], text, false),
            Some(scheme) => Err(Error::UnsupportedScheme {
                scheme: scheme.to_ascii_lowercase(),
            }),
            // Text before a URL, quotes or a byte-order mark, makes no
            // local path either.
            None if text.contains("://") => Err(Error::InvalidLocation {
                location: redact(text),
                reason: "a URL starts with http://, https:// or s3://, with nothing before it",
            }),
            None => Ok(Self::local(text)),
        }
    }

    /// Whether reading the location needs the network.
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local(_))
    }

    /// The location as a message shows it when nothing says that a file is
    /// there: a local path may then be a URL that lost its scheme, and is given
    /// without what could be a signature or a password (IO-4).
    pub fn shown_if_absent(&self) -> String {
        match self {
            Self::Local(path) => {
                let text = path.given().to_string_lossy();
                // The `?` with which Windows starts a full path starts no query.
                match text.strip_prefix(VERBATIM) {
                    Some(rest) => format!("{VERBATIM}{}", redact(rest)),
                    None => redact(&text),
                }
            }
            other => other.to_string(),
        }
    }

    /// The location of `reference` taken from this one, as the files of an
    /// EPT dataset are found from its `ept.json` and those of a virtual point
    /// cloud from its hrefs (IO-41).
    ///
    /// A full URL, `s3://` location or `/vsi…/` location is itself. Any
    /// other reference is resolved against this location as RFC 3986 section
    /// 5.2 resolves it, dot segments removed, but for the `..` of a local
    /// path, which the file system resolves: the parent of a directory that
    /// is a link is not the directory that holds the link. It is resolved
    /// from the root of the host, the
    /// bucket or the file system when it starts with `/` (on a local path,
    /// any absolute path is itself), else from the directory of this
    /// location. A URL keeps its query string when the reference, being
    /// neither a full URL nor `//host`, brings none, and never doubles it
    /// (IO-3). An empty reference is this location.
    ///
    /// A reference to an object of S3, a full location or one resolved from
    /// one, is a name: a `#` is part of its key. A `?` is refused, since it may
    /// start a signature pasted by mistake; what follows it is not shown
    /// (D153), nor is anything of a relative name that holds an `@`, which may
    /// end a password, or a `%40`, which may stand for one.
    ///
    /// A `://` before any `?` makes no name, whatever comes before it: such a
    /// reference is refused as [`parse`](Self::parse) refuses it.
    pub fn resolve(&self, reference: &str) -> Result<Self, Error> {
        let reference = reference.trim();
        if reference.is_empty() {
            return Ok(self.clone());
        }
        if let Some(rest) = reference.strip_prefix("/vsis3/") {
            return s3(rest, reference, true);
        }
        if url_scheme(reference).is_some_and(|s| s.eq_ignore_ascii_case("s3")) {
            return s3(&reference[5..], reference, true);
        }
        if holds_scheme(reference)
            || broken_scheme(reference).is_some()
            || vsi_prefix(reference).is_some()
        {
            return Self::parse(reference);
        }
        match self {
            Self::Http(url) => url
                .resolve_reference(reference, Strictness::Given)
                .map(Self::Http),
            Self::S3 { bucket, key } => {
                let (name, question) = match reference.split_once('?') {
                    Some((before, _)) => (before, true),
                    None => (reference, false),
                };
                let path = if name.starts_with('/') {
                    remove_dot_segments(name)
                } else {
                    let directory = key.rfind('/').map_or("", |at| &key[..=at]);
                    remove_dot_segments(&format!("/{directory}{name}"))
                };
                let resolved = Self::S3 {
                    bucket: bucket.clone(),
                    key: path.trim_start_matches('/').to_string(),
                };
                if question {
                    // An @ may end a password, which may hold a '?' (IO-4).
                    let location = if holds_at(reference) {
                        format!("s3://{bucket}/...")
                    } else {
                        resolved.to_string()
                    };
                    return Err(Error::InvalidLocation {
                        location,
                        reason: QUESTION_MARK,
                    });
                }
                Ok(resolved)
            }
            Self::Local(path) => {
                if Path::new(reference).has_root() {
                    return Ok(Self::local(reference));
                }
                let parent = path.given().parent();
                let mut resolved = parent.map(Path::to_path_buf).unwrap_or_default();
                let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
                for part in reference.split(separators) {
                    if !matches!(part, "" | ".") {
                        resolved.push(part);
                    }
                }
                // A catalog keeps one per source: no spare capacity.
                resolved.shrink_to_fit();
                Ok(Self::Local(path.renamed(|_| resolved)))
            }
        }
    }
}

/// Prints the location as a message may show it: a URL without its query
/// string and credentials (IO-4).
impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(path) => write!(f, "{}", path.given().display()),
            Self::Http(url) => write!(f, "{url}"),
            Self::S3 { bucket, key } => write!(f, "s3://{bucket}/{key}"),
        }
    }
}

/// Prints no query string and no credentials either (IO-4), also when a local
/// path is a URL that lost its scheme: nothing here says whether the file is
/// there, so that its path is printed as a message prints that of a file that
/// is not.
impl fmt::Debug for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(_) => (f.debug_tuple("Local"))
                .field(&self.shown_if_absent())
                .finish(),
            Self::Http(url) => f.debug_tuple("Http").field(url).finish(),
            Self::S3 { bucket, key } => (f.debug_struct("S3"))
                .field("bucket", bucket)
                .field("key", key)
                .finish(),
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
    /// The query string, without the `?`. The files of a VPC or of a dataset
    /// share that of its URL: a signature can take 1,500 bytes, and a VPC list
    /// 700,000 files.
    query: Option<Arc<str>>,
}

impl Url {
    /// Parses an `http` or `https` URL, spaces around it ignored. A fragment
    /// is dropped: it is never sent. The path is kept as given. User
    /// information is what precedes the last `@` of the host part; an `@`
    /// after the host, in the path, the query string or the fragment, makes
    /// the URL invalid: it is written `%40` there (IO-2).
    pub fn parse(text: &str) -> Result<Self, Error> {
        Self::parse_with(text, Strictness::Given)
    }

    /// [`Url::parse`], with the `@` rule of a URL a user gives, or without
    /// it for a URL a server sends.
    fn parse_with(text: &str, strictness: Strictness) -> Result<Self, Error> {
        let text = text.trim();
        let invalid = |reason| Error::InvalidLocation {
            location: redact(text),
            reason,
        };
        let (scheme, rest) = text
            .split_once("://")
            .ok_or_else(|| invalid("a URL starts with http:// or https://"))?;
        if !is_scheme(scheme) {
            return Err(invalid("a URL starts with http:// or https://"));
        }
        // An @ after the host would make what a message shows of the URL,
        // its host and path, part of user information that holds a / a ? or
        // a #: such a URL is refused, so that none that parses can print it.
        if strictness == Strictness::Given && at_after_host(rest) {
            return Err(invalid(
                "an @ after the host, in the path, the query string or the fragment, is \
                 written %40",
            ));
        }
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
            Some((before, query)) => (before, Some(query.into())),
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
        // Printed as a host, it could be a password (IO-4).
        if host.contains("%40") {
            return Err(invalid(
                "a host holds no %40: the @ after user information is written as it is",
            ));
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

    /// Whether the URL has a query string that is not empty, which is sent
    /// with every request and never printed. A `?` with nothing after it is
    /// sent too, and holds no signature (D154).
    pub fn has_query(&self) -> bool {
        self.query.as_deref().is_some_and(|query| !query.is_empty())
    }

    /// Whether the URL holds a name or a password before its host, which it never prints.
    pub fn has_user_info(&self) -> bool {
        self.userinfo.is_some()
    }

    /// The URL of a redirect's `Location`, resolved against this URL as RFC
    /// 3986 section 5.2 says: it carries its own query string, or this URL's
    /// when it has neither path nor query string.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn redirect(&self, location: &str) -> Result<Self, Error> {
        self.resolve_reference(location.trim(), Strictness::Sent)
    }

    /// Resolves a reference against this URL (RFC 3986, section 5.2.2), the
    /// fragment dropped and dot segments removed. A reference that a user
    /// gives, such as the files of an EPT dataset (IO-41), takes this URL's
    /// query string when, without scheme or host, it brings none (IO-3), and
    /// follows the `@` rule of [`Url::parse`]; a `Location` that a server
    /// sends follows RFC 3986 alone: only an empty path takes this URL's
    /// query string, and an `@` after the host is part of the path or the
    /// query string.
    fn resolve_reference(&self, reference: &str, strictness: Strictness) -> Result<Self, Error> {
        let inherit = strictness == Strictness::Given;
        let reference = reference.split('#').next().unwrap_or_default();
        if url_scheme(reference).is_some() || reference.starts_with("//") {
            let absolute = if reference.starts_with("//") {
                let scheme = if self.https { "https:" } else { "http:" };
                Self::parse_with(&format!("{scheme}{reference}"), strictness)?
            } else {
                Self::parse_with(reference, strictness)?
            };
            return Ok(Self {
                path: remove_dot_segments(&absolute.path),
                ..absolute
            });
        }
        let (path, query) = match reference.split_once('?') {
            Some((path, query)) => (path, Some(query.into())),
            None => (reference, None),
        };
        let (path, query) = if path.is_empty() {
            (self.path.clone(), query.or_else(|| self.query.clone()))
        } else {
            let query = query.or_else(|| self.query.clone().filter(|_| inherit));
            let merged = if path.starts_with('/') {
                path.to_string()
            } else {
                let directory = self.path.rfind('/').map_or("/", |at| &self.path[..=at]);
                format!("{directory}{path}")
            };
            (remove_dot_segments(&merged), query)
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

/// A location that could not be parsed, as a message may show it (IO-4):
/// without any character that could be user information, a query string or
/// a fragment, whatever the input. User information ends at the last `@`,
/// and may hold `/`, `?` and `#`; a query string starts at the first `?` or
/// `#`, and may hold `@`. When an `@` follows a `?` or a `#`, nothing after
/// the scheme can be told apart, and nothing after it is printed. A scheme
/// is printed only when it has the characters of one. After a scheme, what
/// stands for the port and is not a number is not printed either: it may be a
/// password whose `@` is missing. Nothing is printed after the scheme, or after
/// a `/vsicurl/` without one, when a `%40` follows the last `@`, or there is a
/// `%40` and no `@`. Quotes, a byte-order mark or other text before the scheme
/// change none of this; that text is printed as `...` when it holds a `:`, an
/// `@` or a `%40`, and may be a password itself.
///
/// A local path that cannot be opened is printed so too, and any by the `Debug`
/// of its [`Location`]: it may be a URL without its scheme. There a `%40`
/// without an `@` hides nothing: files have such names (D107).
pub(crate) fn redact(text: &str) -> String {
    let (head, rest) = url_head(text);
    // An @ written %40 may end a password too, also after another @. In a name
    // without scheme or @ it is no proof of one.
    let may_be_url = !head.is_empty() || text.contains("://") || rest.contains('@');
    let after = rest.rsplit('@').next().unwrap_or_default();
    if may_be_url && after.contains("%40") {
        return format!("{head}...");
    }
    let user_end = rest.rfind('@');
    let query_start = rest.find(['?', '#']);
    let rest = match (user_end, query_start) {
        (Some(user_end), Some(query_start)) if query_start < user_end => {
            return format!("{head}...");
        }
        (Some(user_end), _) => &rest[user_end + 1..],
        (None, _) => rest,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    if !head.is_empty() {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        // An IPv6 address has colons of its own, in brackets.
        let host = authority.find(']').map_or(0, |at| at + 1);
        if let Some(at) = authority[host..].find(':')
            && !authority[host + at + 1..]
                .bytes()
                .all(|b| b.is_ascii_digit())
        {
            return format!("{head}{}:...{path}", &authority[..host + at]);
        }
    }
    format!("{head}{rest}")
}

/// Splits a text that is no location after the scheme of its URL, or after a
/// `/vsicurl/` that no scheme follows: what may be printed of the first part,
/// empty when neither is found, and the rest.
fn url_head(text: &str) -> (String, &str) {
    // Only quotes and the like stand before it: a directory may have its name.
    let is_of_a_path = |c: char| c.is_alphanumeric() || c == '.';
    let prefix = match text.find("/vsicurl/") {
        Some(at) if !text[..at].contains(is_of_a_path) => at + 9,
        _ => 0,
    };
    let (prefix, rest) = text.split_at(prefix);
    let without_scheme = (prefix.to_owned(), rest);
    // The first `://` may be in a query string.
    let Some((before, after)) = rest.split_once("://") else {
        return without_scheme;
    };
    if before.contains(['?', '#']) {
        return without_scheme;
    }
    // The scheme is printed only when it has the characters of one.
    let is_of_a_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let scheme = before.rsplit(|c| !is_of_a_scheme(c)).next();
    let Some(scheme) = scheme.filter(|scheme| is_scheme(scheme)) else {
        return without_scheme;
    };
    let mut other = &before[..before.len() - scheme.len()];
    if other.contains(['@', ':']) || other.contains("%40") {
        // What looks like a scheme may be the end of a password.
        if !is_http(scheme) && !scheme.eq_ignore_ascii_case("s3") {
            return (format!("{prefix}..."), after);
        }
        other = "...";
    }
    (format!("{prefix}{other}{scheme}://"), after)
}

/// The error of a location whose scheme is known but whose `://` is
/// broken, given by its start. The rest is not shown: without `://` its
/// parts cannot be told apart (IO-4).
fn broken(start: &str) -> Error {
    Error::InvalidLocation {
        location: format!("{start}..."),
        reason: "a URL of this scheme starts with its name followed by ://",
    }
}

/// The start of `text` when it is `http`, `https` or `s3` followed by `:`
/// but not by `://`, as in `https:/host/x`, or by `//` without `:`, as in
/// `https//host/x`: the scheme with its `:` or its `//`.
fn broken_scheme(text: &str) -> Option<&str> {
    ["https", "http", "s3"].iter().find_map(|known| {
        let start = text.get(..known.len())?;
        let rest = &text[known.len()..];
        if !start.eq_ignore_ascii_case(known) {
            return None;
        }
        if let Some(after) = rest.strip_prefix(':') {
            (!after.starts_with("//")).then(|| &text[..=known.len()])
        } else {
            rest.starts_with("//").then(|| &text[..known.len() + 2])
        }
    })
}

/// Removes the dot segments of a path, as RFC 3986 section 5.2.4 does.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::new();
    let pop = |output: &mut String| match output.rfind('/') {
        Some(at) => output.truncate(at),
        None => output.clear(),
    };
    while !input.is_empty() {
        if input.starts_with("../") {
            input.drain(..3);
        } else if input.starts_with("./") {
            input.drain(..2);
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = "/".to_string();
        } else if input.starts_with("/../") {
            input.replace_range(..4, "/");
            pop(&mut output);
        } else if input == "/.." {
            input = "/".to_string();
            pop(&mut output);
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let from = usize::from(input.starts_with('/'));
            let end = input[from..].find('/').map_or(input.len(), |at| from + at);
            output.push_str(&input[..end]);
            input.drain(..end);
        }
    }
    output
}

/// Who wrote a URL: a user, whose URL follows the `@` rule of
/// [`Url::parse`], or a server, whose `Location` follows RFC 3986 alone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strictness {
    Given,
    Sent,
}

/// Whether `text` holds an `@`, or `%40` for one.
fn holds_at(text: &str) -> bool {
    text.contains('@') || text.contains("%40")
}

/// Whether `reference` holds a `://` before any `?`, after which it may be
/// part of a query string: it is then no name of a file.
pub(crate) fn holds_scheme(reference: &str) -> bool {
    let name = reference.split('?').next().unwrap_or_default();
    name.contains("://")
}

/// Whether an `@` follows the host of a URL given without its scheme: in
/// the path, the query string or the fragment (IO-2).
pub(crate) fn at_after_host(after_scheme: &str) -> bool {
    let host_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    after_scheme[host_end..].contains('@')
}

fn is_http(scheme: &str) -> bool {
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
}

/// The scheme of `text` when it starts with `scheme://`, the scheme being two
/// characters or more of RFC 3986 that start with a letter.
fn url_scheme(text: &str) -> Option<&str> {
    let (scheme, _) = text.split_once("://")?;
    is_scheme(scheme).then_some(scheme)
}

/// Whether `text` is a scheme of RFC 3986 of two characters or more: a
/// letter, then letters, digits, `+`, `-` and `.`.
fn is_scheme(text: &str) -> bool {
    let mut chars = text.chars();
    let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_valid = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    text.len() >= 2 && starts_with_letter && rest_valid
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

/// What a full path starts with that Windows gives (`canonicalize`).
const VERBATIM: &str = r"\\?\";

/// Why the name of an object of S3 in another file is refused (D153).
const QUESTION_MARK: &str = "the name holds a '?', which may start the signature of a URL pasted \
                             by mistake, so that what follows is not shown: list a signed URL as \
                             an https URL, or rename an object whose name holds a '?'";

/// An S3 location from `bucket/key`, the rest of `s3://` or `/vsis3/`
/// (IO-2). The bucket follows S3's rules for names, which leave no room for
/// user information; a `?` or a `#` is refused, since an S3 location takes
/// no query string and a signed URL is an `https` URL. A key that holds
/// either cannot be named, but for a `#` in one that another file lists
/// (`listed`, D153).
fn s3(rest: &str, text: &str, listed: bool) -> Result<Location, Error> {
    let prefix = &text[..text.len() - rest.len()];
    // Nothing of the rest is shown while it may hold anything.
    let hidden = |reason| Error::InvalidLocation {
        location: format!("{prefix}..."),
        reason,
    };
    if rest.contains('?') || !listed && rest.contains('#') {
        let reason = if listed {
            QUESTION_MARK
        } else {
            "an S3 location takes no query string or fragment: a signed URL is an https URL"
        };
        // Before an @ or without one, what is no bucket may be a user name and
        // a password.
        let bucket = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if rest.contains("%40") || !rest.contains('@') && !is_bucket(bucket) {
            return Err(hidden(reason));
        }
        return Err(Error::InvalidLocation {
            location: redact(text),
            reason,
        });
    }
    let (bucket, key) = rest
        .split_once('/')
        .ok_or_else(|| hidden("an S3 location needs a bucket and a key"))?;
    if !is_bucket(bucket) {
        return Err(hidden(
            "an S3 bucket is named by 3 to 63 lower-case letters, digits, dots and hyphens, \
             beginning and ending with a letter or a digit",
        ));
    }
    if key.is_empty() {
        return Err(Error::InvalidLocation {
            location: redact(text),
            reason: "the S3 location has no key",
        });
    }
    Ok(Location::S3 {
        bucket: bucket.to_string(),
        key: key.to_string(),
    })
}

/// Whether `name` follows S3's rules for the name of a bucket: 3 to 63
/// lower-case letters, digits, dots and hyphens, beginning and ending with a
/// letter or a digit.
#[cfg_attr(not(feature = "remote"), allow(dead_code))]
pub(crate) fn is_bucket(name: &str) -> bool {
    let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    (3..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        && edge(name.chars().next())
        && edge(name.chars().last())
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
    fn redaction_leaves_nothing_of_user_information_or_query() {
        let cases = [
            (
                "https://user:secret@h:8/p/a.las?sig=secret#frag",
                "https://h:8/p/a.las",
            ),
            (
                "https://user:wJalrXUtnFEMI/K7MDENG@h.example/x",
                "https://h.example/x",
            ),
            ("https://user:pa#ss@h/x", "https://..."),
            ("https://user:pa?ss@h/x", "https://..."),
            ("https://h/p?email=a@b.c", "https://..."),
            ("https://h/p#a@b", "https://..."),
            ("https://h/p@q?x=1", "https://q"),
            ("/vsicurl/ftp://u:secret@h/x", "/vsicurl/ftp://h/x"),
            ("plain/path?x", "plain/path"),
            ("\"https://secret%40h/x", "\"https://..."),
            ("\"https://u:secret/x\"", "\"https://u:.../x\""),
            (
                "\u{feff}/vsicurl/https://secret%40h/x",
                "\u{feff}/vsicurl/https://...",
            ),
            ("/vsicurl/secret%40h/x", "/vsicurl/..."),
            ("\"/vsicurl/u:secret/x", "\"/vsicurl/u:.../x"),
            ("1a://secret%40h/x", "..."),
            ("u%40h?x=https://o/x", "..."),
            // A %40 after another @, with a scheme or without.
            ("https://jane@secret%40h/x", "https://..."),
            ("//me@secret%40h/x", "..."),
            ("https://jane%40secret@h/x", "https://h/x"),
            // Text before the scheme that may be a password.
            ("x: https://u:secret/x", "...https://u:.../x"),
            ("u:secret/https://h/x", "...https://h/x"),
            ("secret%40h/https://h/x", "...https://h/x"),
            ("u@https://u:secret/x", "...https://u:.../x"),
            // A password that holds a `://`, of a URL without its scheme.
            ("u:secret://x@h/y", "...h/y"),
            ("jane@secret://x@h/y", "...h/y"),
            ("(see https://u:secret/x", "(see https://u:.../x"),
            ("../vsicurl/a%40b.las", "../vsicurl/a%40b.las"),
            ("data/https://h/x?secret", "data/https://h/x"),
            // Names of files.
            ("data/a%40b.las", "data/a%40b.las"),
            ("data/vsicurl/a%40b.las", "data/vsicurl/a%40b.las"),
        ];
        for (text, expected) in cases {
            assert_eq!(redact(text), expected, "{text}");
        }
    }

    #[test]
    fn a_path_that_may_be_a_url_is_shown_without_its_secrets() {
        for (path, shown) in [
            ("tiles/a%40b.las", "tiles/a%40b.las"),
            ("host/a.las?X-Amz-Signature=SECRET", "host/a.las"),
            ("user:SECRET@host/a.las", "host/a.las"),
            // As Windows gives a full path.
            (r"\\?\C:\tiles\a.las", r"\\?\C:\tiles\a.las"),
            (r"\\?\C:\a.las?X-Amz-Signature=SECRET", r"\\?\C:\a.las"),
        ] {
            let location = Location::local(path);
            assert_eq!(location.shown_if_absent(), shown);
        }
        let remote = Location::parse("https://host/a.las?SECRET").unwrap();
        assert_eq!(remote.shown_if_absent(), "https://host/a.las");
    }

    #[test]
    fn dot_segments_are_removed_as_rfc_3986_says() {
        for (path, expected) in [
            ("/a/b/c/./../../g", "/a/g"),
            ("mid/content=5/../6", "mid/6"),
            ("/a/b/../../../g", "/g"),
            ("/a/./b/", "/a/b/"),
            ("/a/b/..", "/a/"),
            ("/a/b/.", "/a/b/"),
            ("../x", "x"),
            ("/", "/"),
            ("", ""),
        ] {
            assert_eq!(remove_dot_segments(path), expected, "{path}");
        }
    }

    /// The examples of RFC 3986, section 5.4, but `g:h` and those with
    /// another scheme. Fragments are dropped: they are never sent.
    #[test]
    fn redirects_resolve_as_rfc_3986_says() {
        let base = Url::parse("http://a/b/c/d;p?q").unwrap();
        let cases = [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q"),
            ("g#s", "http://a/b/c/g"),
            ("g?y#s", "http://a/b/c/g?y"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g?y/../x", "http://a/b/c/g?y/../x"),
            ("g#s/./x", "http://a/b/c/g"),
            ("g#s/../x", "http://a/b/c/g"),
            ("http://other/x/../y?z", "http://other/y?z"),
        ];
        for (location, expected) in cases {
            let resolved = base.redirect(location).unwrap();
            assert_eq!(resolved.request_uri(), expected, "{location}");
        }
        // The user information stays with the host, never goes to another.
        let base = Url::parse("https://u:p@h:8443/a/b/ept.json?sig=1").unwrap();
        assert_eq!(
            base.redirect("c.json").unwrap().request_uri(),
            "https://u:p@h:8443/a/b/c.json"
        );
        assert_eq!(
            base.redirect("?v=2").unwrap().request_uri(),
            "https://u:p@h:8443/a/b/ept.json?v=2"
        );
        assert_eq!(
            base.redirect("//cdn.example/x").unwrap().request_uri(),
            "https://cdn.example/x"
        );
    }

    /// A `Location` that a server sends follows RFC 3986 alone: an `@` after
    /// the host is part of the path or the query string, where a URL that a
    /// user gives is refused for it.
    #[test]
    fn a_redirect_may_hold_an_at_sign_after_the_host() {
        let base = Url::parse("https://h.example/a/ept.json").unwrap();
        for (location, expected) in [
            (
                "https://o.example/p@q/x.laz?id=sa@proj",
                "https://o.example/p@q/x.laz?id=sa@proj",
            ),
            ("//o.example/p@q", "https://o.example/p@q"),
            ("/p@q.json?u=a@b", "https://h.example/p@q.json?u=a@b"),
        ] {
            assert_eq!(base.redirect(location).unwrap().request_uri(), expected);
        }
        assert!(Url::parse("https://o.example/p@q/x.laz").is_err());
        assert!(
            Location::parse("https://h.example/a/ept.json")
                .unwrap()
                .resolve("//o.example/p@q")
                .is_err()
        );
    }
}
