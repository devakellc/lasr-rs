//! The credential chain (IO-19, IO-20): where credentials are looked up, in
//! which order, and when temporary ones are renewed.
//!
//! The order: `AWS_NO_SIGN_REQUEST`; the environment; web identity
//! variables, which are refused, where the AWS SDKs would use them; the
//! profile of the shared files; the container endpoint; the EC2 metadata
//! service. A source that is set up and cannot be used is an error, never a
//! step to the next one: the requests would go out as someone else, or as
//! nobody. The one exception is the metadata service, which nothing sets up
//! and which most machines do not have: it is one source more until a
//! variable says where it is or it has given a token, and then a failure of
//! it is an error too (D96).
//!
//! What was found is kept for the run. Every wait is bounded: a request to
//! an endpoint has a deadline, and the threads that need credentials while
//! one of them asks for new ones either go on with those they have or wait
//! for that one attempt, whose failure they share.

use std::fmt;
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use super::access::{Fault, GIVE_KEYS, GIVE_KEYS_OF_ROLE, switch};
use super::credentials::{Credentials, MAX_ANSWER, is_visible, parse_credentials};
use super::outside::{EndpointAnswer, EndpointFailure, EndpointRequest, Method, Outside};
use super::profiles::{MAX_SHARED_FILE, Section, Sections, SharedFile, parse_shared_file};
use super::sign::uri_encode;
use crate::env::Environment;
use crate::error::Error;
use crate::location::{Location, Url};
use crate::warning::{Warning, WarningKind};

/// How long before they expire credentials are renewed. The EC2 service has
/// new ones "at least five minutes before the expiration of the old" (Amazon
/// EC2 User Guide, "Retrieve security credentials from instance metadata").
pub const RENEW_BEFORE: Duration = Duration::from_secs(5 * 60);

/// How long before they expire no thread goes on with old credentials while
/// another asks for new ones: they could expire on the way to S3.
pub const LAST_MINUTE: Duration = Duration::from_secs(60);

/// How long after an attempt to get credentials the next one is made, as
/// long as the last failed or those at hand still work.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);

/// The time the EC2 metadata service has to give credentials, its three
/// requests together, when the run does not know yet whether there is such a
/// service (IO-19).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// The time one attempt on an endpoint known to exist has.
pub const ENDPOINT_TIMEOUT: Duration = Duration::from_secs(2);

/// The attempts on the container endpoint while its failures are transient.
const CONTAINER_ATTEMPTS: usize = 3;

/// The pause between two of these attempts, as botocore makes it. With the
/// attempts it bounds the wait for a container endpoint to 8 s.
pub const ATTEMPT_PAUSE: Duration = Duration::from_secs(1);

/// The hosts of the container endpoints of ECS and EKS, which a full URL may
/// name over plain HTTP besides the machine itself.
const CONTAINER_HOSTS: [&str; 3] = ["169.254.170.2", "169.254.170.23", "[fd00:ec2::23]"];

const RELATIVE_URI: &str = "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI";
const FULL_URI: &str = "AWS_CONTAINER_CREDENTIALS_FULL_URI";
const TOKEN: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN";
const TOKEN_FILE: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE";
const CONTAINER: &str = "the container credential endpoint";
const METADATA: &str = "the EC2 metadata service";
const METADATA_ENDPOINT: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT";

/// The credentials of a run, looked up on first use and renewed before they
/// expire. Shared by every thread that signs requests.
pub struct CredentialChain {
    outside: Outside,
    /// The profile, read at most once: the region and the endpoint need it
    /// too.
    profile: OnceLock<Result<Arc<Profile>, Fault>>,
    state: Mutex<State>,
    /// Held by the thread that asks a source for credentials.
    asking: Mutex<()>,
    /// Whether the EC2 metadata service gave a token: there is one.
    metadata_answered: AtomicBool,
    /// What the look-up passed over.
    warnings: Mutex<Vec<Warning>>,
}

#[derive(Default)]
struct State {
    found: Option<Found>,
    /// When a source was last asked, and why that failed if it did.
    asked: Option<SystemTime>,
    fault: Option<Fault>,
    /// Whether S3 refused the credentials at hand for some request.
    refused: bool,
    /// Whether a source was last asked because of such a refusal.
    for_refusal: bool,
}

