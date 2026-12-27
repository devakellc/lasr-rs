//! S3 access from outside (IO-18 to IO-21): the credential chain over a fake
//! environment, fake files, fake endpoints and a clock the test moves; the
//! regions, endpoints and addresses of buckets; the client of the credential
//! endpoints against the local test server; and hostile input for the
//! parsers. No test reads the environment, the files or the metadata service
//! of the machine it runs on, nor its clock.

#![cfg(feature = "remote")]

#[path = "../scratch/mod.rs"]
mod scratch;
#[path = "../test_server/mod.rs"]
mod test_server;

// The bodies of the fuzz targets `s3_shared_file` and `s3_credentials`
// (QR-8), which the nightly job runs under libFuzzer; here on stable, over
// the mutations of `hostile`. Nothing counts allocations here; the tests of
// the fuzz package do.
#[path = "../../../../fuzz/src/budget.rs"]
mod budget;
#[path = "../../../../fuzz/src/s3.rs"]
mod fuzz_s3;

mod access;
mod chain;
mod copc;
mod endpoints;
mod ept;
mod example;
mod hostile;
mod messages;
mod renewal;
mod sources;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lasrust_io::Environment;
use lasrust_io::s3::{
    CredentialChain, Credentials, EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints,
    Files, Method, Outside,
};

/// The most bytes that these tests read of a whole object.
const MOST: u64 = 64 << 20;
/// A whole object, as these tests ask for one.
const WHOLE: lasrust_io::Asked = lasrust_io::Asked::Whole { most: MOST };

/// A request that a fake endpoint received.
#[derive(Clone, Debug)]
struct Asked {
    method: Method,
    /// `http://host/path`, without query string.
    url: String,
    headers: Vec<(&'static str, String)>,
    /// How long the request was given, measured when it came.
    given: Duration,
    deadline: Instant,
}

type Answers = dyn Fn(&Asked) -> Result<EndpointAnswer, EndpointFailure> + Send + Sync;

/// Files, endpoints and a clock that a test sets.
struct Fakes {
    files: Mutex<BTreeMap<PathBuf, Result<Vec<u8>, io::ErrorKind>>>,
    read: Mutex<Vec<PathBuf>>,
    answers: Mutex<Arc<Answers>>,
    asked: Mutex<Vec<Asked>>,
    now: Mutex<SystemTime>,
    /// The pauses made between attempts, none of which takes time.
    waits: Mutex<Vec<Duration>>,
    /// How often the clock was read.
    ticks: Mutex<usize>,
    ticked: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 2015-08-30T12:36:00Z, when every test starts.
fn start() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_440_938_160)
}

impl Fakes {
    /// No file, and endpoints that nothing listens at.
    fn new() -> Arc<Self> {
        Arc::new(Self {
            files: Mutex::default(),
            read: Mutex::default(),
            answers: Mutex::new(Arc::new(|_: &Asked| Err(refused()))),
            asked: Mutex::default(),
            now: Mutex::new(start()),
            waits: Mutex::default(),
            ticks: Mutex::default(),
            ticked: Condvar::new(),
        })
    }

    fn file(&self, path: &str, text: &str) {
        lock(&self.files).insert(PathBuf::from(path), Ok(text.as_bytes().to_vec()));
    }

    fn broken_file(&self, path: &str, error: io::ErrorKind) {
        lock(&self.files).insert(PathBuf::from(path), Err(error));
    }

    fn answer(
        &self,
        answers: impl Fn(&Asked) -> Result<EndpointAnswer, EndpointFailure> + Send + Sync + 'static,
    ) {
        *lock(&self.answers) = Arc::new(answers);
    }

    fn asked(&self) -> Vec<Asked> {
        lock(&self.asked).clone()
    }

    /// Sets the clock, in seconds after [`start`].
    fn at(&self, seconds: u64) {
        *lock(&self.now) = start() + Duration::from_secs(seconds);
    }

