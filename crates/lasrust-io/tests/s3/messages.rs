//! The rule that no message shows what a variable, a file or an endpoint
//! holds (IO-4): a secret put in the wrong place must not reach a log. Each
//! place is given secrets of many shapes in turn, among setups that make the
//! others look at it.
//!
//! The rule is that of messages, errors and warnings, and of the `Debug` of
//! the chain and its credentials. The `Debug` of `S3Access` and `S3Request`
//! shows a URL, as IO-4 lets any: the scheme, host, port and path of the
//! endpoint, the bucket and the key, never user information or a query
//! string, which an endpoint cannot have, nor the value of a header
//! (`src/s3/tests.rs`).

use std::collections::BTreeSet;

use lasrust_io::s3::{CredentialChain, EndpointAnswer, S3Access};
use lasrust_io::{ByteSources, HttpSettings, Location};

use super::test_server::{Fault, TestServer};
use super::{Fakes, WHOLE, instance, json, ok, status};

/// What a message must not hold, in any case: hosts are put in lower case.
const SECRET: &str = "qzxj";

/// Every variable that S3 access reads.
const VARIABLES: [&str; 33] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_CONFIG_FILE",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_DEFAULT_PROFILE",
    "AWS_DEFAULT_REGION",
    "AWS_EC2_METADATA_DISABLED",
    "AWS_EC2_METADATA_SERVICE_ENDPOINT",
    "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE",
    "AWS_ENDPOINT_URL",
    "AWS_ENDPOINT_URL_S3",
    "AWS_HTTPS",
    "AWS_IGNORE_CONFIGURED_ENDPOINT_URLS",
    "AWS_NO_SIGN_REQUEST",
    "AWS_PROFILE",
    "AWS_REGION",
    "AWS_REQUEST_PAYER",
    "AWS_ROLE_ARN",
    "AWS_S3_ENDPOINT",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_USE_DUALSTACK_ENDPOINT",
    "AWS_USE_FIPS_ENDPOINT",
    "AWS_VIRTUAL_HOSTING",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERPROFILE",
    // Read by the client of the endpoints, tested with it.
    "AWS_CA_BUNDLE",
];

/// A secret as it may be put in a place: alone, with what makes each parser
/// go further, and with what breaks a line or a header.
const SHAPES: [&str; 16] = [
    "QZXJ",
    "QZXJ/+=",
    "Bearer QZXJ",
    "QZXJ\nforged line",
    "\r\nQZXJ",
    "\u{e9}QZXJ",
    "/QZXJ",
    "~/QZXJ",
    "@QZXJ",
    "QZXJ:9000",
    "http://QZXJ",
    "http://user:QZXJ@host",
    "http://host/QZXJ%",
    "https://QZXJ:port",
    "ftp://QZXJ",
    "a, QZXJ",
];

/// Setups that make S3 access look at one place or another.
const SETUPS: [&[(&str, &str)]; 7] = [
    &[],
    &[("HOME", "/home/user")],
    &[("AWS_ACCESS_KEY_ID", "A"), ("AWS_SECRET_ACCESS_KEY", "s")],
    &[("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/x")],
    &[("AWS_S3_ENDPOINT", "store.example")],
    &[("AWS_EC2_METADATA_DISABLED", "true")],
    &[("AWS_CONFIG_FILE", "/none")],
];

/// Does everything that can fail, and checks what it says. Returns how many
/// errors there were.
fn check(fakes: &std::sync::Arc<Fakes>, env: &[(&str, &str)]) -> usize {
    let mut errors = Vec::new();
    let mut shown = Vec::new();
    match S3Access::new(fakes.outside(env)) {
        Err(error) => errors.push(error),
        Ok(access) => {
            shown.push(format!("{:?}", access.chain()));
            errors.extend(access.get("bucket", "key", &WHOLE, None).err());
            let warnings = access.warnings();
            shown.extend(warnings.iter().map(|w| format!("{w} {w:?}")));
        }
    }
    let chain = CredentialChain::new(fakes.outside(env));
    match chain.credentials() {
        Err(error) => errors.push(error),
        Ok(credentials) => shown.push(format!("{credentials:?}")),
    }
    shown.extend(errors.iter().map(|error| format!("{error} {error:?}")));
    for text in shown {
        assert!(!text.to_lowercase().contains(SECRET), "{env:?}: {text}");
        assert!(!text.contains('\n'), "{env:?}: {text}");
    }
    errors.len()
}