/// What the chain found.
#[derive(Clone)]
enum Found {
    /// Nothing: requests are not signed.
    Nothing,
    /// Credentials that stay for the run, and where they were found.
    Fixed(String, Arc<Credentials>),
    /// Credentials of an endpoint, which gives new ones.
    Renewed(Source, Arc<Credentials>),
}

/// An endpoint that gives credentials.
#[derive(Clone)]
enum Source {
    Container(Url),
    /// The EC2 metadata service at this base, such as
    /// `http://169.254.169.254`.
    Metadata(String),
}

/// What to do for a thread that needs credentials now.
enum Step {
    Use(Option<Arc<Credentials>>),
    Fail(Fault),
    /// Ask the source. `meanwhile`: what the thread may go on with when
    /// another one is asking already.
    Ask {
        meanwhile: Option<Arc<Credentials>>,
    },
}

/// The profile a run uses, from both shared files.
#[derive(Default)]
pub(super) struct Profile {
    /// Its settings; those of the credentials file go before those of the
    /// config file.
    settings: Section,
    /// What each file holds of it, with the name of the file for messages.
    credentials: Option<(String, Section)>,
    config: Option<(String, Section)>,
    /// The config file, for its `services` sections.
    pub(super) sections: Sections,
}

impl Profile {
    pub(super) fn settings(&self) -> &Section {
        &self.settings
    }
}

impl CredentialChain {
    /// The chain over what `outside` gives. Nothing is looked up yet.
    pub fn new(outside: Outside) -> Self {
        Self {
            outside,
            profile: OnceLock::new(),
            state: Mutex::default(),
            asking: Mutex::default(),
            metadata_answered: AtomicBool::new(false),
            warnings: Mutex::default(),
        }
    }