    fn outside(self: &Arc<Self>, env: &[(&str, &str)]) -> Outside {
        let fakes = Arc::clone(self);
        let waiting = Arc::clone(self);
        Outside {
            env: Environment::from_pairs(env.iter().copied()),
            files: Arc::clone(self) as Arc<dyn Files>,
            endpoints: Arc::clone(self) as Arc<dyn Endpoints>,
            clock: Arc::new(move || {
                *lock(&fakes.ticks) += 1;
                fakes.ticked.notify_all();
                *lock(&fakes.now)
            }),
            wait: Arc::new(move |pause| lock(&waiting.waits).push(pause)),
        }
    }

    /// Waits until the clock was read `count` times, or fails after a minute.
    fn until_ticks(&self, count: usize) {
        let (_ticks, waited) = self
            .ticked
            .wait_timeout_while(lock(&self.ticks), Duration::from_secs(60), |t| *t < count)
            .unwrap_or_else(PoisonError::into_inner);
        assert!(!waited.timed_out(), "the clock was not read {count} times");
    }

    fn chain(self: &Arc<Self>, env: &[(&str, &str)]) -> CredentialChain {
        CredentialChain::new(self.outside(env))
    }
}

impl Files for Fakes {
    fn read(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        lock(&self.read).push(path.to_path_buf());
        match lock(&self.files).get(path) {
            None => Err(io::ErrorKind::NotFound.into()),
            Some(Err(kind)) => Err((*kind).into()),
            Some(Ok(bytes)) => {
                assert!(bytes.len() <= limit);
                Ok(bytes.clone())
            }
        }
    }
}

impl Endpoints for Fakes {
    fn send(&self, request: &EndpointRequest<'_>) -> Result<EndpointAnswer, EndpointFailure> {
        let asked = Asked {
            method: request.method,
            url: request.url.to_string(),
            headers: request.headers.clone(),
            given: request.deadline.saturating_duration_since(Instant::now()),
            deadline: request.deadline,
        };
        lock(&self.asked).push(asked.clone());
        let answers = Arc::clone(&lock(&self.answers));
        answers(&asked)
    }
}

fn refused() -> EndpointFailure {
    EndpointFailure {
        transient: true,
        cause: "the connection was refused".to_string(),
    }
}

fn status(status: u16) -> Result<EndpointAnswer, EndpointFailure> {
    Ok(EndpointAnswer {
        status,
        body: Vec::new(),
    })
}

fn ok(body: impl Into<Vec<u8>>) -> Result<EndpointAnswer, EndpointFailure> {
    Ok(EndpointAnswer {
        status: 200,
        body: body.into(),
    })
}

/// The JSON of credentials whose key ID is `id`, which expire `seconds`
/// after [`start`] when it is given: within the hour of the start.
fn json(id: &str, seconds: Option<u64>) -> String {
    let expiration = seconds.map_or(String::new(), |seconds| {
        let seconds = 36 * 60 + seconds;
        format!(
            r#","Expiration":"2015-08-30T{:02}:{:02}:{:02}Z""#,
            12 + seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    });
    format!(r#"{{"AccessKeyId":"{id}","SecretAccessKey":"s","Token":"t"{expiration}}}"#)
}

/// The EC2 metadata service of an instance with the role `role`.
fn instance(asked: &Asked, credentials: &str) -> Result<EndpointAnswer, EndpointFailure> {
    match (asked.method, asked.url.as_str()) {
        (Method::Put, "http://169.254.169.254/latest/api/token") => ok("metadata-token\n"),
        (Method::Get, "http://169.254.169.254/latest/meta-data/iam/security-credentials/") => {
            ok("role\n")
        }
        (Method::Get, "http://169.254.169.254/latest/meta-data/iam/security-credentials/role") => {
            ok(credentials)
        }
        _ => status(404),
    }
}

/// The key ID of what a chain gives.
fn id(chain: &CredentialChain) -> Option<String> {
    let credentials: Option<Arc<Credentials>> = chain.credentials().unwrap();
    credentials.map(|credentials| credentials.access_key_id().to_string())
}

/// The message of what a chain fails with.
fn error(chain: &CredentialChain) -> String {
    chain.credentials().unwrap_err().to_string()
}
