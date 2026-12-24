//! [`S3Access`]: how the objects of S3 are requested in a run, and why that
//! cannot be set up.

use std::fmt;
use std::sync::Arc;

use super::chain::CredentialChain;
use super::credentials::Credentials;
use super::endpoint::{self, Endpoint, Target};
use super::outside::{Clock, EndpointFailure, Outside};
use super::region::Region;
use super::sign::{EMPTY_PAYLOAD, Parts, sign};
use super::time;
use crate::batch::Asked;
use crate::env::Environment;
use crate::error::Error;
use crate::location::{Location, Url, is_bucket};
use crate::warning::Warning;

/// What to do instead of a setup that gives no usable credentials. The command is that
/// of the AWS command line, which prints the keys of whatever it is set up with (D415).
pub(super) const GIVE_KEYS: &str = "give keys in AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and \
     AWS_SESSION_TOKEN, which `aws configure export-credentials --profile NAME --format env` \
     prints for a profile that the AWS command line can use, or set AWS_NO_SIGN_REQUEST=YES to \
     read a public bucket";

/// The same for a role that variables name. There may be no profile: the AWS command line
/// takes the role from the same variables.
pub(super) const GIVE_KEYS_OF_ROLE: &str = "give keys in AWS_ACCESS_KEY_ID, \
     AWS_SECRET_ACCESS_KEY and AWS_SESSION_TOKEN, which `aws configure export-credentials \
     --format env` prints where the AWS command line can take the role, or set \
     AWS_NO_SIGN_REQUEST=YES to read a public bucket";

/// How shared files that cannot be used are left unread, for a run whose
/// credentials do not come from them.
/// The endpoint comes first: files that name another store and are not read
/// would otherwise send the requests to AWS.
const NOT_READ: &str = "the shared files are left unread when AWS_REGION gives a region and \
     AWS_ENDPOINT_URL_S3 the endpoint, or AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true says that it \
     is AWS itself";

/// Why S3 access cannot be set up. The chain keeps it for the threads that
/// ask after the one that met it.
#[derive(Clone, Debug)]
pub(super) enum Fault {
    /// A setup that this version does not support (IO-20), and what to do
    /// instead.
    Unsupported {
        setup: String,
        instead: &'static str,
    },
    /// A variable, a file or an endpoint that cannot be used; `transient`
    /// when an endpoint may work again a moment later.
    Setup {
        place: String,
        reason: String,
        transient: bool,
    },
}

impl Fault {
    pub(super) fn unsupported(setup: impl Into<String>, instead: &'static str) -> Self {
        Self::Unsupported {
            setup: setup.into(),
            instead,
        }
    }

    pub(super) fn setup(place: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Setup {
            place: place.into(),
            reason: reason.into(),
            transient: false,
        }
    }

    /// The same fault, with more to its reason.
    fn and(mut self, more: &str) -> Self {
        if let Self::Setup { reason, .. } = &mut self {
            reason.push_str("; ");
            reason.push_str(more);
        }
        self
    }

    /// The failure of a credential endpoint.
    pub(super) fn endpoint(place: &str, failure: EndpointFailure) -> Self {
        Self::Setup {
            place: place.to_string(),
            reason: failure.cause,
            transient: failure.transient,
        }
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Unsupported { setup, instead } => Self::S3Unsupported { setup, instead },
            Fault::Setup {
                place,
                reason,
                transient,
            } => Self::S3Setup {
                place,
                reason,
                transient,
            },
        }
    }
}

/// The value of a variable that is yes or no, `None` when it is unset or
/// empty. The words are those GDAL takes, in any case. GDAL reads any other
/// text as yes; here it is an error, since the variables decide whether
/// requests are signed and encrypted.
pub(super) fn switch(env: &Environment, variable: &'static str) -> Result<Option<bool>, Fault> {
    let Some((_, value)) = env.first_set(&[variable]) else {
        return Ok(None);
    };
    yes_or_no(value)
        .map(Some)
        .ok_or_else(|| Fault::setup(variable, "it is neither YES nor NO"))
}

/// The meaning of a word that says yes or no, `None` for any other text.
pub(super) fn yes_or_no(value: &str) -> Option<bool> {
    let is = |words: [&str; 4]| {
        words
            .iter()
            .any(|word| value.trim().eq_ignore_ascii_case(word))
    };
    if is(["YES", "TRUE", "ON", "1"]) {
        Some(true)
    } else if is(["NO", "FALSE", "OFF", "0"]) {
        Some(false)
    } else {
        None
    }
}