    /// The credentials to sign a request with now, `None` when it is to be
    /// sent unsigned: `AWS_NO_SIGN_REQUEST` is `YES`, or no source has any.
    ///
    /// The first call looks for them. Temporary ones are renewed when they
    /// expire within [`RENEW_BEFORE`]; when that fails, those at hand are
    /// used until they expire, and an attempt is made again every
    /// [`RETRY_AFTER`]. The errors: a setup that is not supported (IO-20),
    /// one that cannot be used, and an endpoint that gives no credentials.
    pub fn credentials(&self) -> Result<Option<Arc<Credentials>>, Error> {
        let _asking = match self.next_step() {
            Step::Use(credentials) => return Ok(credentials),
            Step::Fail(fault) => return Err(fault.into()),
            Step::Ask { meanwhile: None } => {
                self.asking.lock().unwrap_or_else(PoisonError::into_inner)
            }
            Step::Ask { meanwhile } => match self.asking.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(guard)) => guard.into_inner(),
                Err(TryLockError::WouldBlock) => return Ok(meanwhile),
            },
        };
        // Another thread may have asked since: its answer, or its failure,
        // is this thread's too.
        let meanwhile = match self.next_step() {
            Step::Use(credentials) => return Ok(credentials),
            Step::Fail(fault) => return Err(fault.into()),
            Step::Ask { meanwhile } => meanwhile,
        };
        let (known, for_refusal) = {
            let state = self.state();
            (state.found.clone(), state.refused)
        };
        // `asking` is held and `state` is not: other threads look at it.
        let outcome = match &known {
            Some(Found::Renewed(source, _)) => self
                .ask(source, ENDPOINT_TIMEOUT)
                .map(|credentials| Found::Renewed(source.clone(), credentials)),
            _ => self.look_up(),
        };
        let now = (self.outside.clock)();
        let mut state = self.state();
        state.asked = Some(now);
        state.for_refusal = for_refusal;
        match outcome {
            Ok(found) => {
                state.fault = None;
                state.refused = false;
                let credentials = found.credentials();
                state.found = Some(found);
                Ok(credentials)
            }
            Err(fault) => {
                state.fault = Some(fault.clone());
                // Those at hand, as long as they work.
                match meanwhile.or_else(|| state.usable(now)) {
                    Some(credentials) => Ok(Some(credentials)),
                    None => Err(fault.into()),
                }
            }
        }
    }

    /// S3 refused `credentials`, which signed a request, as expired or
    /// withdrawn. Returns whether [`CredentialChain::credentials`] may give
    /// others now, so that the request is worth signing again.
    ///
    /// Credentials of an endpoint are asked for again with the next request
    /// when the chain still has them; when another thread has renewed them
    /// since, the newer ones stay. An endpoint that was asked for that reason
    /// within [`RETRY_AFTER`] is not asked again: however many requests S3
    /// refuses, it gets one request in that time. Until then the credentials
    /// it gave are used on, since one bucket may refuse what another takes.
    /// Those of the environment and the shared files stay for the run: there
    /// are no others.
    pub fn refused(&self, credentials: &Arc<Credentials>) -> bool {
        let now = (self.outside.clock)();
        let mut state = self.state();
        match &state.found {
            Some(Found::Renewed(_, current)) if Arc::ptr_eq(current, credentials) => {
                let failed = state.just_asked(now) && state.fault.is_some();
                let again = !failed && !state.held(now);
                state.refused = true;
                again
            }
            Some(Found::Renewed(..)) => true,
            _ => false,
        }
    }

    /// Where the credentials at hand come from, for a message: a file, the
    /// environment or an endpoint, never what one of them holds. `None` when
    /// there are none.
    pub(super) fn source(&self) -> Option<String> {
        match self.state().found.as_ref()? {
            Found::Nothing => None,
            Found::Fixed(place, _) => Some(place.clone()),
            Found::Renewed(Source::Container(_), _) => Some(CONTAINER.to_string()),
            Found::Renewed(Source::Metadata(_), _) => Some(METADATA.to_string()),
        }
    }

    /// The profile of the shared files, read on first use: the one
    /// `AWS_PROFILE` names, else `AWS_DEFAULT_PROFILE`, else `default`. A
    /// profile that is named and is in neither file is an error; without
    /// `default`, the profile is empty.
    pub(super) fn profile(&self) -> Result<Arc<Profile>, Fault> {
        self.profile
            .get_or_init(|| read_profile(&self.outside).map(Arc::new))
            .clone()
    }

    /// Whether the credentials do not come from a profile, whatever it holds:
    /// requests are not signed, or the environment has the keys.
    pub(super) fn needs_no_profile(&self) -> bool {
        let env = &self.outside.env;
        matches!(unsigned(env), Ok(true)) || matches!(of_environment(env), Ok(Some(_)))
    }

    /// What this thread does now. The state is free again when it returns: a
    /// thread that waited for `asking` with it would stop the one that asks.
    fn next_step(&self) -> Step {
        let now = (self.outside.clock)();
        let state = self.state();
        state.step(now)
    }

    /// What was tolerated to find the credentials, once they were looked up:
    /// the settings of a profile that were passed over for its keys.
    pub fn warnings(&self) -> Vec<Warning> {
        self.warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Goes through the sources, in the order of IO-19.
    fn look_up(&self) -> Result<Found, Fault> {
        let env = &self.outside.env;
        if unsigned(env)? {
            return Ok(Found::Nothing);
        }
        if let Some(credentials) = of_environment(env)? {
            let place = "the environment".to_string();
            return Ok(Found::Fixed(place, Arc::new(credentials)));
        }
        if is_set(env, "AWS_WEB_IDENTITY_TOKEN_FILE") {
            return Err(web_identity("AWS_ROLE_ARN and AWS_WEB_IDENTITY_TOKEN_FILE"));
        }
        if let Some((place, credentials, warning)) = of_profile(&*self.profile()?)? {
            *self.warnings.lock().unwrap_or_else(PoisonError::into_inner) =
                warning.into_iter().collect();
            return Ok(Found::Fixed(place, Arc::new(credentials)));
        }
        if let Some(url) = container_url(env)? {
            let source = Source::Container(url);
            let credentials = self.ask(&source, ENDPOINT_TIMEOUT)?;
            return Ok(Found::Renewed(source, credentials));
        }
        // AWS documents `false` as a value, "Use IMDS to obtain credentials".
        if switch(env, "AWS_EC2_METADATA_DISABLED")? != Some(true) {
            let base = metadata_base(env)?;
            // A service that answered before is not probed for: it is there.
            let timeout = if self.metadata_answered.load(Ordering::SeqCst) {
                ENDPOINT_TIMEOUT
            } else {
                PROBE_TIMEOUT
            };
            if let Some(credentials) = self.ask_metadata(&base, timeout)? {
                let source = Source::Metadata(base);
                return Ok(Found::Renewed(source, usable(credentials, METADATA, self)?));
            }
        }
        // The SDKs do nothing with a role alone; instead of an unsigned
        // request, IO-20 says why there are no credentials.
        if is_set(env, "AWS_ROLE_ARN") {
            return Err(web_identity("AWS_ROLE_ARN"));
        }
        Ok(Found::Nothing)
    }

    /// Asks an endpoint for credentials.
    fn ask(&self, source: &Source, timeout: Duration) -> Result<Arc<Credentials>, Fault> {
        match source {
            Source::Container(url) => {
                let credentials = self.ask_container(url, timeout)?;
                usable(credentials, CONTAINER, self)
            }
            Source::Metadata(base) => {
                let credentials = self.ask_metadata(base, timeout)?.ok_or_else(|| {
                    Fault::setup(METADATA, "it gave credentials before and no longer does")
                })?;
                usable(credentials, METADATA, self)
            }
        }
    }

    /// The credentials of the container endpoint. Its URL is not shown: on
    /// ECS the path is all that one needs to get them.
    fn ask_container(&self, url: &Url, timeout: Duration) -> Result<Credentials, Fault> {
        let mut headers = vec![("Accept", "application/json".to_string())];
        // Read for each attempt to renew: EKS writes a new token to the file.
        headers.extend(self.container_token()?.map(|t| ("Authorization", t)));
        let mut attempt = 1;
        loop {
            let sent = self.outside.endpoints.send(&EndpointRequest {
                method: Method::Get,
                url,
                headers: headers.clone(),
                deadline: Instant::now() + timeout,
            });
            let failure = match sent {
                Ok(EndpointAnswer { status: 200, body }) => {
                    return parse_credentials(&body).map_err(|e| Fault::setup(CONTAINER, e));
                }
                Ok(EndpointAnswer { status, .. }) => refusal(status),
                Err(failure) => failure,
            };
            if !failure.transient || attempt == CONTAINER_ATTEMPTS {
                return Err(Fault::endpoint(CONTAINER, failure));
            }
            attempt += 1;
            (self.outside.wait)(ATTEMPT_PAUSE);
        }
    }

    /// The value of the `Authorization` header for the container endpoint:
    /// the content of the file, else the variable.
    fn container_token(&self) -> Result<Option<String>, Fault> {
        let env = &self.outside.env;
        let (variable, token) = if let Some((_, path)) = env.first_set(&[TOKEN_FILE]) {
            let bytes = self
                .outside
                .files
                .read(&env.file(path), MAX_ANSWER)
                // Not the path: it may be the token, put in the wrong variable.
                .map_err(|e| {
                    Fault::setup(TOKEN_FILE, format!("the file it names cannot be read: {e}"))
                })?;
            let token = String::from_utf8(bytes)
                .map_err(|_| Fault::setup(TOKEN_FILE, "the token is not text"))?;
            (TOKEN_FILE, token.trim_end().to_string())
        } else if let Some((_, token)) = env.first_set(&[TOKEN]) {
            (TOKEN, token.to_string())
        } else {
            return Ok(None);
        };
        // Spaces are part of it, as in `Basic abcd`; a line end would add a
        // header.
        if token.trim().is_empty() || !token.split(' ').all(is_visible) {
            return Err(Fault::setup(
                variable,
                "the token is empty or holds a character that a header cannot",
            ));
        }
        Ok(Some(token))
    }

    /// The credentials of the EC2 metadata service, version 2: a token by
    /// PUT, the name of the role of the instance, its credentials, all within
    /// `timeout`.
    ///
    /// `None` when there is no such service, that is when it never gave a
    /// token and no variable says where it is (D96), and when it says that the instance has no role, by a 404 or an
    /// empty list. Anything else is an error: this is an instance, and
    /// unsigned requests would hide why its role does not work.
    fn ask_metadata(&self, base: &str, timeout: Duration) -> Result<Option<Credentials>, Fault> {
        const ROLES: &str = "/latest/meta-data/iam/security-credentials/";
        const TOKEN_HEADER: &str = "X-aws-ec2-metadata-token";
        let deadline = Instant::now() + timeout;
        let send = |method, path: &str, header: (&'static str, String)| {
            // The base was parsed when it was chosen, and nothing added to it
            // can make it invalid.
            let url = Url::parse(&format!("{base}{path}")).map_err(|_| EndpointFailure {
                transient: false,
                cause: "its address is not a URL".to_string(),
            })?;
            let answer = self.outside.endpoints.send(&EndpointRequest {
                method,
                url: &url,
                headers: vec![header],
                deadline,
            })?;
            Ok::<_, EndpointFailure>((answer.status, answer.body))
        };
        // The token serves this exchange alone.
        let lifetime = ("X-aws-ec2-metadata-token-ttl-seconds", "60".to_string());
        let token = match send(Method::Put, "/latest/api/token", lifetime) {
            Ok((200, body)) => header_value(&body).ok_or_else(|| EndpointFailure {
                transient: false,
                cause: "it gave no token".to_string(),
            }),
            Ok((status, _)) => Err(refusal(status)),
            Err(failure) => Err(failure),
        };
        let token = match token {
            Ok(token) => token,
            Err(failure) if self.metadata_answered.load(Ordering::SeqCst) => {
                return Err(Fault::endpoint(METADATA, failure));
            }
            // Somebody said where the service is (D96).
            Err(failure) if is_set(&self.outside.env, METADATA_ENDPOINT) => {
                let cause = format!(
                    "{METADATA_ENDPOINT} says where it is, and nothing there gives a token \
                     ({}): set AWS_NO_SIGN_REQUEST=YES to read public buckets, or \
                     AWS_EC2_METADATA_DISABLED=true",
                    failure.cause
                );
                return Err(Fault::endpoint(
                    METADATA,
                    EndpointFailure { cause, ..failure },
                ));
            }
            Err(_) => return Ok(None),
        };
        self.metadata_answered.store(true, Ordering::SeqCst);

        let roles = match send(Method::Get, ROLES, (TOKEN_HEADER, token.clone())) {
            Ok((200, body)) => body,
            Ok((404, _)) => return Ok(None),
            Ok((status, _)) => return Err(Fault::endpoint(METADATA, refusal(status))),
            Err(failure) => return Err(Fault::endpoint(METADATA, failure)),
        };
        if roles.trim_ascii().is_empty() {
            return Ok(None);
        }
        let first = roles.trim_ascii().split(|&b| b == b'\n').next();
        let role = first.and_then(header_value).ok_or_else(|| {
            Fault::setup(METADATA, "the name of the role of this instance is not one")
        })?;
        let path = format!("{ROLES}{}", uri_encode(&role, false));
        let failure = match send(Method::Get, &path, (TOKEN_HEADER, token)) {
            Ok((200, body)) => match parse_credentials(&body) {
                Ok(credentials) => return Ok(Some(credentials)),
                Err(cause) => EndpointFailure {
                    transient: false,
                    cause,
                },
            },
            Ok((status, _)) => refusal(status),
            Err(failure) => failure,
        };
        Err(Fault::endpoint(
            METADATA,
            EndpointFailure {
                cause: format!(
                    "it names a role for this instance and gives no credentials: {}",
                    failure.cause
                ),
                ..failure
            },
        ))
    }
}

