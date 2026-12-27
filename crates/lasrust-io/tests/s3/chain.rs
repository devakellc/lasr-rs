//! The sources of the credential chain, their order, and the setups refused
//! (IO-19, IO-20).

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use lasrust_io::s3::{
    ATTEMPT_PAUSE, ENDPOINT_TIMEOUT, EndpointAnswer, EndpointFailure, Method, PROBE_TIMEOUT,
    S3Access,
};
use lasrust_io::{Error, WarningKind};

use super::{Fakes, WHOLE, error, id, instance, json, lock, ok, refused, status};

const KEYS: [(&str, &str); 2] = [("AWS_ACCESS_KEY_ID", "ENV"), ("AWS_SECRET_ACCESS_KEY", "s")];
const HOME: (&str, &str) = ("HOME", "/home/user");
const CREDENTIALS_FILE: &str = "/home/user/.aws/credentials";
const CONFIG_FILE: &str = "/home/user/.aws/config";

/// Every source at once: the first in the order of IO-19 is taken; without
/// it, the next one, until none is left.
#[test]
fn the_sources_are_tried_in_order() {
    let fakes = Fakes::new();
    fakes.file(
        CREDENTIALS_FILE,
        "[default]\naws_access_key_id = FILE\naws_secret_access_key = s\n",
    );
    fakes.answer(|asked| {
        if asked.url == "http://169.254.170.2/credentials" {
            ok(json("CONTAINER", None))
        } else {
            instance(asked, &json("INSTANCE", None))
        }
    });
    let mut env = vec![
        ("AWS_NO_SIGN_REQUEST", "YES"),
        KEYS[0],
        KEYS[1],
        HOME,
        ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/credentials"),
    ];
    assert_eq!(id(&fakes.chain(&env)), None);
    assert!(lock(&fakes.read).is_empty() && fakes.asked().is_empty());
    env.remove(0);
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("ENV"));
    assert!(lock(&fakes.read).is_empty() && fakes.asked().is_empty());
    env.drain(..2);
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("FILE"));
    assert!(fakes.asked().is_empty());
    env.remove(0);
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("CONTAINER"));
    assert_eq!(fakes.asked().len(), 1);
    env.remove(0);
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("INSTANCE"));
    assert_eq!(fakes.asked().len(), 4);
    env.push(("AWS_EC2_METADATA_DISABLED", "true"));
    assert_eq!(id(&fakes.chain(&env)), None);
    assert_eq!(fakes.asked().len(), 4);
}

#[test]
fn keys_of_the_environment() {
    let fakes = Fakes::new();
    let chain = fakes.chain(&[KEYS[0], KEYS[1], ("AWS_SESSION_TOKEN", "token")]);
    let found = chain.credentials().unwrap().unwrap();
    assert_eq!(found.secret_access_key(), "s");
    assert_eq!(found.session_token(), Some("token"));
    assert_eq!(found.expires(), None);

    // One key alone, the other unset or empty.
    let message = error(&fakes.chain(&[KEYS[0]]));
    assert!(
        message.contains("AWS_SECRET_ACCESS_KEY: it is not set"),
        "{message}"
    );
    let message = error(&fakes.chain(&[("AWS_ACCESS_KEY_ID", ""), KEYS[1]]));
    assert!(
        message.contains("AWS_ACCESS_KEY_ID: it is not set"),
        "{message}"
    );
    // A line end copied with the key.
    let message = error(&fakes.chain(&[KEYS[0], ("AWS_SECRET_ACCESS_KEY", "SECRET\n")]));
    assert!(message.contains("control character"), "{message}");
    assert!(!message.contains("SECRET\n"), "{message}");
}

#[test]
fn unsigned_requests_are_asked_for_by_a_yes_or_no() {
    let fakes = Fakes::new();
    for yes in ["YES", "yes", "TRUE", "on", "1"] {
        assert_eq!(
            id(&fakes.chain(&[("AWS_NO_SIGN_REQUEST", yes), KEYS[0], KEYS[1]])),
            None
        );
    }
    for no in ["NO", "false", "OFF", "0", ""] {
        assert!(id(&fakes.chain(&[("AWS_NO_SIGN_REQUEST", no), KEYS[0], KEYS[1]])).is_some());
    }
    let message = error(&fakes.chain(&[("AWS_NO_SIGN_REQUEST", "maybe"), KEYS[0], KEYS[1]]));
    assert!(
        message.contains("AWS_NO_SIGN_REQUEST: it is neither YES nor NO"),
        "{message}"
    );
}

