//! S3 access (section 5.3 of the specification): signed requests (IO-18),
//! the credential chain (IO-19, IO-20), and the region, endpoint and
//! addressing of a bucket (IO-21).
//!
//! [`S3Access`] turns a bucket, a key and a range into the URL and the
//! headers of one GET, signed for the moment it is made: each attempt of a
//! request asks for its own. It sends nothing to S3; what it needs from
//! outside, the environment, files, the credential endpoints and the clock,
//! comes with [`Outside`]. The byte sources do not use it yet: opening an S3
//! location waits for the second half of work package P1-6.
//!
//! No key, token or signature is printed: the types that hold one have a
//! `Debug` without it and no `Display`, and errors name the variable, the
//! file and its line, or the endpoint, never what they hold.
//!
//! The parsers of external data are functions of bytes that use nothing
//! else: [`parse_shared_file`], [`parse_credentials`] and
//! [`Region::parse`].

mod chain;
mod credentials;
mod endpoint;
mod hash;
mod outside;
mod profiles;
mod sign;
mod time;

use std::fmt;
use std::ops::Range;

pub use self::chain::{
    CredentialChain, ENDPOINT_TIMEOUT, LAST_MINUTE, PROBE_TIMEOUT, RENEW_BEFORE, RETRY_AFTER,
};
pub use self::credentials::{Credentials, MAX_ANSWER, parse_credentials};
pub use self::endpoint::Region;
pub use self::outside::{
    Clock, EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints, Files, Method, Outside,
    SystemFiles,
};
pub use self::profiles::{
    MAX_SHARED_FILE, ParseError, Section, Sections, SharedFile, parse_shared_file,
};

use self::endpoint::Endpoint;
use self::sign::{EMPTY_PAYLOAD, Parts, sign};
use crate::env::Environment;
use crate::error::Error;
use crate::location::{Location, Url, is_bucket};

/// What to do instead of a setup that gives no usable credentials.
const GIVE_KEYS: &str = "give keys in AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY and \
     AWS_SESSION_TOKEN, or set AWS_NO_SIGN_REQUEST=YES to read a public bucket";

/// Why S3 access cannot be set up. The chain keeps it for the threads that
/// ask after the one that met it.
#[derive(Clone, Debug)]
enum Fault {
    /// A setup that this version does not support (IO-20), and what to do
    /// instead.
    Unsupported {
        setup: String,
        instead: &'static str,
    },
    /// A variable, a file or an endpoint that cannot be used.
    Setup { place: String, reason: String },
}

impl Fault {
    fn unsupported(setup: impl Into<String>, instead: &'static str) -> Self {
        Self::Unsupported {
            setup: setup.into(),
            instead,
        }
    }

    fn setup(place: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Setup {
            place: place.into(),
            reason: reason.into(),
        }
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Unsupported { setup, instead } => Self::S3Unsupported { setup, instead },
            Fault::Setup { place, reason } => Self::S3Setup { place, reason },
        }
    }
}

/// The value of a variable that is yes or no, `None` when it is unset or
/// empty. The words are those GDAL takes, in any case. GDAL reads any other
/// text as yes; here it is an error, since the variables decide whether
/// requests are signed and encrypted.
fn switch(env: &Environment, variable: &'static str) -> Result<Option<bool>, Fault> {
    let Some((_, value)) = env.first_set(&[variable]) else {
        return Ok(None);
    };
    let is = |words: [&str; 4]| {
        words
            .iter()
            .any(|word| value.trim().eq_ignore_ascii_case(word))
    };
    if is(["YES", "TRUE", "ON", "1"]) {
        Ok(Some(true))
    } else if is(["NO", "FALSE", "OFF", "0"]) {
        Ok(Some(false))
    } else {
        Err(Fault::setup(variable, "it is neither YES nor NO"))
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
    headers: Vec<(String, String)>,
}

impl S3Request {
    /// The URL.
    pub fn url(&self) -> &Url {
        &self.url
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
            .field("headers", &names)
            .finish()
    }
}

impl S3Access {
    /// Reads the region, the endpoint and the way buckets are named from the
    /// environment (IO-21), and from the profile what the environment does
    /// not say. Credentials are looked up with the first request.
    ///
    /// With `AWS_NO_SIGN_REQUEST` no shared file is read: a public bucket can
    /// be read whatever is wrong with them.
    pub fn new(outside: Outside) -> Result<Self, Error> {
        let clock = Clocked(outside.clock.clone());
        let env = outside.env.clone();
        let chain = CredentialChain::new(outside);
        let (endpoint, settled) = Endpoint::of_environment(&env)?;
        let mut region = endpoint::region_of_environment(&env)?;
        if (region.is_none() || !settled) && !chain::unsigned(&env)? {
            let profile = chain.profile()?;
            if !settled {
                endpoint::refuse_endpoint_of_profile(profile.settings(), &profile.sections)?;
            }
            if region.is_none() {
                region = endpoint::region_of_profile(profile.settings())?;
            }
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

    /// The region that the environment or the profile gives. Without one, it
    /// is the one the bucket reports in the header `x-amz-bucket-region` of
    /// its answers, which [`S3Access::get`] takes.
    pub fn region(&self) -> Option<&Region> {
        self.region.as_ref()
    }

    /// The credential chain.
    pub fn chain(&self) -> &CredentialChain {
        &self.chain
    }

    /// The request for `range` of an object, or for the whole of it, signed
    /// for now with the credentials of now; not signed when there are none.
    /// `reported` is the region the bucket reported, used when none was
    /// given; with neither, the request goes to the endpoint of S3 without
    /// region, whose answer reports it. An empty range counts as none.
    ///
    /// It may ask a credential endpoint, for a bounded time.
    pub fn get(
        &self,
        bucket: &str,
        key: &str,
        range: Option<&Range<u64>>,
        reported: Option<&Region>,
    ) -> Result<S3Request, Error> {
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
        let region = self.region.as_ref().or(reported);
        let target = self.endpoint.target(bucket, key, region)?;
        let mut headers = Vec::new();
        if self.requester_pays {
            headers.push(("x-amz-request-payer", "requester".to_string()));
        }
        if let Some(credentials) = self.chain.credentials()? {
            let time = (self.clock.0)();
            headers.push(("x-amz-content-sha256", EMPTY_PAYLOAD.to_string()));
            headers.push(("x-amz-date", time::amz_date(time)));
            if let Some(token) = credentials.session_token() {
                headers.push(("x-amz-security-token", token.to_string()));
            }
            let range = range
                .filter(|range| range.end > range.start)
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
                &credentials,
                Region::to_sign(region),
                "s3",
                time,
            );
            headers.push(("authorization", signature.authorization()));
        }
        Ok(S3Request {
            url: target.url,
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests;