/// An answer that is not what was asked for, by its status. Those of IO-9
/// may be another a moment later.
fn refusal(status: u16) -> EndpointFailure {
    EndpointFailure {
        transient: matches!(status, 408 | 429 | 500 | 502 | 503 | 504),
        cause: format!("it answered {status}"),
    }
}

impl fmt::Debug for CredentialChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialChain")
            .field("outside", &self.outside)
            .finish_non_exhaustive()
    }
}

impl Found {
    fn credentials(&self) -> Option<Arc<Credentials>> {
        match self {
            Self::Nothing => None,
            Self::Fixed(_, credentials) | Self::Renewed(_, credentials) => {
                Some(Arc::clone(credentials))
            }
        }
    }
}

impl State {
    /// Whether a source was asked within [`RETRY_AFTER`]. A clock set back
    /// does not hold up the next attempt.
    fn just_asked(&self, now: SystemTime) -> bool {
        self.asked
            .and_then(|asked| now.duration_since(asked).ok())
            .is_some_and(|since| since < RETRY_AFTER)
    }

    /// Whether the endpoint of credentials that S3 refused is not asked for
    /// others now: it was, for a refusal, within [`RETRY_AFTER`], and gave
    /// those at hand.
    fn held(&self, now: SystemTime) -> bool {
        self.just_asked(now) && self.for_refusal && self.fault.is_none()
    }

