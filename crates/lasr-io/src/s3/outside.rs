//! What S3 access takes from outside: files, the credential endpoints and
//! the time. Tests give their own of each.

use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::env::Environment;
use crate::http::EndpointClient;
use crate::location::Url;

/// The time of day, `SystemTime::now` outside tests.
pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// Waits for as long as it is told, `thread::sleep` outside tests.
pub type Wait = Arc<dyn Fn(Duration) + Send + Sync>;

/// Reads small files: the shared credentials and config files, and the token
/// of the container endpoint.
pub trait Files: Send + Sync {
    /// The whole of a file. One longer than `limit` bytes is an error, and
    /// one that does not exist, or that is in a directory that cannot be
    /// entered, an error of the kind `NotFound`. A read must not wait for a
    /// writer, as that of a pipe does.
    fn read(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>>;
}

/// The files of the system. Only regular files are read, and the null
/// device, which people name to say "no file": reading a pipe or a terminal
/// could wait for ever.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemFiles;

impl Files for SystemFiles {
    fn read(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        if path == Path::new(null) {
            return Ok(Vec::new());
        }
        // Opening a pipe waits already, so what the path names is looked at
        // first.
        let metadata = std::fs::metadata(path).map_err(|e| match e.kind() {
            // A container run as another user keeps the home directory of
            // the first: what is in it is not there for this one.
            io::ErrorKind::PermissionDenied => io::Error::new(
                io::ErrorKind::NotFound,
                "a directory on the way to it cannot be entered",
            ),
            _ => e,
        })?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "it is not a regular file",
            ));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("it is longer than {limit} bytes"),
            ));
        }
        Ok(bytes)
    }
}

/// The method of a request to a credential endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `PUT`, without a body: how a token of the EC2 metadata service is
    /// asked for.
    Put,
}

/// A request to a credential endpoint. Its headers and its path may hold a
/// secret: `Debug` shows neither.
#[derive(Clone)]
pub struct EndpointRequest<'a> {
    /// The method.
    pub method: Method,
    /// The URL.
    pub url: &'a Url,
    /// The headers, by name and value.
    pub headers: Vec<(&'static str, String)>,
    /// When the request must have ended, its answer read whole, whatever the
    /// endpoint does.
    pub deadline: Instant,
}

impl fmt::Debug for EndpointRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| *name).collect();
        f.debug_struct("EndpointRequest")
            .field("method", &self.method)
            .field("host", &self.url.host())
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

/// The answer of a credential endpoint, whatever its status. Its body may
/// hold a secret: `Debug` shows its length.
#[derive(Clone, PartialEq, Eq)]
pub struct EndpointAnswer {
    /// The status.
    pub status: u16,
    /// The body.
    pub body: Vec<u8>,
}

impl fmt::Debug for EndpointAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EndpointAnswer")
            .field("status", &self.status)
            .field("length", &self.body.len())
            .finish()
    }
}

/// A request to a credential endpoint that got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointFailure {
    /// Whether the same request may succeed a moment later.
    pub transient: bool,
    /// What happened, in words that hold nothing of the request or the
    /// answer.
    pub cause: String,
}

/// Sends requests to the credential endpoints of IO-19: never through a
/// proxy (IO-16), never following a redirect, and with an answer of at most
/// [`MAX_ANSWER`](super::MAX_ANSWER) bytes.
pub trait Endpoints: Send + Sync {
    /// Sends a request in one attempt, and ends by its deadline.
    fn send(&self, request: &EndpointRequest<'_>) -> Result<EndpointAnswer, EndpointFailure>;
}

/// Everything that S3 access takes from outside.
#[derive(Clone)]
pub struct Outside {
    /// The environment variables.
    pub env: Environment,
    /// The files.
    pub files: Arc<dyn Files>,
    /// The credential endpoints.
    pub endpoints: Arc<dyn Endpoints>,
    /// The time of day.
    pub clock: Clock,
    /// The pause between two attempts on an endpoint.
    pub wait: Wait,
}

impl Outside {
    /// The files, network and clock of the system, with the variables `env`.
    pub fn system(env: Environment) -> Self {
        Self {
            files: Arc::new(SystemFiles),
            endpoints: Arc::new(EndpointClient::new(env.clone())),
            clock: Arc::new(SystemTime::now),
            wait: Arc::new(std::thread::sleep),
            env,
        }
    }
}

impl fmt::Debug for Outside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Outside")
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}