/// How the objects of S3 are requested in a run.
#[derive(Debug)]
pub struct S3Access {
    chain: CredentialChain,
    clock: Clocked,
    endpoint: Endpoint,
    region: Option<Region>,
    requester_pays: bool,
}

/// The clock, which has no `Debug` of its own.
struct Clocked(Clock);

impl fmt::Debug for Clocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clock")
    }
}

/// One GET of an object: its URL, and the headers to send with it. The
/// signature holds for this URL and range, and for 15 minutes.
pub struct S3Request {
    url: Url,
    asked: Asked,
    headers: Vec<(String, String)>,
    credentials: Option<Arc<Credentials>>,
    region: String,
}

impl S3Request {
    /// The URL.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// What was signed, and is to be asked of the client: another range
    /// would have a signature that does not hold. A signature says nothing of
    /// the most bytes of a whole object, which the client holds to.
    pub fn asked(&self) -> &Asked {
        &self.asked
    }

    /// The credentials that signed it, `None` for a request that is not
    /// signed. When S3 refuses them, they are the ones refused, and not those
    /// that the chain has by then: another thread may have renewed them.
    /// `Arc::ptr_eq` tells the two apart.
    pub fn credentials(&self) -> Option<&Arc<Credentials>> {
        self.credentials.as_ref()
    }

    /// The region it was signed for, `us-east-1` when none is known.
    pub fn region(&self) -> &str {
        &self.region
    }

    /// The headers to add, by name and value: those of the signature, and
    /// `x-amz-request-payer`. `Host` and `Range` are signed and not among
    /// them, since the HTTP client writes both. Never to be printed.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The headers to add, without a copy.
    pub fn into_headers(self) -> Vec<(String, String)> {
        self.headers
    }
}

/// Shows the URL and the names of the headers.
impl fmt::Debug for S3Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("S3Request")
            .field("url", &self.url)
            .field("asked", &self.asked)
            .field("headers", &names)
            .finish()
    }
}

impl S3Access {
    /// Reads the region, the endpoint and the way buckets are named from the
    /// environment (IO-21), and from the profile what the environment does
    /// not say. Credentials are looked up with the first request.
    pub fn new(outside: Outside) -> Result<Self, Error> {
        let clock = Clocked(outside.clock.clone());
        let env = outside.env.clone();
        let chain = CredentialChain::new(outside);
        let (mut endpoint, settled) = Endpoint::of_environment(&env)?;
        let mut region = endpoint::region_of_environment(&env)?;
        // Without an endpoint, or without a region, the profile may give what
        // is missing, wherever the credentials come from and even when there
        // are none: a profile that cannot be read is an error here too, since
        // the requests may be meant for another store.
        let profile = if region.is_none() || !settled {
            Some(chain.profile().map_err(|fault| {
                // Keys that need no profile: the way out is to say what else
                // it is read for.
                if chain.needs_no_profile() {
                    fault.and(NOT_READ)
                } else {
                    fault
                }
            })?)
        } else {
            None
        };
        if let Some(profile) = &profile {
            if !settled
                && let Some(given) =
                    Endpoint::of_profile(&env, profile.settings(), &profile.sections)?
            {
                endpoint = given;
            }
            if region.is_none() {
                region = endpoint::region_of_profile(profile.settings())?;
            }
        }
        if matches!(endpoint, Endpoint::Aws { .. }) {
            endpoint::refuse_kinds(&env, profile.as_ref().map(|profile| profile.settings()))?;
        }
        const PAYER: &str = "AWS_REQUEST_PAYER";
        let requester_pays = match env.first_set(&[PAYER]) {
            None => false,
            Some((_, payer)) if payer.trim().eq_ignore_ascii_case("requester") => true,
            Some(_) => {
                return Err(Fault::setup(PAYER, "its one value is requester").into());
            }
        };
        Ok(Self {
            chain,
            clock,
            endpoint,
            region,
            requester_pays,
        })
    }

    /// The region that the environment or the profile gives. The one that a
    /// bucket reports is for [`S3Access::get`] to take.
    pub fn region(&self) -> Option<&Region> {
        self.region.as_ref()
    }