#[test]
fn the_profile_is_the_one_the_environment_names() {
    let fakes = Fakes::new();
    let keys = |id: &str| format!("aws_access_key_id = {id}\naws_secret_access_key = s\n");
    fakes.file(
        CREDENTIALS_FILE,
        &format!("[default]\n{}[a]\n{}", keys("DEFAULT"), keys("A")),
    );
    fakes.file(
        CONFIG_FILE,
        &format!(
            "[profile a]\n{}[profile b]\n{}",
            keys("CONFIG-A"),
            keys("B")
        ),
    );
    assert_eq!(id(&fakes.chain(&[HOME])).as_deref(), Some("DEFAULT"));
    // The credentials file goes before the config file.
    assert_eq!(
        id(&fakes.chain(&[HOME, ("AWS_PROFILE", "a")])).as_deref(),
        Some("A")
    );
    let env = [HOME, ("AWS_PROFILE", "b"), ("AWS_DEFAULT_PROFILE", "a")];
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("B"));
    let env = [HOME, ("AWS_PROFILE", ""), ("AWS_DEFAULT_PROFILE", "a")];
    assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("A"));
    // A profile that is named and does not exist, not one the user did not
    // name.
    let message = error(&fakes.chain(&[HOME, ("AWS_PROFILE", "c")]));
    assert!(
        message.contains("AWS_PROFILE: no AWS profile has the name"),
        "{message}"
    );
}

#[test]
fn both_keys_and_the_token_come_from_one_file() {
    let fakes = Fakes::new();
    fakes.file(CREDENTIALS_FILE, "[default]\naws_access_key_id = A\n");
    fakes.file(CONFIG_FILE, "[default]\naws_secret_access_key = SECRET\n");
    let chain = fakes.chain(&[HOME]);
    let message = error(&chain);
    assert!(
        message.contains("the AWS profile in ~/.aws/credentials")
            && message.contains("no aws_secret_access_key"),
        "{message}"
    );
    fakes.file(
        CREDENTIALS_FILE,
        "[default]\naws_access_key_id = A\naws_secret_access_key = s\n",
    );
    fakes.file(CONFIG_FILE, "[default]\naws_session_token = of-the-other\n");
    let found = fakes.chain(&[HOME]).credentials().unwrap().unwrap();
    assert_eq!(found.session_token(), None);
}

#[test]
fn where_the_shared_files_are() {
    let fakes = Fakes::new();
    let keys = "[default]\naws_access_key_id = FILE\naws_secret_access_key = s\n";
    fakes.file("/home/user/elsewhere", keys);
    fakes.file("/etc/aws", keys);
    for path in ["~/elsewhere", "/etc/aws"] {
        for variable in ["AWS_SHARED_CREDENTIALS_FILE", "AWS_CONFIG_FILE"] {
            assert_eq!(
                id(&fakes.chain(&[HOME, (variable, path)])).as_deref(),
                Some("FILE")
            );
        }
    }
    // A file that a variable names must be there; those at their usual place
    // need not, nor a home directory.
    let message = error(&fakes.chain(&[HOME, ("AWS_CONFIG_FILE", "/etc/none")]));
    assert!(
        message.contains("the file named by AWS_CONFIG_FILE"),
        "{message}"
    );
    assert_eq!(id(&fakes.chain(&[HOME])), None);
    lock(&fakes.read).clear();
    assert_eq!(id(&fakes.chain(&[])), None);
    assert_eq!(*lock(&fakes.read), Vec::<PathBuf>::new());
}

#[test]
fn a_shared_file_that_cannot_be_used_is_an_error() {
    let fakes = Fakes::new();
    fakes.file(CONFIG_FILE, "[default]\nregion = eu-west-1\nSECRET\n");
    let message = error(&fakes.chain(&[HOME]));
    assert!(
        message.contains("~/.aws/config: line 3 is neither a setting nor a section"),
        "{message}"
    );
    assert!(!message.contains("SECRET"), "{message}");
    fakes.broken_file(CONFIG_FILE, io::ErrorKind::InvalidData);
    let message = error(&fakes.chain(&[HOME]));
    assert!(
        message.contains("~/.aws/config: cannot read it"),
        "{message}"
    );
}