#[test]
fn no_message_shows_what_a_variable_holds() {
    let fakes = Fakes::new();
    for variable in VARIABLES {
        let mut errors = 0;
        for shape in SHAPES {
            for setup in SETUPS {
                // Names are case sensitive, and a name given twice keeps its
                // last value.
                errors += check(&fakes, &[setup, &[(variable, shape)]].concat());
            }
        }
        // The variables that hold nothing that can be wrong.
        let quiet = ["AWS_CA_BUNDLE", "HOMEDRIVE", "HOMEPATH", "USERPROFILE"];
        assert!(errors > 0 || quiet.contains(&variable), "{variable}");
    }
}

/// The list above is that of the sources: a variable added there and not here
/// fails.
#[test]
fn every_variable_is_tested() {
    let mut read = BTreeSet::new();
    let sources = concat!(env!("CARGO_MANIFEST_DIR"), "/src/s3");
    let mut texts = vec![include_str!("../../src/http/endpoint.rs").to_string()];
    for entry in std::fs::read_dir(sources).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().unwrap() != "tests.rs" {
            texts.push(std::fs::read_to_string(path).unwrap());
        }
    }
    for text in &texts {
        // The code, without the tests at its end.
        let text = text.split("#[cfg(test)]").next().unwrap();
        for word in text.split('"').skip(1).step_by(2) {
            let is_name = word.len() > 3
                && word
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            if is_name
                && (word.starts_with("AWS_") || word.starts_with("HOME") || word == "USERPROFILE")
            {
                read.insert(word.to_string());
            }
        }
    }
    let mut tested: BTreeSet<String> = VARIABLES.iter().map(|name| name.to_string()).collect();
    tested.remove("AWS_CA_BUNDLE");
    assert_eq!(read, tested);
}

#[test]
fn no_message_shows_what_a_shared_file_holds() {
    let settings = [
        "aws_access_key_id",
        "aws_secret_access_key",
        "aws_session_token",
        "region",
        "endpoint_url",
        "services",
        "ignore_configured_endpoint_urls",
        "use_fips_endpoint",
        "use_dualstack_endpoint",
        "role_arn",
        "sso_QZXJ",
        "credential_process",
        "login_session",
        "web_identity_token_file",
        "credential_source",
        "source_profile",
        "QZXJ",
    ];
    let keys = "aws_access_key_id = A\naws_secret_access_key = s\n";
    let mut errors = 0;
    for file in ["/home/user/.aws/credentials", "/home/user/.aws/config"] {
        for shape in SHAPES {
            let mut texts = vec![
                shape.to_string(),
                format!("[{shape}"),
                format!("[default] {shape}"),
                format!("[default]\n{shape}"),
                format!(
                    "[default]\nservices = {shape}\n[services {shape}]\ns3 =\n endpoint_url = {shape}\n"
                ),
            ];
            for setting in settings {
                texts.push(format!("[default]\n{setting} = {shape}\n"));
                // Beside keys, which it then replaces or comes with.
                texts.push(format!("[default]\n{setting} = {shape}\n{keys}"));
                let others = keys.lines().filter(|line| !line.starts_with(setting));
                let others: String = others.map(|line| format!("{line}\n")).collect();
                texts.push(format!("[default]\n{others}{setting} = {shape}\n"));
            }
            for text in texts {
                let fakes = Fakes::new();
                fakes.file(file, &text);
                errors += check(&fakes, &[("HOME", "/home/user")]);
            }
        }
    }
    assert!(errors > 1000, "{errors}");
}