    /// What a thread that needs credentials at `now` does.
    fn step(&self, now: SystemTime) -> Step {
        let just_asked = self.just_asked(now);
        let failed = || self.fault.clone().filter(|_| just_asked);
        let (credentials, expires) = match &self.found {
            None => {
                return match failed() {
                    Some(fault) => Step::Fail(fault),
                    None => Step::Ask { meanwhile: None },
                };
            }
            // Those that S3 refused are as good as expired, until their
            // endpoint was asked for others and has none: then they are used
            // on, since another bucket may take them.
            Some(Found::Renewed(..)) if self.refused && !self.held(now) => {
                return match failed() {
                    Some(fault) => Step::Fail(fault),
                    None => Step::Ask { meanwhile: None },
                };
            }
            Some(Found::Renewed(_, credentials)) => match credentials.expires() {
                Some(expires) => (credentials, expires),
                None => return Step::Use(Some(Arc::clone(credentials))),
            },
            Some(found) => return Step::Use(found.credentials()),
        };
        let left = expires.duration_since(now).unwrap_or_default();
        if left > RENEW_BEFORE || (!left.is_zero() && just_asked) {
            Step::Use(Some(Arc::clone(credentials)))
        } else if left > LAST_MINUTE {
            Step::Ask {
                meanwhile: Some(Arc::clone(credentials)),
            }
        } else if left.is_zero()
            && let Some(fault) = failed()
        {
            Step::Fail(fault)
        } else {
            Step::Ask { meanwhile: None }
        }
    }