const FILE_KEYS: &str = "aws_access_key_id = FILE\naws_secret_access_key = s\n";

/// IO-20: a setup that version 1 does not support is refused by name, not
/// replaced by an unsigned request or by another source. A role is refused
/// even beside keys, which are those of another identity (D51).
#[test]
fn setups_that_are_not_supported_are_named() {
    let cases = [
        (
            "role_arn = arn:aws:iam::123456789012:role/x\nsource_profile = a",
            "sets role_arn",
        ),
        ("role_arn = arn:x\nsso_session = my-sso", "sets role_arn"),
        ("sso_session = my-sso", "sets sso_*"),
        ("sso_start_url = https://x.awsapps.com/start", "sets sso_*"),
        ("credential_process = /bin/creds", "sets credential_process"),
        (
            "login_session = arn:aws:iam::123456789012:user/x",
            "sets login_session",
        ),
        // Settings of a role that is not named: they get nothing.
        (
            "web_identity_token_file = /x",
            "sets web_identity_token_file",
        ),
        ("credential_source = Environment", "sets credential_source"),
        ("source_profile = a", "sets source_profile"),
    ];
    for (settings, named) in cases {
        for keys_in in [None, Some(CREDENTIALS_FILE), Some(CONFIG_FILE)] {
            if keys_in.is_some() && !named.contains("role_arn") {
                continue;
            }
            let fakes = Fakes::new();
            fakes.answer(|asked| instance(asked, &json("INSTANCE", None)));
            let config = format!("[default]\n{settings}\n");
            match keys_in {
                Some(CONFIG_FILE) => fakes.file(CONFIG_FILE, &format!("{config}{FILE_KEYS}")),
                other => {
                    fakes.file(CONFIG_FILE, &config);
                    if let Some(file) = other {
                        fakes.file(file, &format!("[default]\n{FILE_KEYS}"));
                    }
                }
            }
            let chain = fakes.chain(&[HOME]);
            let refused = chain.credentials().unwrap_err();
            assert!(
                matches!(refused, Error::S3Unsupported { .. }),
                "{refused:?}"
            );
            let message = refused.to_string();
            assert!(message.contains(named), "{message}");
            assert!(message.contains("AWS_NO_SIGN_REQUEST=YES"), "{message}");
            // D415: how to come by keys, and nothing of what the file holds.
            let command = "`aws configure export-credentials --profile NAME --format env`";
            assert!(message.contains(command), "{message}");
            for value in [
                "123456789012",
                "arn:x",
                "arn:aws",
                "my-sso",
                "awsapps",
                "/bin",
                "FILE",
            ] {
                assert!(!message.contains(value), "{value}: {message}");
            }
            assert!(fakes.asked().is_empty());
            // Keys of the environment are not touched by it.
            assert!(id(&fakes.chain(&[HOME, KEYS[0], KEYS[1]])).is_some());
        }
    }
}

/// A role is refused in whichever file it is named, the keys being in the
/// same one or in the other.
#[test]
fn a_role_is_refused_in_either_file() {
    let role = "role_arn = arn:x\nsource_profile = a\n";
    for role_in in [CREDENTIALS_FILE, CONFIG_FILE] {
        for keys_in in [CREDENTIALS_FILE, CONFIG_FILE] {
            let fakes = Fakes::new();
            for file in [CREDENTIALS_FILE, CONFIG_FILE] {
                let mut text = "[default]\n".to_string();
                text.push_str(if file == role_in { role } else { "" });
                text.push_str(if file == keys_in { FILE_KEYS } else { "" });
                fakes.file(file, &text);
            }
            let message = error(&fakes.chain(&[HOME]));
            assert!(
                message.contains("sets role_arn"),
                "{role_in} {keys_in}: {message}"
            );
        }
    }
}