#[test]
fn no_message_shows_what_an_endpoint_sends() {
    let container = [("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/x")];
    let mut errors = 0;
    for shape in SHAPES {
        let field = |name: &str| {
            let text = shape.replace('\n', "\\n").replace('\r', "\\r");
            json("A", None).replacen('{', &format!("{{\"{name}\":\"{text}\","), 1)
        };
        let mut bodies = vec![shape.to_string(), format!("[\"{shape}\"]")];
        // Two of a name: the last counts, so the others are left out.
        for name in ["Code", "Expiration"] {
            bodies.push(field(name));
        }
        for name in ["AccessKeyId", "SecretAccessKey", "Token"] {
            bodies.push(field("Other").replace(&format!("\"{name}\""), "\"Unknown\""));
            bodies.push(format!("{{\"{name}\":\"{}\"}}", shape.escape_default()));
        }
        for body in bodies {
            let fakes = Fakes::new();
            let sent = body.clone();
            fakes.answer(move |_| ok(sent.clone()));
            errors += check(&fakes, &container);
            let sent = body.clone();
            fakes.answer(move |asked| instance(asked, &sent));
            errors += check(&fakes, &[]);
            // As the token, as the list of roles, and with a status.
            let sent = body.clone();
            fakes.answer(move |_| ok(sent.clone()));
            errors += check(&fakes, &[]);
            let sent = body.clone();
            fakes.answer(move |asked| {
                if asked.url.ends_with("/token") {
                    return ok("token");
                }
                status(500).map(|answer| EndpointAnswer {
                    body: sent.clone().into_bytes(),
                    ..answer
                })
            });
            errors += check(&fakes, &[]);
            errors += check(&fakes, &container);
        }
    }
    assert!(errors > 500, "{errors}");
}

/// S3, and whatever answers in its place, sends back what it was sent: the
/// session token in the canonical request of `SignatureDoesNotMatch`, the key
/// in `InvalidAccessKeyId`. Nothing of it reaches the error of a read, nor
/// the `Debug` of anything on the way, wherever it is put.
#[test]
fn no_message_shows_what_s3_sends_back() {
    let server = TestServer::start();
    let url = server.url("");
    let env = [
        ("AWS_ACCESS_KEY_ID", "QZXJID"),
        ("AWS_SECRET_ACCESS_KEY", "QZXJSECRET"),
        ("AWS_SESSION_TOKEN", "QZXJTOKEN"),
        ("AWS_ENDPOINT_URL", url.as_str()),
    ];
    let mut settings = HttpSettings::default();
    settings.scheduler.retries = 0;
    let location = Location::parse("s3://bucket/key").unwrap();
    let mut errors = 0;
    for region in [None, Some(("AWS_REGION", "eu-west-1"))] {
        let env: Vec<_> = env.iter().copied().chain(region).collect();
        let sources = ByteSources::with_outside(settings.clone(), Fakes::new().outside(&env));
        for shape in SHAPES {
            let bodies = [
                shape.to_string(),
                format!("<Error><Code>{shape}</Code><Region>{shape}</Region></Error>"),
                format!(
                    "<Error><Code>AuthorizationHeaderMalformed</Code><Region>{shape}</Region></Error>"
                ),
                format!(
                    "<Error><Code>SignatureDoesNotMatch</Code><Message>{shape}</Message>\
                     <CanonicalRequest>{shape}</CanonicalRequest></Error>"
                ),
                format!(
                    "<Error><Code>InvalidAccessKeyId</Code><AWSAccessKeyId>{shape}\
                     </AWSAccessKeyId></Error>"
                ),
            ];
            // A header holds no line end, and the server writes ASCII.
            let header = shape.bytes().all(|b| (b' '..=b'~').contains(&b));
            for (status, body) in [301, 400, 403, 404, 416, 500]
                .into_iter()
                .flat_map(|status| bodies.iter().map(move |body| (status, body)))
            {
                let headers: Vec<_> = ["x-amz-bucket-region", "Location", "x-amz-request-id"]
                    .into_iter()
                    .filter(|_| header)
                    .map(|name| (name.to_string(), shape.to_string()))
                    .collect();
                let refuse = Fault::Refuse {
                    status,
                    headers,
                    body: body.clone(),
                };
                // Twice, for the request that follows a region.
                server.faults("/bucket/key", [refuse.clone(), refuse]);
                let source = sources.open(&location).unwrap();
                let error = loop {
                    // What is left of the script, then the object, which is
                    // not there.
                    match source.read(0..1) {
                        Err(error) => break error,
                        Ok(_) => continue,
                    }
                };
                let shown = format!("{error} {error:?} {source:?} {sources:?}");
                assert!(!shown.to_lowercase().contains(SECRET), "{shown}");
                assert!(!error.to_string().contains('\n'), "{shown}");
                errors += 1;
            }
        }
    }
    assert_eq!(errors, 2 * 16 * 6 * 5);
}
