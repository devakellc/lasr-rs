//! The client of the credential endpoints and the files of the system: what
//! the fakes of the other tests stand for.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use lasr_io::s3::{
    CredentialChain, EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints, Files,
    MAX_ANSWER, Method, Outside, SystemFiles,
};
use lasr_io::{EndpointClient, Environment, Url};

use super::test_server::{CA_PEM, Fault, TestServer};
use super::{Fakes, id, json};

/// Runs `call` on its own thread and returns what it returns, or fails the
/// test when it has not returned within a minute, instead of hanging the
/// suite.
fn within<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || sender.send(call()));
    receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the call did not return within a minute, or it panicked")
}

fn get(
    env: &[(&str, &str)],
    url: &str,
    timeout: Duration,
) -> Result<EndpointAnswer, EndpointFailure> {
    let client = EndpointClient::new(Environment::from_pairs(env.iter().copied()));
    let url = Url::parse(url).unwrap();
    within(move || {
        client.send(&EndpointRequest {
            method: Method::Get,
            url: &url,
            headers: vec![("Authorization", "token".to_string())],
            deadline: Instant::now() + timeout,
        })
    })
}

const LONG: Duration = Duration::from_secs(60);

/// A chain over the network client, without files.
fn chain(env: &[(&str, &str)]) -> CredentialChain {
    let fakes = Fakes::new();
    let endpoints = EndpointClient::new(Environment::from_pairs(env.iter().copied()));
    CredentialChain::new(Outside {
        endpoints: Arc::new(endpoints),
        ..fakes.outside(env)
    })
}

/// The proxies that `ureq` reads are those of the process, which only another
/// process can be given: this test starts its own program again with them,
/// to run the ignored test below.
#[test]
fn the_proxies_of_the_process_are_not_used() {
    let server = TestServer::start();
    let proxy = TestServer::start();
    server.put("/container", json("CONTAINER", None));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--ignored", "--exact", "--nocapture"]);
    child.arg("endpoints::ask_in_a_process_with_proxies");
    child.env("LASR_TEST_ENDPOINT", server.url("/container"));
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        child.env(name, proxy.url(""));
        child.env(name.to_lowercase(), proxy.url(""));
    }
    child.env_remove("NO_PROXY").env_remove("no_proxy");
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    // It did run, and `ureq` would have found the proxy.
    assert!(text.contains("found CONTAINER"), "{text}");
    assert_eq!(server.seen().len(), 1);
    assert_eq!(proxy.connections(), 0);
}

#[test]
#[ignore = "run by the_proxies_of_the_process_are_not_used"]
fn ask_in_a_process_with_proxies() {
    // Nothing to ask when the ignored tests are run by hand.
    let Ok(url) = std::env::var("LASR_TEST_ENDPOINT") else {
        return;
    };
    let found = id(&chain(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", &url)]));
    println!("found {}", found.unwrap());
}

/// Both endpoints, played by the test server, while a proxy is set for
/// every scheme: it sees nothing (IO-16).
#[test]
fn the_endpoints_are_asked_directly() {
    let server = TestServer::start();
    let proxy = TestServer::start();
    let proxy_url = proxy.url("");
    server.put("/container", json("CONTAINER", None));
    server.put("/latest/api/token", "metadata-token");
    let roles = "/latest/meta-data/iam/security-credentials/";
    server.put(roles, "role");
    server.put(&format!("{roles}role"), json("INSTANCE", None));
    let proxies = [
        ("ALL_PROXY", proxy_url.as_str()),
        ("HTTP_PROXY", proxy_url.as_str()),
    ];

    let url = server.url("/container");
    let env = [
        ("AWS_CONTAINER_CREDENTIALS_FULL_URI", url.as_str()),
        ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "Basic abcd"),
    ];
    let container = chain(&[&proxies[..], &env].concat());
    assert_eq!(id(&container).as_deref(), Some("CONTAINER"));
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("authorization"), Some("Basic abcd"));

    let base = server.url("");
    let env = [("AWS_EC2_METADATA_SERVICE_ENDPOINT", base.as_str())];
    // The probe has a second of real time, which a loaded machine may take
    // for something else: what must hold is that it works when it is quick.
    let found = (0..50).find_map(|_| {
        let probe = chain(&[&proxies[..], &env].concat());
        probe.credentials().ok().flatten()
    });
    assert_eq!(found.unwrap().access_key_id(), "INSTANCE");
    let seen = server.seen();
    let [.., token, role, credentials] = &seen[..] else {
        panic!("{seen:?}")
    };
    assert_eq!(
        (token.method.as_str(), token.path()),
        ("PUT", "/latest/api/token")
    );
    assert_eq!(
        token.header("x-aws-ec2-metadata-token-ttl-seconds"),
        Some("60")
    );
    assert_eq!(token.header("content-length"), Some("0"));
    for request in [role, credentials] {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.header("x-aws-ec2-metadata-token"),
            Some("metadata-token")
        );
    }
    assert_eq!(proxy.connections(), 0);
}