/// Complete keys are used beside a setup that version 1 does not support,
/// and a warning says what was passed over (D51). The keys may be in either
/// file, both in the same one.
#[test]
fn complete_keys_are_used_beside_what_is_not_supported() {
    for (settings, named) in [
        ("sso_session = QZXJ\nsso_role_name = x", &["sso_*"][..]),
        ("credential_process = /bin/QZXJ", &["credential_process"]),
        ("login_session = QZXJ", &["login_session"]),
        (
            "credential_source = QZXJ\nsource_profile = QZXJ\nweb_identity_token_file = QZXJ",
            &[
                "web_identity_token_file",
                "credential_source",
                "source_profile",
            ],
        ),
        (
            "login_session = QZXJ\nsso_QZXJ = x\ncredential_process = x",
            &["sso_*", "credential_process", "login_session"],
        ),
    ] {
        for file in [CREDENTIALS_FILE, CONFIG_FILE] {
            let fakes = Fakes::new();
            let profile = |text: &str| format!("[default]\n{text}\n");
            fakes.file(CONFIG_FILE, &profile(settings));
            let with_keys = if file == CONFIG_FILE {
                profile(&format!("{settings}\n{FILE_KEYS}"))
            } else {
                profile(FILE_KEYS)
            };
            fakes.file(file, &with_keys);
            let access = S3Access::new(fakes.outside(&[HOME])).unwrap();
            assert!(access.warnings().is_empty());
            for _ in 0..2 {
                let request = access.get("bucket", "key", &WHOLE, None).unwrap();
                assert_eq!(request.credentials().unwrap().access_key_id(), "FILE");
                let warnings = access.warnings();
                let [warning] = &warnings[..] else {
                    panic!("{warnings:?}")
                };
                let settings = named.to_vec();
                assert_eq!(warning.kind, WarningKind::S3SettingsPassedOver { settings });
                let text = format!("{warning} {warning:?}");
                let shown = if file == CONFIG_FILE {
                    "~/.aws/config: "
                } else {
                    "~/.aws/credentials: "
                };
                assert!(text.starts_with(shown), "{text}");
                assert!(!text.contains("QZXJ"), "{text}");
            }
            // One key in one file and the other in the other are not
            // complete, and one alone is an error, not a step to the setup
            // that is not supported (D50).
            fakes.file(CREDENTIALS_FILE, &profile("aws_access_key_id = A"));
            let secret = format!("{settings}\naws_secret_access_key = s");
            fakes.file(CONFIG_FILE, &profile(&secret));
            let message = error(&fakes.chain(&[HOME]));
            assert!(message.contains("no aws_secret_access_key"), "{message}");
        }
    }
    // Nothing to warn of without such a setting.
    let fakes = Fakes::new();
    fakes.file(CREDENTIALS_FILE, &format!("[default]\n{FILE_KEYS}"));
    let chain = fakes.chain(&[HOME]);
    assert!(id(&chain).is_some() && chain.warnings().is_empty());
}

#[test]
fn web_identity_is_refused_by_the_names_of_its_variables() {
    let fakes = Fakes::new();
    fakes.file(
        CREDENTIALS_FILE,
        "[default]\naws_access_key_id = FILE\naws_secret_access_key = s\n",
    );
    let token = ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/token");
    let role = ("AWS_ROLE_ARN", "arn:aws:iam::123456789012:role/x");
    // D415: a command that names no profile, since there may be none.
    let has_command = |message: &str| {
        let command = "`aws configure export-credentials --format env`";
        assert!(message.contains(command), "{message}");
        for hidden in ["--profile", "/var/run", "123456789012"] {
            assert!(!message.contains(hidden), "{hidden}: {message}");
        }
    };
    // Before the shared files, where the SDKs use it.
    for env in [vec![HOME, token, role], vec![HOME, token]] {
        let message = error(&fakes.chain(&env));
        assert!(message.contains("AWS_WEB_IDENTITY_TOKEN_FILE"), "{message}");
        assert!(message.contains("does not support"), "{message}");
        has_command(&message);
    }
    assert_eq!(
        id(&fakes.chain(&[token, role, KEYS[0], KEYS[1]])).as_deref(),
        Some("ENV")
    );
    // A role alone does nothing for the SDKs: it is named when there would be
    // no credentials.
    assert_eq!(id(&fakes.chain(&[HOME, role])).as_deref(), Some("FILE"));
    let message = error(&fakes.chain(&[role]));
    assert!(message.contains("(AWS_ROLE_ARN)"), "{message}");
    has_command(&message);
}