    /// The credentials at hand when they have not expired and S3 did not
    /// refuse them.
    fn usable(&self, now: SystemTime) -> Option<Arc<Credentials>> {
        if self.refused {
            return None;
        }
        self.found
            .as_ref()?
            .credentials()
            .filter(|credentials| credentials.expires().is_none_or(|expires| expires > now))
    }
}

/// Credentials that an endpoint gave, unless they have expired: then either
/// the endpoint or the clock of this machine is wrong, and S3 would refuse
/// the signature.
fn usable(
    credentials: Credentials,
    place: &str,
    chain: &CredentialChain,
) -> Result<Arc<Credentials>, Fault> {
    let now = (chain.outside.clock)();
    if credentials.expires().is_some_and(|expires| expires <= now) {
        return Err(Fault::setup(
            place,
            "the credentials it gives have expired already: is the clock of this machine right?",
        ));
    }
    Ok(Arc::new(credentials))
}

/// Whether the environment asks for unsigned requests.
fn unsigned(env: &Environment) -> Result<bool, Fault> {
    Ok(switch(env, "AWS_NO_SIGN_REQUEST")? == Some(true))
}

fn is_set(env: &Environment, variable: &str) -> bool {
    env.first_set(&[variable]).is_some()
}

fn web_identity(variables: &str) -> Fault {
    Fault::unsupported(
        format!("a role taken with a web identity token ({variables})"),
        GIVE_KEYS_OF_ROLE,
    )
}

/// The keys of the environment. One of the two alone is an error.
fn of_environment(env: &Environment) -> Result<Option<Credentials>, Fault> {
    const ID: &str = "AWS_ACCESS_KEY_ID";
    const SECRET: &str = "AWS_SECRET_ACCESS_KEY";
    let value = |name| env.first_set(&[name]).map(|(_, value)| value);
    let (id, secret) = match (value(ID), value(SECRET)) {
        (None, None) => return Ok(None),
        (Some(id), Some(secret)) => (id, secret),
        (Some(_), None) => {
            return Err(Fault::setup(
                SECRET,
                "it is not set, and AWS_ACCESS_KEY_ID is",
            ));
        }
        (None, Some(_)) => {
            return Err(Fault::setup(
                ID,
                "it is not set, and AWS_SECRET_ACCESS_KEY is",
            ));
        }
    };
    Credentials::new(id, secret, value("AWS_SESSION_TOKEN"), None)
        .map(Some)
        .map_err(|reason| Fault::setup("the credentials of the environment", reason))
}