/// The plan's test: the probe of a metadata service that never answers gives
/// up within 1.5 s. That every request of every probe has its deadline is
/// tested on fakes, `every_request_has_the_deadline_of_its_source`; this shows
/// that the client keeps it. The time of a loaded machine is not the probe's, so the
/// fastest of up to twenty counts; that every probe ends is `within`'s to
/// say.
#[test]
fn the_metadata_probe_gives_up_within_a_second_and_a_half() {
    let silent = TestServer::start_silent();
    let stalling = TestServer::start();
    stalling.put("/latest/api/token", "metadata-token");
    let roles = "/latest/meta-data/iam/security-credentials/";
    stalling.put(roles, "role");
    stalling.faults(roles, std::iter::repeat_n(Fault::Stall, 20));
    // The second gave a token before it stalled: an error, as soon.
    for (base, answered) in [(silent.url(""), false), (stalling.url(""), true)] {
        let fastest = (0..20)
            .map(|_| {
                let probe = chain(&[("AWS_EC2_METADATA_SERVICE_ENDPOINT", &base)]);
                within(move || {
                    let start = Instant::now();
                    let found = probe.credentials();
                    let elapsed = start.elapsed();
                    match found {
                        Ok(found) => assert!(found.is_none() && !answered),
                        Err(error) => assert!(error.is_transient() && answered, "{error}"),
                    }
                    elapsed
                })
            })
            .find(|elapsed| *elapsed < Duration::from_millis(1500));
        assert!(fastest.is_some(), "no probe of {base} ended within 1.5 s");
    }
}

/// Whatever keeps an answer from ending, the deadline ends it: no timeout
/// that a byte restarts.
#[test]
fn the_deadline_bounds_every_part_of_an_answer() {
    let slow = Duration::from_millis(50);
    let faults = [
        Fault::Stall,
        Fault::StallBody(10),
        Fault::TrickleHeaders(slow),
        Fault::TrickleBody(slow),
        Fault::TrickleFraming(slow),
        Fault::TrickleWire(slow),
        Fault::EndlessTrailers {
            status: None,
            every: slow,
        },
        Fault::EndlessTrailers {
            status: None,
            every: Duration::ZERO,
        },
    ];
    let server = TestServer::start();
    server.put("/x", vec![b'x'; 4000]);
    for fault in faults {
        server.faults("/x", [fault.clone()]);
        let failure = get(&[], &server.url("/x"), Duration::from_millis(300)).unwrap_err();
        assert!(failure.transient, "{fault:?}: {failure:?}");
        let timeout = ["in time", "timed out", "no time left"];
        assert!(
            timeout.iter().any(|words| failure.cause.contains(words)),
            "{fault:?}: {failure:?}"
        );
    }
    let silent = TestServer::start_tls();
    let failure = get(&[], &silent.url("/x"), Duration::ZERO).unwrap_err();
    assert!(failure.cause.contains("no time left"), "{failure:?}");
}