#[test]
fn the_container_endpoint_is_asked_with_its_token() {
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("CONTAINER", None)));
    const RELATIVE: (&str, &str) = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/v2/id");
    const FULL: (&str, &str) = (
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "http://169.254.170.23/v1/credentials",
    );
    const TOKEN: (&str, &str) = ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "Basic abcd");
    const FILE: (&str, &str) = ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", "/run/token");
    fakes.file("/run/token", "of-the-file\n");
    let ecs = "http://169.254.170.2/v2/id";
    let eks = "http://169.254.170.23/v1/credentials";
    for (env, url, token) in [
        (vec![RELATIVE], ecs, None),
        (vec![FULL], eks, None),
        // As AWS documents: the relative URI goes before the full one, and
        // the file before the token.
        (vec![RELATIVE, FULL, TOKEN], ecs, Some("Basic abcd")),
        (vec![FULL, TOKEN, FILE], eks, Some("of-the-file")),
    ] {
        assert_eq!(id(&fakes.chain(&env)).as_deref(), Some("CONTAINER"));
        let asked = fakes.asked().pop().unwrap();
        assert_eq!(asked.method, Method::Get);
        assert_eq!(asked.url, url);
        let sent = asked
            .headers
            .iter()
            .find(|(name, _)| *name == "Authorization");
        assert_eq!(sent.map(|(_, value)| value.as_str()), token);
        assert!(asked.given <= Duration::from_secs(2));
    }
}

