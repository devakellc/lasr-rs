//! Trusted root certificates (IO-16, D20): the public roots of
//! `webpki-root-certs` plus the certificates of the PEM bundles that
//! `SSL_CERT_FILE` and `AWS_CA_BUNDLE` name.
//!
//! `ureq` takes extra roots only as a list that replaces its own, so the
//! public roots are given as certificates together with the bundles'.
//! rustls drops a root it cannot parse without a word, so each certificate
//! of a bundle is checked here to have the structure of an X.509
//! certificate, as webpki reads it, and one that has not is an error that
//! names the bundle.

use std::io::Read;
use std::path::PathBuf;

use ureq::tls::{Certificate, PemItem, RootCerts};

use crate::env::Environment;
use crate::error::Error;

/// The variables that name a bundle, each read when it is set.
const BUNDLES: [&str; 2] = ["SSL_CERT_FILE", "AWS_CA_BUNDLE"];

/// The longest bundle that is read, in bytes: some 40 times the public roots
/// that systems install, a few hundred KB (EN-42).
const MAX_BUNDLE: u64 = 16 << 20;

/// The roots to trust, and how many of them come from the bundles. A bundle
/// that cannot be read, is not PEM, holds no certificate or holds a
/// certificate that is not one is an error that names it.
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
        let mut pem = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(MAX_BUNDLE + 1).read_to_end(&mut pem))
            .map_err(|e| error(e.to_string()))?;
        if pem.len() as u64 > MAX_BUNDLE {
            return Err(error(format!("it is longer than {MAX_BUNDLE} bytes")));
        }
        let mut found = 0;
        for item in ureq::tls::parse_pem(&pem) {
            match item {
                Ok(PemItem::Certificate(certificate)) => {
                    found += 1;
                    if !is_certificate(certificate.der()) {
                        return Err(error(format!(
                            "its certificate {found} is not a valid X.509 certificate"
                        )));
                    }
                    roots.push(certificate);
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

/// Whether `der` has the structure of an X.509 certificate, as webpki
/// reads a trust anchor (RFC 5280, section 4.1): a sequence of the signed
/// part, the signature algorithm and the signature, with nothing after it;
/// the signed part holding a version, a serial number, the signature
/// algorithm, the issuer, the validity, the subject and the public key.
fn is_certificate(der: &[u8]) -> bool {
    const SEQUENCE: u8 = 0x30;
    const INTEGER: u8 = 0x02;
    const BIT_STRING: u8 = 0x03;
    const VERSION: u8 = 0xa0;
    let Some((SEQUENCE, certificate, [])) = element(der) else {
        return false;
    };
    let Some((SEQUENCE, signed, rest)) = element(certificate) else {
        return false;
    };
    let Some((SEQUENCE, algorithm, rest)) = element(rest) else {
        return false;
    };
    if !matches!(element(rest), Some((BIT_STRING, _, []))) {
        return false;
    }
    let mut fields = signed;
    let mut next = |tag: u8| match element(fields) {
        Some((found, value, rest)) if found == tag => {
            fields = rest;
            Some(value)
        }
        _ => None,
    };
    // The version is absent from a certificate of version 1.
    let _ = next(VERSION);
    next(INTEGER).is_some()
        && next(SEQUENCE).is_some_and(|inner| inner == algorithm)
        && (0..4).all(|_| next(SEQUENCE).is_some())
}

/// The first element of DER: its tag, its value and what follows it.
fn element(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = der.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let (bytes, rest) = rest.split_at(count);
        let length = bytes
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        (length, rest)
    };
    (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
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
        // Three bytes of zeros: PEM, but no certificate.
        let zeros = bundle(
            "zeros.pem",
            b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        );
        // The CA's certificate cut short, after a valid one.
        let ca = std::str::from_utf8(CA).unwrap();
        let body: String = ca
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect();
        let cut = format!(
            "{ca}-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            &body[..body.len() / 2 / 4 * 4]
        );
        let cut = bundle("cut.pem", cut.as_bytes());
        for (variable, path, reason) in [
            ("SSL_CERT_FILE", &missing, ""),
            ("AWS_CA_BUNDLE", &not_pem, "not a valid PEM file"),
            ("SSL_CERT_FILE", &empty, "holds no certificate"),
            (
                "SSL_CERT_FILE",
                &zeros,
                "certificate 1 is not a valid X.509",
            ),
            ("AWS_CA_BUNDLE", &cut, "certificate 2 is not a valid X.509"),
        ] {
            let env = Environment::from_pairs([(variable, path.to_str().unwrap())]);
            let message = trusted_roots(&env).unwrap_err().to_string();
            assert!(message.contains(variable), "{message}");
            assert!(message.contains(&path.display().to_string()), "{message}");
            assert!(message.contains(reason), "{message}");
        }
    }

    /// The check accepts every public root, and the certificates of the
    /// test server.
    #[test]
    fn real_certificates_have_the_structure() {
        for root in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
            assert!(is_certificate(root.as_ref()));
        }
        for pem in [
            CA,
            include_bytes!("../../tests/test_server/tls/server.pem"),
            include_bytes!("../../tests/test_server/tls/other-name.pem"),
        ] {
            for item in ureq::tls::parse_pem(pem) {
                let Ok(PemItem::Certificate(certificate)) = item else {
                    panic!("not a certificate");
                };
                assert!(is_certificate(certificate.der()));
                let der = certificate.der();
                assert!(!is_certificate(&der[..der.len() - 1]));
                let mut trailing = der.to_vec();
                trailing.push(0);
                assert!(!is_certificate(&trailing));
            }
        }
        assert!(!is_certificate(&[]));
        assert!(!is_certificate(&[0x30, 0x80, 0, 0]));
    }
}
