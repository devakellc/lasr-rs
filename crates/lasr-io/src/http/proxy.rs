//! Proxies from the environment (IO-16).
//!
//! `HTTPS_PROXY` serves `https` URLs and `HTTP_PROXY` `http` URLs; `ALL_PROXY`
//! serves both when the variable of the scheme is absent. Each name is also
//! accepted in lower case; when both cases are set, the upper-case one wins.
//! A variable set to an empty string counts as absent, as for curl.
//! `NO_PROXY` lists the hosts reached directly.
//!
//! `ureq` reads the proxy variables itself, applies the first it finds to
//! every scheme, and matches `NO_PROXY` by its own rules (`docs/benchmarks.md`,
//! P0-6). The client therefore gives `ureq` no proxy for the agent and picks
//! one per request here; a request that must never use a proxy, such as one
//! for the credential endpoints of S3 (IO-19), asks for none.

use ureq::{Proxy, ProxyProtocol};

use crate::env::Environment;
use crate::error::Error;
use crate::location::Url;

/// The variables of each scheme, in the order they are tried.
const HTTPS: [&str; 4] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
const HTTP: [&str; 4] = ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"];
const NO_PROXY: [&str; 2] = ["NO_PROXY", "no_proxy"];

/// The proxy of each scheme, and the hosts that no proxy serves.
pub(crate) struct Proxies {
    http: Option<Chosen>,
    https: Option<Chosen>,
    no_proxy: NoProxy,
}

/// A proxy, with the variable that gave it.
struct Chosen {
    variable: &'static str,
    proxy: Proxy,
}

impl Proxies {
    /// The proxies that `env` gives. A value that is not an HTTP or HTTPS
    /// proxy URL is an error that names its variable, not its value, which
    /// may hold credentials.
    pub(crate) fn from_env(env: &Environment) -> Result<Self, Error> {
        Ok(Self {
            http: choose(env, &HTTP)?,
            https: choose(env, &HTTPS)?,
            no_proxy: NoProxy::parse(env.first_set(&NO_PROXY).map_or("", |(_, value)| value)),
        })
    }

    /// The proxy for a request to `url`, `None` for a direct connection.
    pub(crate) fn for_url(&self, url: &Url) -> Option<&Proxy> {
        self.chosen(url).map(|chosen| &chosen.proxy)
    }

    /// The variable whose proxy serves `url`.
    #[cfg(test)]
    pub(crate) fn variable_for(&self, url: &Url) -> Option<&'static str> {
        self.chosen(url).map(|chosen| chosen.variable)
    }

    fn chosen(&self, url: &Url) -> Option<&Chosen> {
        let chosen = if url.is_https() {
            self.https.as_ref()
        } else {
            self.http.as_ref()
        }?;
        (!self.no_proxy.matches(url.host())).then_some(chosen)
    }
}

/// Prints the variables and the proxies' hosts, never their credentials.
impl std::fmt::Debug for Proxies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = |chosen: &Option<Chosen>| {
            chosen
                .as_ref()
                .map(|c| format!("{} ({}:{})", c.variable, c.proxy.host(), c.proxy.port()))
        };
        f.debug_struct("Proxies")
            .field("http", &shown(&self.http))
            .field("https", &shown(&self.https))
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