#[test]
fn an_answer_of_any_length_is_bounded() {
    let server = TestServer::start();
    server.put("/most", vec![b'x'; MAX_ANSWER]);
    server.put("/more", vec![b'x'; MAX_ANSWER + 1]);
    assert_eq!(
        get(&[], &server.url("/most"), LONG).unwrap().body.len(),
        MAX_ANSWER
    );
    for fault in [
        Fault::Pass,
        Fault::Endless,
        Fault::ContentLength(u64::MAX >> 1),
    ] {
        server.faults("/more", [fault]);
        let failure = get(&[], &server.url("/more"), LONG).unwrap_err();
        assert!(!failure.transient);
        assert!(
            failure.cause.contains("longer than 65536 bytes"),
            "{failure:?}"
        );
    }
}

/// A redirect would take the token to where it points.
#[test]
fn redirects_are_answers_and_not_followed() {
    let server = TestServer::start();
    let other = TestServer::start();
    server.faults("/x", [Fault::Redirect(307, other.url("/y"))]);
    let answer = get(&[], &server.url("/x"), LONG).unwrap();
    assert_eq!(answer.status, 307);
    assert_eq!(other.connections(), 0);
    assert_eq!(get(&[], &server.url("/none"), LONG).unwrap().status, 404);
}

#[test]
fn an_https_endpoint_trusts_what_the_environment_adds() {
    let server = TestServer::start_tls();
    server.put("/x", "{}");
    let bundle = temp_dir("bundle").join("ca.pem");
    std::fs::write(&bundle, CA_PEM).unwrap();
    let env = [("AWS_CA_BUNDLE", bundle.to_str().unwrap())];
    assert_eq!(get(&env, &server.url("/x"), LONG).unwrap().body, b"{}");
    let failure = get(&[], &server.url("/x"), LONG).unwrap_err();
    assert!(failure.cause.starts_with("TLS"), "{failure:?}");
    assert!(!failure.transient);
    // A certificate for another host, without the name of the one asked.
    let other = TestServer::start_tls_other_name();
    let failure = get(&env, &other.url("/x"), LONG).unwrap_err();
    assert!(failure.cause.starts_with("TLS"), "{failure:?}");
    assert!(!failure.cause.contains("127.0.0.1"), "{failure:?}");
    let env = [("AWS_CA_BUNDLE", "/no/such/bundle.pem")];
    let failure = get(&env, &server.url("/x"), LONG).unwrap_err();
    assert!(failure.cause.contains("AWS_CA_BUNDLE"), "{failure:?}");
    assert!(!failure.cause.contains("/no/such"), "{failure:?}");
}

/// A directory of this test process.
fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lasr-io-s3-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_files_of_the_system() {
    let dir = temp_dir("files");
    let file = dir.join("config");
    std::fs::write(&file, b"0123456789").unwrap();
    assert_eq!(SystemFiles.read(&file, 10).unwrap(), b"0123456789");
    let error = SystemFiles.read(&file, 9).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::FileTooLarge);
    let error = SystemFiles.read(&dir.join("none"), 9).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(SystemFiles.read(&dir, 9).is_err());
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    assert_eq!(SystemFiles.read(Path::new(null), 9).unwrap(), b"");
}

/// A home directory of someone else is one without the shared files.
#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_entered_holds_no_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("closed");
    let file = dir.join("config");
    std::fs::write(&file, b"x").unwrap();
    let mode = |mode| std::fs::set_permissions(&dir, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o000);
    let read = SystemFiles.read(&file, 9);
    // Root enters every directory, and reads the file.
    let root = std::fs::read_dir(&dir).is_ok();
    mode(0o700);
    if !root {
        assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }
}

/// Reading a pipe that nobody writes to would wait for ever.
#[cfg(unix)]
#[test]
fn a_pipe_is_not_waited_for() {
    let pipe = temp_dir("pipe").join("pipe");
    let _ = std::fs::remove_file(&pipe);
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let error = within(move || SystemFiles.read(&pipe, 9)).unwrap_err();
    assert!(error.to_string().contains("not a regular file"), "{error}");
}