/// Reads the shared files and picks the profile. A file is named in messages
/// by its variable or its usual place, not by its path, which may be what a
/// variable holds.
fn read_profile(outside: &Outside) -> Result<Profile, Fault> {
    let named = outside
        .env
        .first_set(&["AWS_PROFILE", "AWS_DEFAULT_PROFILE"]);
    let name = named.map_or("default", |(_, name)| name);
    let read = |variable: &str, default, file| -> Result<Option<(String, Sections)>, Fault> {
        let Some((path, given)) = shared_file(&outside.env, variable, default) else {
            return Ok(None);
        };
        let place = if given {
            format!("the file named by {variable}")
        } else {
            format!("~/.aws/{default}")
        };
        let bytes = match outside
            .files
            .read(&outside.env.file(&path), MAX_SHARED_FILE)
        {
            Ok(bytes) => bytes,
            // Most machines have neither file.
            Err(e) if !given && absent(&e) => return Ok(None),
            Err(e) => return Err(Fault::setup(place, format!("cannot read it: {e}"))),
        };
        let sections = parse_shared_file(&bytes, file)
            .map_err(|e| Fault::setup(place.as_str(), e.to_string()))?;
        Ok(Some((place, sections)))
    };
    let credentials = read(
        "AWS_SHARED_CREDENTIALS_FILE",
        "credentials",
        SharedFile::Credentials,
    )?;
    let config = read("AWS_CONFIG_FILE", "config", SharedFile::Config)?;

    let of = |file: &Option<(String, Sections)>| {
        let (place, sections) = file.as_ref()?;
        Some((place.clone(), sections.profiles.get(name)?.clone()))
    };
    let (credentials, config, sections) = (
        of(&credentials),
        of(&config),
        config.map(|(_, sections)| sections).unwrap_or_default(),
    );
    let settings = match (&credentials, &config) {
        (Some((_, first)), Some((_, second))) => first.over(second),
        (Some((_, only)), None) | (None, Some((_, only))) => only.clone(),
        (None, None) => match named {
            Some((variable, _)) => {
                return Err(Fault::setup(
                    variable,
                    "no AWS profile has the name it gives",
                ));
            }
            None => Section::default(),
        },
    };
    Ok(Profile {
        settings,
        credentials,
        config,
        sections,
    })
}

/// Whether an error on a file nobody named says that there is none.
fn absent(error: &io::Error) -> bool {
    use io::ErrorKind as K;
    matches!(error.kind(), K::NotFound | K::NotADirectory)
}

/// The path of a shared file, and whether a variable gave it: the variable,
/// a `~/` at its start being the home directory, else the file in `.aws` of
/// the home directory.
fn shared_file(env: &Environment, variable: &str, name: &str) -> Option<(PathBuf, bool)> {
    let home = || {
        if let Some((_, home)) = env.first_set(&["HOME"]) {
            return Some(PathBuf::from(home));
        }
        if !cfg!(windows) {
            return None;
        }
        if let Some((_, home)) = env.first_set(&["USERPROFILE"]) {
            return Some(PathBuf::from(home));
        }
        let drive = env.first_set(&["HOMEDRIVE"])?.1;
        let path = env.first_set(&["HOMEPATH"])?.1;
        Some(PathBuf::from(format!("{drive}{path}")))
    };
    if let Some((_, path)) = env.first_set(&[variable]) {
        let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
        let in_home = path
            .strip_prefix('~')
            .and_then(|rest| rest.strip_prefix(separators))
            .and_then(|rest| Some(home()?.join(rest)));
        return Some((in_home.unwrap_or_else(|| PathBuf::from(path)), true));
    }
    Some((home()?.join(".aws").join(name), false))
}