    /// The region that is given, `aws-global` being none.
    pub(super) fn given_region(&self) -> Option<&Region> {
        self.region.as_ref().filter(|region| !region.is_global())
    }

    /// Whether requests go to S3 itself, not to another store.
    pub(super) fn is_aws(&self) -> bool {
        matches!(self.endpoint, Endpoint::Aws { .. })
    }

    /// What was tolerated to set up S3 access, once a request was made.
    pub fn warnings(&self) -> Vec<Warning> {
        self.chain.warnings()
    }

    /// The credential chain.
    pub fn chain(&self) -> &CredentialChain {
        &self.chain
    }

    /// Where an object is requested, as long as its bucket reported no region.
    pub(super) fn url(&self, bucket: &str, key: &str) -> Result<Url, Error> {
        self.target(bucket, key, None).map(|(_, target)| target.url)
    }

    /// The region and the target of a request, `reported` being the region
    /// that the bucket reported.
    fn target<'a>(
        &'a self,
        bucket: &str,
        key: &str,
        reported: Option<&'a Region>,
    ) -> Result<(Option<&'a Region>, Target), Error> {
        let invalid = |reason| Error::InvalidLocation {
            location: Location::S3 {
                bucket: bucket.to_string(),
                key: key.to_string(),
            }
            .to_string(),
            reason,
        };
        if !is_bucket(bucket) {
            return Err(invalid("the name of the bucket is not one of S3"));
        }
        // Without a key the request would list the bucket.
        if key.is_empty() {
            return Err(invalid("the S3 location has no key"));
        }
        if matches!(self.endpoint, Endpoint::Aws { .. }) && bucket.ends_with("--x-s3") {
            return Err(Fault::unsupported(
                "a directory bucket (S3 Express One Zone, a name that ends with --x-s3)",
                "read a copy in a general purpose bucket",
            )
            .into());
        }
        // At S3 itself the bucket knows best (D98); at another store, the
        // region that is given does. `aws-global` settles the region against
        // the profile, and is none.
        let given = self.given_region();
        let region = if self.is_aws() {
            reported.or(given)
        } else {
            given.or(reported)
        }
        .or(self.region.as_ref());
        Ok((region, self.endpoint.target(bucket, key, region)?))
    }

    /// The request for a range of an object, or for the whole of it, signed
    /// for now with the credentials of now; not signed when there are none.
    /// `reported` is the region the bucket reported: at S3 itself it goes
    /// before the one that is given (D98), at another store it is used when
    /// none is. With neither, the request goes to the endpoint of S3 without
    /// region, whose answer reports it. An empty range is signed as
    /// none, and the client requests nothing for it.
    ///
    /// It may ask a credential endpoint, for a bounded time.
    pub fn get(
        &self,
        bucket: &str,
        key: &str,
        asked: &Asked,
        reported: Option<&Region>,
    ) -> Result<S3Request, Error> {
        let (region, target) = self.target(bucket, key, reported)?;
        let range = asked.range().filter(|range| range.end > range.start);
        let credentials = self.chain.credentials()?;
        let mut headers = Vec::new();
        if self.requester_pays {
            headers.push(("x-amz-request-payer", "requester".to_string()));
        }
        if let Some(credentials) = &credentials {
            let time = (self.clock.0)();
            headers.push(("x-amz-content-sha256", EMPTY_PAYLOAD.to_string()));
            headers.push(("x-amz-date", time::amz_date(time)));
            if let Some(token) = credentials.session_token() {
                headers.push(("x-amz-security-token", token.to_string()));
            }
            let range = range
                .as_ref()
                .map(|range| format!("bytes={}-{}", range.start, range.end - 1));
            let mut signed: Vec<(&str, &str)> = vec![("host", &target.host)];
            signed.extend(range.as_deref().map(|range| ("range", range)));
            signed.extend(headers.iter().map(|(name, value)| (*name, value.as_str())));
            let signature = sign(
                &Parts {
                    method: "GET",
                    path: &target.path,
                    query: &[],
                    headers: &signed,
                    payload: EMPTY_PAYLOAD,
                },
                credentials,
                Region::to_sign(region),
                "s3",
                time,
            );
            headers.push(("authorization", signature.authorization()));
        }
        Ok(S3Request {
            url: target.url,
            asked: asked.clone(),
            credentials,
            region: Region::to_sign(region).to_string(),
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        })
    }
}