/// Over plain HTTP, keys are asked only of this machine and of the
/// addresses of ECS and EKS.
#[test]
fn where_a_full_container_url_may_lead() {
    let fakes = Fakes::new();
    fakes.answer(|_| ok(json("CONTAINER", None)));
    let chain = |url| fakes.chain(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", url)]);
    for url in [
        "http://localhost:8080/get-credentials",
        "http://127.0.0.1/x",
        "http://127.1.2.3/x",
        "http://[::1]:80/x",
        "http://169.254.170.2/x",
        "http://169.254.170.23/x",
        "http://[fd00:ec2::23]/x",
        "https://credentials.example/x",
    ] {
        assert_eq!(id(&chain(url)).as_deref(), Some("CONTAINER"), "{url}");
    }
    let asked = fakes.asked().len();
    for url in [
        "http://credentials.example/SECRET",
        "http://169.254.169.254/SECRET",
        "http://127.0.0.1.example/SECRET",
        "http://localhost.example/SECRET",
        "http://localhost@credentials.example/SECRET",
        "http://10.0.0.1/SECRET",
        "ftp://localhost/SECRET",
        "/SECRET",
    ] {
        let message = error(&chain(url));
        assert!(
            message.contains("AWS_CONTAINER_CREDENTIALS_FULL_URI"),
            "{message}"
        );
        assert!(!message.contains("SECRET"), "{message}");
    }
    let message = error(&fakes.chain(&[(
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
        "@credentials.example/SECRET",
    )]));
    assert!(message.contains("does not start with /"), "{message}");
    assert_eq!(fakes.asked().len(), asked);
}

/// A container endpoint that is set up and does not work is an error, never
/// a step to the next source; it is asked again only when that may help.
#[test]
fn a_container_endpoint_that_fails_is_an_error() {
    let uri = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/SECRET-id");
    type Failing = fn() -> Result<EndpointAnswer, EndpointFailure>;
    let cases: [(Failing, usize, &str); 6] = [
        (|| Err(refused()), 3, "the connection was refused"),
        (|| status(503), 3, "it answered 503"),
        (|| status(403), 1, "it answered 403"),
        (|| status(302), 1, "it answered 302"),
        (|| ok("SECRET"), 1, "not a JSON object"),
        (
            || {
                Err(EndpointFailure {
                    transient: false,
                    cause: "TLS: no".to_string(),
                })
            },
            1,
            "TLS: no",
        ),
    ];
    for (answer, requests, reason) in cases {
        let fakes = Fakes::new();
        fakes.answer(move |_| answer());
        let chain = fakes.chain(&[uri]);
        let message = error(&chain);
        assert!(message.contains(reason), "{message}");
        assert!(
            message.contains("the container credential endpoint"),
            "{message}"
        );
        assert!(!message.contains("SECRET"), "{message}");
        assert_eq!(fakes.asked().len(), requests, "{reason}");
        // A pause between two attempts, none after the last.
        assert_eq!(*lock(&fakes.waits), vec![ATTEMPT_PAUSE; requests - 1]);
        assert_eq!(ATTEMPT_PAUSE, Duration::from_secs(1));
        // The error says whether the call may succeed later.
        let refused = chain.credentials().unwrap_err();
        assert_eq!(refused.is_transient(), requests > 1, "{reason}");
        // The failure is remembered: a second thread does not ask again.
        assert_eq!(error(&chain), message);
        assert_eq!(fakes.asked().len(), requests, "{reason}");
    }
    // A token that would end its header is not sent.
    let fakes = Fakes::new();
    for token in ["SECRET\r\nX: y", "SECRET\u{e9}", " "] {
        let env = [uri, ("AWS_CONTAINER_AUTHORIZATION_TOKEN", token)];
        let message = error(&fakes.chain(&env));
        assert!(
            message.contains("AWS_CONTAINER_AUTHORIZATION_TOKEN: "),
            "{message}"
        );
        assert!(!message.contains("SECRET"), "{message}");
    }
    let env = [uri, ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", "/run/none")];
    let message = error(&fakes.chain(&env));
    assert!(
        message.contains("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE"),
        "{message}"
    );
    assert!(fakes.asked().is_empty());
}

/// Version 2 of the metadata service: a token by PUT, then the role and its
/// credentials with it, all within the second that IO-19 gives the probe.
#[test]
fn the_metadata_service_is_asked_with_a_token() {
    let fakes = Fakes::new();
    fakes.answer(|asked| instance(asked, &json("INSTANCE", None)));
    assert_eq!(id(&fakes.chain(&[])).as_deref(), Some("INSTANCE"));
    let asked = fakes.asked();
    assert_eq!(asked.len(), 3);
    assert_eq!(
        asked[0].headers,
        [("X-aws-ec2-metadata-token-ttl-seconds", "60".to_string())]
    );
    for request in &asked[1..] {
        assert_eq!(
            request.headers,
            [("X-aws-ec2-metadata-token", "metadata-token".to_string())]
        );
    }
    // One deadline for the three, a second after the first at most.
    assert!(asked[0].given <= PROBE_TIMEOUT);
    assert_eq!(PROBE_TIMEOUT, Duration::from_secs(1));
    assert!(
        asked
            .iter()
            .all(|request| request.deadline == asked[0].deadline)
    );
}

type Answer = fn(&super::Asked) -> Result<EndpointAnswer, EndpointFailure>;

/// Without a metadata service, or a role, requests are unsigned; the run
/// asks once.
#[test]
fn a_failed_probe_is_remembered_for_the_run() {
    let cases: [(Answer, usize); 6] = [
        (|_| Err(refused()), 1),
        // Version 1 only: it is not asked.
        (|_| status(404), 1),
        (|_| status(500), 1),
        (|_| ok("not a header\nvalue\u{e9}"), 1),
        // A service, which says that the instance has no role.
        (
            |asked| match asked.method {
                Method::Put => ok("token"),
                Method::Get => status(404),
            },
            2,
        ),
        (
            |asked| match asked.method {
                Method::Put => ok("token"),
                Method::Get => ok("\n"),
            },
            2,
        ),
    ];
    for (answer, requests) in cases {
        let fakes = Fakes::new();
        fakes.answer(answer);
        let chain = fakes.chain(&[]);
        for hours in 0..5 {
            fakes.at(hours * 3600);
            assert_eq!(id(&chain), None);
            assert_eq!(fakes.asked().len(), requests);
        }
    }
}

/// A service that gave a token is there: what goes wrong after it is an
/// error that names it, kept for 30 s and not for the run, and it stays one
/// when the service does not even give a token the next time.
#[test]
fn a_metadata_service_that_falters_is_an_error() {
    let cases: [(Answer, &str, bool); 8] = [
        (|_| Err(refused()), "the connection was refused", true),
        (|_| status(500), "it answered 500", true),
        (|_| status(429), "it answered 429", true),
        (|_| status(401), "it answered 401", false),
        (|_| status(403), "it answered 403", false),
        (|_| status(410), "it answered 410", false),
        (|_| status(302), "it answered 302", false),
        (|_| ok("a role\n"), "the name of the role", false),
    ];
    for (answer, reason, transient) in cases {
        let fakes = Fakes::new();
        fakes.answer(move |asked| match asked.method {
            Method::Put => ok("token"),
            Method::Get => answer(asked),
        });
        let chain = fakes.chain(&[]);
        let refused_now = chain.credentials().unwrap_err();
        let message = refused_now.to_string();
        assert!(message.contains("the EC2 metadata service"), "{message}");
        assert!(message.contains(reason), "{message}");
        assert_eq!(refused_now.is_transient(), transient, "{reason}");
        assert_eq!(error(&chain), message);
        assert_eq!(fakes.asked().len(), 2);
        // Nothing answers any more: not a machine without the service.
        fakes.answer(|_| Err(refused()));
        fakes.at(30);
        assert!(error(&chain).contains("the EC2 metadata service"));
        assert_eq!(fakes.asked().len(), 3);
        // It works again.
        fakes.answer(|asked| instance(asked, &json("INSTANCE", None)));
        fakes.at(60);
        assert_eq!(id(&chain).as_deref(), Some("INSTANCE"));
    }
}

/// Every request has the deadline that bounds its source, on every probe and
/// not on the fastest of many: a second for a probe, its requests together;
/// 2 s for an endpoint that is known.
#[test]
fn every_request_has_the_deadline_of_its_source() {
    assert_eq!(PROBE_TIMEOUT, Duration::from_secs(1));
    assert_eq!(ENDPOINT_TIMEOUT, Duration::from_secs(2));
    for _ in 0..20 {
        let fakes = Fakes::new();
        fakes.answer(|asked| instance(asked, &json("OLD", Some(600))));
        let chain = fakes.chain(&[]);
        id(&chain);
        fakes.at(400);
        id(&chain);
        let asked = fakes.asked();
        assert_eq!(asked.len(), 6);
        for (requests, timeout) in [
            (&asked[..3], PROBE_TIMEOUT),
            (&asked[3..], ENDPOINT_TIMEOUT),
        ] {
            for request in requests {
                assert!(request.given <= timeout, "{request:?}");
                assert_eq!(request.deadline, requests[0].deadline);
            }
        }
        let fakes = Fakes::new();
        let chain = fakes.chain(&[("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/x")]);
        error(&chain);
        assert_eq!(fakes.asked().len(), 3);
        for request in fakes.asked() {
            assert!(request.given <= ENDPOINT_TIMEOUT, "{request:?}");
        }
    }
}

/// The shared files are read once for a run, for the region and the endpoint
/// as for the keys, and the settings of the credentials file go before
/// those of the config file.
#[test]
fn the_shared_files_are_read_once() {
    let fakes = Fakes::new();
    fakes.file(
        CREDENTIALS_FILE,
        "[default]\naws_access_key_id = FILE\naws_secret_access_key = s\nregion = first\n",
    );
    fakes.file(CONFIG_FILE, "[default]\nregion = second\n");
    let access = S3Access::new(fakes.outside(&[HOME])).unwrap();
    assert_eq!(access.region().map(|region| region.name()), Some("first"));
    for _ in 0..3 {
        let request = access.get("bucket", "key", &WHOLE, None).unwrap();
        assert_eq!(request.credentials().unwrap().access_key_id(), "FILE");
    }
    assert_eq!(
        *lock(&fakes.read),
        [PathBuf::from(CREDENTIALS_FILE), PathBuf::from(CONFIG_FILE)]
    );
}

/// An instance whose role is named and gives no credentials is one whose
/// setup is broken: unsigned requests would hide it.
#[test]
fn a_role_without_credentials_is_an_error() {
    let fakes = Fakes::new();
    fakes.answer(|asked| instance(asked, r#"{"Code":"AssumeRoleUnauthorizedAccess"}"#));
    let chain = fakes.chain(&[]);
    let message = error(&chain);
    assert!(message.contains("the EC2 metadata service"), "{message}");
    assert!(
        message.contains("says AssumeRoleUnauthorizedAccess"),
        "{message}"
    );
    assert_eq!(error(&chain), message);
    assert_eq!(fakes.asked().len(), 3);
}

/// A variable that says where the metadata service is sets it up: nothing
/// there that gives a token is an error with its two ways out, never unsigned
/// requests (D96). The one that chooses between IPv4 and IPv6 does not.
#[test]
fn a_metadata_service_that_is_named_must_answer() {
    const ENDPOINT: (&str, &str) = (
        "AWS_EC2_METADATA_SERVICE_ENDPOINT",
        "http://169.254.169.254",
    );
    let cases: [(Answer, bool); 5] = [
        (|_| Err(refused()), true),
        (|_| status(404), false),
        (|_| status(503), true),
        (|_| ok(""), false),
        (|_| ok("no token\n"), false),
    ];
    for (answer, transient) in cases {
        let fakes = Fakes::new();
        fakes.answer(answer);
        let chain = fakes.chain(&[ENDPOINT]);
        let refused_now = chain.credentials().unwrap_err();
        assert_eq!(refused_now.is_transient(), transient);
        let message = refused_now.to_string();
        for words in [
            "the EC2 metadata service",
            "AWS_EC2_METADATA_SERVICE_ENDPOINT",
            "AWS_NO_SIGN_REQUEST=YES",
            "AWS_EC2_METADATA_DISABLED=true",
        ] {
            assert!(message.contains(words), "{message}");
        }
        assert!(!message.contains("169.254"), "{message}");
        // Without it, and with the mode alone, there is no such service.
        const MODE: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE";
        for env in [&[][..], &[(MODE, "IPv4")], &[(MODE, "IPv6")]] {
            assert_eq!(id(&fakes.chain(env)), None);
        }
        // Each way out, and a source that goes before it.
        for way in [
            &[("AWS_NO_SIGN_REQUEST", "YES")][..],
            &[("AWS_EC2_METADATA_DISABLED", "true")],
        ] {
            assert_eq!(id(&fakes.chain(&[&[ENDPOINT], way].concat())), None);
        }
        assert!(id(&fakes.chain(&[ENDPOINT, KEYS[0], KEYS[1]])).is_some());
        // It answers: its credentials, or no role, which is no error.
        fakes.answer(|asked| instance(asked, &json("INSTANCE", None)));
        fakes.at(30);
        assert_eq!(id(&chain).as_deref(), Some("INSTANCE"));
        fakes.answer(|asked| match asked.method {
            Method::Put => ok("token"),
            Method::Get => status(404),
        });
        assert_eq!(id(&fakes.chain(&[ENDPOINT])), None);
    }
}

#[test]
fn the_metadata_service_can_be_turned_off_or_moved() {
    let fakes = Fakes::new();
    let probed = |env: &[(&str, &str)]| {
        lock(&fakes.asked).clear();
        let _ = fakes.chain(env).credentials();
        fakes.asked().first().map(|asked| asked.url.clone())
    };
    let v4 = Some("http://169.254.169.254/latest/api/token".to_string());
    assert_eq!(probed(&[("AWS_EC2_METADATA_DISABLED", "true")]), None);
    assert_eq!(probed(&[("AWS_EC2_METADATA_DISABLED", "false")]), v4);
    assert_eq!(probed(&[("AWS_EC2_METADATA_DISABLED", "")]), v4);
    const MODE: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE";
    assert_eq!(probed(&[(MODE, "IPv4")]), v4);
    assert_eq!(
        probed(&[(MODE, "IPv6")]).as_deref(),
        Some("http://[fd00:ec2::254]/latest/api/token")
    );
    const ENDPOINT: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT";
    assert_eq!(
        probed(&[(ENDPOINT, "http://localhost:1338/"), (MODE, "IPv6")]).as_deref(),
        Some("http://localhost:1338/latest/api/token")
    );
    for (variable, value) in [
        ("AWS_EC2_METADATA_DISABLED", "maybe"),
        (MODE, "IPv5"),
        (ENDPOINT, "localhost"),
        (ENDPOINT, "http://h/?x"),
    ] {
        let message = error(&fakes.chain(&[(variable, value)]));
        assert!(message.contains(variable), "{message}");
    }
}