fn choose(env: &Environment, names: &[&'static str]) -> Result<Option<Chosen>, Error> {
    let Some((variable, value)) = env.first_set(names) else {
        return Ok(None);
    };
    let proxy = Proxy::new(value).map_err(|_| Error::Proxy {
        variable,
        reason: "the value is not a proxy URL",
    })?;
    match proxy.protocol() {
        ProxyProtocol::Http | ProxyProtocol::Https => Ok(Some(Chosen { variable, proxy })),
        _ => Err(Error::Proxy {
            variable,
            reason: "only HTTP and HTTPS proxies are supported",
        }),
    }
}

/// The hosts of `NO_PROXY`, matched as curl matches them, which is what lasR
/// does through GDAL: `*` matches every host; any other entry matches the
/// host it names and the hosts of its domain, with or without a leading `.`
/// or `*.`; case does not matter. IP addresses are compared as text. Ports
/// and address ranges are not understood: such an entry matches nothing.
#[derive(Debug, Default)]
struct NoProxy {
    all: bool,
    names: Vec<String>,
}

impl NoProxy {
    fn parse(value: &str) -> Self {
        let mut no_proxy = Self::default();
        for entry in value.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            if entry == "*" {
                no_proxy.all = true;
            } else {
                let name = entry.trim_start_matches('*').trim_start_matches('.');
                let name = name.trim_end_matches('.');
                let name = name.trim_start_matches('[').trim_end_matches(']');
                if !name.is_empty() {
                    no_proxy.names.push(name.to_ascii_lowercase());
                }
            }
        }
        no_proxy
    }

    fn matches(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.');
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let host = host.to_ascii_lowercase();
        self.all
            || self.names.iter().any(|name| {
                host == *name
                    || host
                        .strip_suffix(name.as_str())
                        .is_some_and(|rest| rest.ends_with('.'))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn proxies(vars: &[(&str, &str)]) -> Proxies {
        Proxies::from_env(&Environment::from_pairs(vars.iter().copied())).unwrap()
    }

    /// For each set of variables: the variable that serves `http` URLs, then
    /// the one that serves `https` URLs.
    #[test]
    fn each_variable_case_and_scheme() {
        let p = "http://proxy:3128";
        let q = "http://other:3128";
        type Case<'a> = (&'a [(&'a str, &'a str)], Option<&'a str>, Option<&'a str>);
        let cases: &[Case] = &[
            (&[], None, None),
            (&[("HTTP_PROXY", p)], Some("HTTP_PROXY"), None),
            (&[("http_proxy", p)], Some("http_proxy"), None),
            (&[("HTTPS_PROXY", p)], None, Some("HTTPS_PROXY")),
            (&[("https_proxy", p)], None, Some("https_proxy")),
            (&[("ALL_PROXY", p)], Some("ALL_PROXY"), Some("ALL_PROXY")),
            (&[("all_proxy", p)], Some("all_proxy"), Some("all_proxy")),
            // Upper case wins when both cases are set.
            (
                &[("HTTP_PROXY", p), ("http_proxy", q)],
                Some("HTTP_PROXY"),
                None,
            ),
            (
                &[("HTTPS_PROXY", p), ("https_proxy", q)],
                None,
                Some("HTTPS_PROXY"),
            ),
            (
                &[("ALL_PROXY", p), ("all_proxy", q)],
                Some("ALL_PROXY"),
                Some("ALL_PROXY"),
            ),
            // The variable of the scheme wins over ALL_PROXY, in either case.
            (
                &[("ALL_PROXY", p), ("https_proxy", q)],
                Some("ALL_PROXY"),
                Some("https_proxy"),
            ),
            (
                &[("all_proxy", p), ("HTTP_PROXY", q)],
                Some("HTTP_PROXY"),
                Some("all_proxy"),
            ),
            (
                &[("HTTP_PROXY", p), ("HTTPS_PROXY", q), ("ALL_PROXY", p)],
                Some("HTTP_PROXY"),
                Some("HTTPS_PROXY"),
            ),
            // An empty value counts as absent.
            (
                &[("HTTPS_PROXY", ""), ("https_proxy", q)],
                None,
                Some("https_proxy"),
            ),
            (
                &[("HTTPS_PROXY", ""), ("ALL_PROXY", p)],
                Some("ALL_PROXY"),
                Some("ALL_PROXY"),
            ),
            // Names in another case are not proxy variables.
            (&[("Https_Proxy", p), ("HTTP_proxy", p)], None, None),
        ];
        for (vars, http, https) in cases {
            let proxies = proxies(vars);
            assert_eq!(
                proxies.variable_for(&url("http://h/x")),
                *http,
                "http with {vars:?}"
            );
            assert_eq!(
                proxies.variable_for(&url("https://h/x")),
                *https,
                "https with {vars:?}"
            );
        }
    }

    #[test]
    fn the_proxy_is_the_value_of_the_variable() {
        let proxies = proxies(&[
            ("HTTPS_PROXY", "https://secure.example:8443"),
            ("http_proxy", "plain.example:3128"),
        ]);
        let https = proxies.for_url(&url("https://h/x")).unwrap();
        assert_eq!((https.host(), https.port()), ("secure.example", 8443));
        assert_eq!(https.protocol(), ProxyProtocol::Https);
        let http = proxies.for_url(&url("http://h/x")).unwrap();
        assert_eq!((http.host(), http.port()), ("plain.example", 3128));
        assert_eq!(http.protocol(), ProxyProtocol::Http);
    }

    #[test]
    fn no_proxy_in_either_case() {
        for (name, value) in [("NO_PROXY", "h"), ("no_proxy", "h")] {
            let proxies = proxies(&[("ALL_PROXY", "http://p:1"), (name, value)]);
            assert_eq!(proxies.variable_for(&url("https://h/x")), None, "{name}");
            assert_eq!(
                proxies.variable_for(&url("https://g/x")),
                Some("ALL_PROXY"),
                "{name}"
            );
        }
        let both = proxies(&[
            ("ALL_PROXY", "http://p:1"),
            ("NO_PROXY", "a"),
            ("no_proxy", "b"),
        ]);
        assert_eq!(both.variable_for(&url("http://a/x")), None);
        assert_eq!(both.variable_for(&url("http://b/x")), Some("ALL_PROXY"));
    }

    #[test]
    fn no_proxy_matches_hosts_and_domains_as_curl_does() {
        let no_proxy = NoProxy::parse(" example.com, .internal ,*.corp, 10.0.0.1,[::1],LOCALHOST,");
        for host in [
            "example.com",
            "www.example.com",
            "a.b.example.com",
            "EXAMPLE.COM",
            "example.com.",
            "internal",
            "db.internal",
            "corp",
            "x.corp",
            "10.0.0.1",
            "[::1]",
            "localhost",
        ] {
            assert!(no_proxy.matches(host), "{host}");
        }
        for host in [
            "notexample.com",
            "example.com.evil",
            "example.org",
            "10.0.0.10",
            "localhost2",
        ] {
            assert!(!no_proxy.matches(host), "{host}");
        }
        assert!(NoProxy::parse("*").matches("anything"));
        assert!(!NoProxy::parse("").matches("anything"));
        assert!(!NoProxy::parse("host:8080").matches("host"));
    }

    #[test]
    fn unusable_proxies_name_their_variable_and_hide_their_value() {
        for (name, value, reason) in [
            ("HTTPS_PROXY", "socks5://user:secret@h:1080", "only HTTP"),
            ("all_proxy", "ftp://user:secret@h", "not a proxy URL"),
            ("HTTP_PROXY", "http://user:secret@", "not a proxy URL"),
        ] {
            let env = Environment::from_pairs([(name, value)]);
            let error = Proxies::from_env(&env).unwrap_err();
            let message = error.to_string();
            assert!(message.contains(name), "{message}");
            assert!(message.contains(reason), "{message}");
            assert!(!message.contains("secret"), "{message}");
            assert!(!format!("{error:?}").contains("secret"));
        }
    }

    #[test]
    fn debug_hides_proxy_credentials() {
        let proxies = proxies(&[("HTTPS_PROXY", "http://user:secret@proxy:3128")]);
        let shown = format!("{proxies:?}");
        assert!(shown.contains("HTTPS_PROXY (proxy:3128)"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
    }
}
