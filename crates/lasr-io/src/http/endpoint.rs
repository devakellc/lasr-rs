//! The client of the credential endpoints of IO-19: the container endpoint
//! and the EC2 metadata service.
//!
//! It is apart from [`HttpClient`](super::HttpClient), whose requests are
//! those of objects: ranged GETs without limit on their size, through the
//! proxies of IO-16, bounded by timeouts that restart with each byte and by
//! a minimum rate. A credential endpoint is asked for a few hundred bytes,
//! by GET or PUT, never through a proxy, and the whole request, from the
//! name of the host to the last byte of the answer, ends by a deadline.

use std::fmt;
use std::io::Read;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use ureq::Agent;
use ureq::config::Config;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::unversioned::transport::DefaultConnector;

use super::{NamingResolver, classify, roots};
use crate::env::Environment;
use crate::error::{Error, Failure};
use crate::s3::{EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints, MAX_ANSWER, Method};

/// Sends requests to the credential endpoints over the network. The bundles
/// of trusted certificates (IO-16) are read with the first `https` endpoint:
/// most are `http` at an address of the machine itself.
pub struct EndpointClient {
    env: Environment,
    http: Agent,
    https: Mutex<Option<Agent>>,
}

impl EndpointClient {
    /// A client that trusts the certificates that `env` gives (IO-16). It
    /// reads no other variable, and no proxy.
    pub fn new(env: Environment) -> Self {
        Self {
            env,
            http: agent(None),
            https: Mutex::new(None),
        }
    }

    fn https(&self) -> Result<Agent, EndpointFailure> {
        let mut agent_made = self.https.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(agent) = agent_made.as_ref() {
            return Ok(agent.clone());
        }
        let (roots, _) = roots::trusted_roots(&self.env).map_err(|error| EndpointFailure {
            transient: false,
            // Without the path, which is what the variable holds.
            cause: match error {
                Error::Bundle {
                    variable, reason, ..
                } => format!("the certificate bundle named by {variable} cannot be read: {reason}"),
                _ => "the trusted certificates cannot be read".to_string(),
            },
        })?;
        Ok(agent_made.insert(agent(Some(roots))).clone())
    }
}

impl fmt::Debug for EndpointClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EndpointClient").finish_non_exhaustive()
    }
}

/// A message without the host that was asked, which is part of what a variable
/// holds: rustls names it, in quotes, when a certificate is not for it. The
/// names that the certificate is for stay: the server shows them to everyone.
fn without_host(cause: &str, host: &str) -> String {
    let name = host.trim_start_matches('[').trim_end_matches(']');
    cause.replace(
        &format!("for name \"{name}\""),
        "for the host of the endpoint",
    )
}

fn agent(roots: Option<RootCerts>) -> Agent {
    let mut config = Config::builder()
        .proxy(None)
        .http_status_as_error(false)
        .max_redirects(0)
        .accept_encoding("identity");
    if let Some(roots) = roots {
        config = config.tls_config(TlsConfig::builder().root_certs(roots).build());
    }
    Agent::with_parts(
        config.build(),
        DefaultConnector::default(),
        NamingResolver::default(),
    )
}

impl Endpoints for EndpointClient {
    fn send(&self, request: &EndpointRequest<'_>) -> Result<EndpointAnswer, EndpointFailure> {
        let failure = |(failure, cause): (Failure, String)| EndpointFailure {
            transient: failure.is_transient(),
            cause: without_host(&cause, request.url.host()),
        };
        let agent = if request.url.is_https() {
            self.https()?
        } else {
            self.http.clone()
        };
        let left = request.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(EndpointFailure {
                transient: true,
                cause: "there was no time left to ask it".to_string(),
            });
        }
        let uri = request.url.request_uri();
        // The timeout covers the call and its body, checked before each read
        // from the socket: an answer that trickles in does not extend it.
        let response = match request.method {
            Method::Get => {
                let mut get = agent.get(uri);
                for (name, value) in &request.headers {
                    get = get.header(*name, value);
                }
                get.config().timeout_global(Some(left)).build().call()
            }
            Method::Put => {
                let mut put = agent.put(uri);
                for (name, value) in &request.headers {
                    put = put.header(*name, value);
                }
                put.config().timeout_global(Some(left)).build().send_empty()
            }
        }
        .map_err(|error| failure(classify(error)))?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_ANSWER as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|error| failure(classify(ureq::Error::from(error))))?;
        if body.len() > MAX_ANSWER {
            return Err(EndpointFailure {
                transient: false,
                cause: format!("its answer is longer than {MAX_ANSWER} bytes"),
            });
        }
        Ok(EndpointAnswer { status, body })
    }
}

#[cfg(test)]
mod tests {
    use super::without_host;

    #[test]
    fn only_the_host_that_was_asked_is_left_out() {
        let cause = |name: &str| {
            format!(
                "TLS: invalid peer certificate: certificate not valid for name \"{name}\"; \
                 certificate is only valid for DnsName(\"other.example\")"
            )
        };
        let expected = "TLS: invalid peer certificate: certificate not valid for the host of the \
                        endpoint; certificate is only valid for DnsName(\"other.example\")";
        for (host, name) in [
            ("secret.example", "secret.example"),
            // A name of a letter, found in every word.
            ("e", "e"),
            ("[::1]", "::1"),
        ] {
            assert_eq!(without_host(&cause(name), host), expected);
        }
        assert_eq!(
            without_host("the connection was refused", "e"),
            "the connection was refused"
        );
    }
}
