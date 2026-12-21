//! Trusted root certificates (IO-16, D20): the public roots of
//! `webpki-root-certs` plus the certificates of the PEM bundles that
//! `SSL_CERT_FILE` and `AWS_CA_BUNDLE` name.
//!
//! `ureq` takes extra roots only as a list that replaces its own, so the
//! public roots are given as certificates together with the bundles'.

use std::path::PathBuf;

use ureq::tls::{Certificate, PemItem, RootCerts};

use crate::env::Environment;
use crate::error::Error;

/// The variables that name a bundle, each read when it is set.
const BUNDLES: [&str; 2] = ["SSL_CERT_FILE", "AWS_CA_BUNDLE"];

/// The roots to trust, and how many of them come from the bundles. A bundle
/// that cannot be read, is not PEM, or holds no certificate is an error that
/// names it.
pub(crate) fn trusted_roots(env: &Environment) -> Result<(RootCerts, usize), Error> {
    let mut roots: Vec<Certificate<'static>> = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|root| Certificate::from_der(root.as_ref()))
        .collect();
    let public = roots.len();
    for variable in BUNDLES {
        let Some((variable, path)) = env.first_set(&[variable]) else {
            continue;
        };
        let path = PathBuf::from(path);
        let error = |reason: String| Error::Bundle {
            variable,
            path: path.clone(),
            reason,
        };
        let pem = std::fs::read(&path).map_err(|e| error(e.to_string()))?;
        let mut found = 0;
        for item in ureq::tls::parse_pem(&pem) {
            match item {
                Ok(PemItem::Certificate(certificate)) => {
                    roots.push(certificate);
                    found += 1;
                }
                Ok(_) => {}
                Err(_) => return Err(error("it is not a valid PEM file".to_string())),
            }
        }
        if found == 0 {
            return Err(error("it holds no certificate".to_string()));
        }
    }
    let added = roots.len() - public;
    Ok((RootCerts::new_with_certs(&roots), added))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The certificate of the private CA of the test server.
    const CA: &[u8] = include_bytes!("../../tests/test_server/tls/ca.pem");

    fn count(roots: &RootCerts) -> usize {
        match roots {
            RootCerts::Specific(certificates) => certificates.len(),
            other => panic!("roots given as {other:?}"),
        }
    }

    fn bundle(name: &str, content: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lasr-io-roots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn the_public_roots_without_bundle() {
        let (roots, added) = trusted_roots(&Environment::default()).unwrap();
        assert_eq!(added, 0);
        assert_eq!(
            count(&roots),
            webpki_root_certs::TLS_SERVER_ROOT_CERTS.len()
        );
        assert!(count(&roots) > 100);
    }

    #[test]
    fn bundles_add_to_the_public_roots() {
        let path = bundle("ca.pem", CA);
        let path = path.to_str().unwrap();
        let public = webpki_root_certs::TLS_SERVER_ROOT_CERTS.len();
        for (vars, expected) in [
            (vec![("SSL_CERT_FILE", path)], 1),
            (vec![("AWS_CA_BUNDLE", path)], 1),
            (vec![("SSL_CERT_FILE", path), ("AWS_CA_BUNDLE", path)], 2),
            (vec![("SSL_CERT_FILE", "")], 0),
        ] {
            let (roots, added) = trusted_roots(&Environment::from_pairs(vars)).unwrap();
            assert_eq!(added, expected);
            assert_eq!(count(&roots), public + expected);
        }
    }

    #[test]
    fn an_unreadable_bundle_is_an_error_that_names_it() {
        let missing = std::env::temp_dir().join("lasr-io-no-such-bundle.pem");
        let not_pem = bundle("not-pem.pem", b"-----BEGIN CERTIFICATE-----\nnot base64\n");
        let empty = bundle("empty.pem", b"no certificate here\n");
        for (variable, path, reason) in [
            ("SSL_CERT_FILE", &missing, ""),
            ("AWS_CA_BUNDLE", &not_pem, "not a valid PEM file"),
            ("SSL_CERT_FILE", &empty, "holds no certificate"),
        ] {
            let env = Environment::from_pairs([(variable, path.to_str().unwrap())]);
            let message = trusted_roots(&env).unwrap_err().to_string();
            assert!(message.contains(variable), "{message}");
            assert!(message.contains(&path.display().to_string()), "{message}");
            assert!(message.contains(reason), "{message}");
        }
    }
}