/// The keys of a profile, `None` when it has none (IO-19, IO-20).
///
/// A profile with a role is refused by name, whatever keys it holds: they are
/// those that take the role, another identity than the one it means. Else
/// complete keys are used, with a warning for each other way to get
/// credentials that the profile sets up beside them (D51); without keys, that
/// way is what the profile means, and it is refused by name.
///
/// Keys are complete when one file holds both: the credentials file first,
/// then the config file, never a key or the token of one with those of the
/// other. One key alone in a file is an error, whatever else there is (D50).
fn of_profile(profile: &Profile) -> Result<Option<(String, Credentials, Option<Warning>)>, Fault> {
    let refuse = |setting: &str| {
        Fault::unsupported(format!("an AWS profile that sets {setting}"), GIVE_KEYS)
    };
    let settings = &profile.settings;
    if settings.get("role_arn").is_some() {
        return Err(refuse("role_arn"));
    }
    // Known names: what a file adds to `sso_` is not shown.
    let mut others = Vec::new();
    if settings.names().any(|name| name.starts_with("sso_")) {
        others.push("sso_*");
    }
    // The last three belong to a role, and get nothing without one.
    for name in [
        "credential_process",
        "login_session",
        "web_identity_token_file",
        "credential_source",
        "source_profile",
    ] {
        if settings.get(name).is_some() {
            others.push(name);
        }
    }
    for (file, section) in [&profile.credentials, &profile.config]
        .into_iter()
        .flatten()
    {
        let place = || format!("the AWS profile in {file}");
        let (id, secret) = match (
            section.get("aws_access_key_id"),
            section.get("aws_secret_access_key"),
        ) {
            (None, None) => continue,
            (Some(id), Some(secret)) => (id, secret),
            (Some(_), None) => {
                return Err(Fault::setup(
                    place(),
                    "it has aws_access_key_id and no aws_secret_access_key",
                ));
            }
            (None, Some(_)) => {
                return Err(Fault::setup(
                    place(),
                    "it has aws_secret_access_key and no aws_access_key_id",
                ));
            }
        };
        let credentials = Credentials::new(id, secret, section.get("aws_session_token"), None)
            .map_err(|reason| Fault::setup(place(), reason))?;
        let warning = (!others.is_empty()).then(|| Warning {
            // The name of the file for messages, not its path.
            location: Location::local(file),
            kind: WarningKind::S3SettingsPassedOver { settings: others },
        });
        return Ok(Some((place(), credentials, warning)));
    }
    match others.first() {
        Some(setting) => Err(refuse(setting)),
        None => Ok(None),
    }
}

/// The URL of the container endpoint, `None` when neither variable is set.
/// The relative one goes before the full one, as AWS documents. A full URL
/// that is not HTTPS names this machine or an address of ECS or EKS: the
/// token and the keys would cross a network in the clear otherwise.
fn container_url(env: &Environment) -> Result<Option<Url>, Fault> {
    if let Some((_, path)) = env.first_set(&[RELATIVE_URI]) {
        if !path.starts_with('/') {
            return Err(Fault::setup(RELATIVE_URI, "it does not start with /"));
        }
        return Url::parse(&format!("http://{}{path}", CONTAINER_HOSTS[0]))
            .map(Some)
            .map_err(|_| Fault::setup(RELATIVE_URI, "it is not a valid path"));
    }
    let Some((_, url)) = env.first_set(&[FULL_URI]) else {
        return Ok(None);
    };
    let url = Url::parse(url)
        .map_err(|_| Fault::setup(FULL_URI, "it is not a valid http or https URL"))?;
    let host = url.host();
    let loopback = host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if !(url.is_https() || loopback || CONTAINER_HOSTS.contains(&host)) {
        return Err(Fault::setup(
            FULL_URI,
            "over http, only this machine and the container endpoints of ECS and EKS are asked \
             for credentials",
        ));
    }
    Ok(Some(url))
}

/// The address of the EC2 metadata service: the one
/// `AWS_EC2_METADATA_SERVICE_ENDPOINT` gives, else that of the mode
/// `AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE`, IPv4 or IPv6.
fn metadata_base(env: &Environment) -> Result<String, Fault> {
    const MODE: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE";
    if let Some((_, url)) = env.first_set(&[METADATA_ENDPOINT]) {
        let base = url.trim().trim_end_matches('/');
        if base.contains(['?', '#', '@']) || Url::parse(base).is_err() {
            return Err(Fault::setup(
                METADATA_ENDPOINT,
                "it is not a valid http or https URL",
            ));
        }
        return Ok(base.to_string());
    }
    match env.first_set(&[MODE]) {
        None => Ok("http://169.254.169.254".to_string()),
        Some((_, mode)) if mode.eq_ignore_ascii_case("ipv4") => {
            Ok("http://169.254.169.254".to_string())
        }
        Some((_, mode)) if mode.eq_ignore_ascii_case("ipv6") => {
            Ok("http://[fd00:ec2::254]".to_string())
        }
        Some(_) => Err(Fault::setup(MODE, "it is neither IPv4 nor IPv6")),
    }
}

/// What the metadata service gave as a word: the token, the name of a role.
/// `None` when it is empty or cannot be a header or part of a path.
fn header_value(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    (!text.is_empty() && is_visible(text)).then(|| text.to_string())
}
