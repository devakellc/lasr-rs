//! S3 access (section 5.3 of the specification): signed requests (IO-18),
//! the credential chain (IO-19, IO-20), and the region, endpoint and
//! addressing of a bucket (IO-21).
//!
//! `S3Access` turns a bucket, a key and a range into the URL and the
//! headers of one GET, signed for the moment it is made: each attempt of a
//! request asks for its own. It sends nothing to S3; what it needs from
//! outside, the environment, files, the credential endpoints and the clock,
//! comes with `Outside`. The byte sources do not use it yet: opening an S3
//! location waits for the second half of work package P1-6.
//!
//! No key, token or signature is printed: the types that hold one have a
//! `Debug` without it and no `Display`, and errors name the variable, the
//! file and its line, or the endpoint, never what they hold.
//!
//! The parsers of external data, [`parse_shared_file`] and
//! [`parse_credentials`], are functions of bytes that use nothing else. They
//! exist in every build, as the parsing of locations does, so that their fuzz
//! targets (`fuzz/src/s3.rs`, QR-8) link no TLS; everything else needs the
//! feature `remote`.

#[cfg(feature = "remote")]
mod access;
#[cfg(feature = "remote")]
mod chain;
mod credentials;
#[cfg(feature = "remote")]
mod endpoint;
#[cfg(feature = "remote")]
mod hash;
#[cfg(feature = "remote")]
mod outside;
mod profiles;
#[cfg(feature = "remote")]
mod sign;
mod time;

pub use self::credentials::{Credentials, MAX_ANSWER, parse_credentials};
pub use self::profiles::{
    MAX_SHARED_FILE, ParseError, Section, Sections, SharedFile, parse_shared_file,
};

#[cfg(feature = "remote")]
pub use self::access::{S3Access, S3Request};
#[cfg(feature = "remote")]
pub use self::chain::{
    ATTEMPT_PAUSE, CredentialChain, ENDPOINT_TIMEOUT, LAST_MINUTE, PROBE_TIMEOUT, RENEW_BEFORE,
    RETRY_AFTER,
};
#[cfg(feature = "remote")]
pub use self::endpoint::Region;
#[cfg(feature = "remote")]
pub use self::outside::{
    Clock, EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints, Files, Method, Outside,
    SystemFiles, Wait,
};

#[cfg(all(test, feature = "remote"))]
mod tests;
