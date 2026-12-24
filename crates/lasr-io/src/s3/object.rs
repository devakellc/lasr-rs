//! The objects of S3 as the I/O scheduler reads them: one attempt of a
//! request, signed where it is made, and what follows when S3 refuses it.
//!
//! Two refusals are answered within the attempt, by the same request signed
//! anew, each once: that of a request signed for another region than the
//! bucket's (IO-21, D98), and that of credentials
//! that expired on the way or were withdrawn, when their source gives others
//! (IO-19). An attempt sends three requests at most. Every other refusal is
//! its failure, which IO-9 retries or not by its status.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use super::access::{S3Access, S3Request};
use super::outside::Outside;
use super::refusal::{About, Refusal, parse_refusal};
use super::region::Region;
use crate::batch::Asked;
use crate::error::{Error, Failure};
use crate::http::{Answer, Refused, Reply, Stamp};
use crate::location::{Location, Url};
use crate::warning::{Warning, WarningKind};

/// S3 access for a run, shared by every object that is read, and the regions
/// that buckets reported.
#[derive(Debug)]
pub(crate) struct S3Store {
    access: S3Access,
    regions: Mutex<HashMap<String, Region>>,
    /// One for each bucket that is not in the region that is given.
    warnings: Mutex<Vec<Warning>>,
}

impl S3Store {
    /// Reads the region and the endpoint as [`S3Access::new`] does.
    pub(crate) fn new(outside: Outside) -> Result<Self, Error> {
        Ok(Self {
            access: S3Access::new(outside)?,
            regions: Mutex::default(),
            warnings: Mutex::default(),
        })
    }

    pub(crate) fn warnings(&self) -> Vec<Warning> {
        let mut warnings = self.access.warnings();
        let of_buckets = self.warnings.lock().unwrap_or_else(PoisonError::into_inner);
        warnings.extend(of_buckets.iter().cloned());
        warnings
    }

    /// The object `key` of `bucket`. Nothing is requested, no credentials
    /// are looked up.
    pub(crate) fn object(self: &Arc<Self>, bucket: &str, key: &str) -> Result<S3Object, Error> {
        Ok(S3Object {
            url: self.access.url(bucket, key)?,
            store: Arc::clone(self),
            bucket: bucket.to_string(),
            key: key.to_string(),
        })
    }

    /// The region that `bucket` reported, once it did.
    pub(crate) fn region(&self, bucket: &str) -> Option<Region> {
        self.regions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(bucket)
            .cloned()
    }

    /// Keeps the region that `bucket` reported. The first report of a bucket
    /// that contradicts the region that is given makes a warning.
    fn learn(&self, bucket: &str, region: Region) {
        let used = region.shown();
        let known = self
            .regions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(bucket.to_string(), region);
        if known.is_none()
            && let Some(given) = self.access.given_region()
        {
            self.warnings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Warning {
                    location: Location::S3 {
                        bucket: bucket.to_string(),
                        key: String::new(),
                    },
                    kind: WarningKind::S3RegionOfBucket {
                        given: given.shown(),
                        used,
                    },
                });
        }
    }
}

/// An object of a bucket.
#[derive(Debug)]
pub(crate) struct S3Object {
    store: Arc<S3Store>,
    bucket: String,
    key: String,
    url: Url,
}

impl S3Object {
    pub(crate) fn location(&self) -> Location {
        Location::S3 {
            bucket: self.bucket.clone(),
            key: self.key.clone(),
        }
    }
}

/// What follows a refusal.
enum Next {
    /// The same request, signed anew.
    Again,
    Answer(Answer),
    Fail(Failure, String),
}

impl S3Object {
    /// Where the object is requested as long as its bucket reported no
    /// region: its name in messages and in the cache of metadata.
    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    /// One attempt to read what is asked, a range or the whole object. `send`
    /// makes one request with the client, keeping its refusals and following
    /// no redirect.
    pub(crate) fn attempt(
        &self,
        asked: &Asked,
        mut send: impl FnMut(S3Request) -> Result<Reply, Error>,
    ) -> Result<Answer, Error> {
        let mut turns = Turns::default();
        loop {
            let reported = self.store.region(&self.bucket);
            let request =
                self.store
                    .access
                    .get(&self.bucket, &self.key, asked, reported.as_ref())?;
            let signed_by = request.credentials().cloned();
            let signed_for = request.region().to_string();
            // Messages name the object by its first host; a request sent to
            // the host of the region that its bucket reported says so.
            let elsewhere = (request.url().host() != self.url.host()).then(|| {
                let region = reported.as_ref().and_then(Region::shown);
                region.map_or_else(
                    || " (at the host of another region)".to_string(),
                    |_| format!(" (at {})", request.url().host()),
                )
            });
            let elsewhere = elsewhere.unwrap_or_default();
            let sent = send(request).map_err(|error| match error {
                Error::Request {
                    range,
                    failure,
                    cause,
                    ..
                } => self.failed(range, failure, cause + &elsewhere),
                other => other,
            })?;
            let refused = match sent {
                Reply::Answer(answer) => return Ok(answer),
                Reply::Refused(refused) => refused,
            };
            let said = parse_refusal(&refused.body);
            let next = self.after(
                &refused,
                &said,
                asked.range().as_ref(),
                &signed_for,
                signed_by.as_ref(),
                &mut turns,
            );
            match next {
                Next::Again => {}
                Next::Answer(answer) => return Ok(answer),
                Next::Fail(failure, cause) => {
                    return Err(self.failed(asked.range(), failure, cause + &elsewhere));
                }
            }
        }
    }

    fn failed(&self, range: Option<Range<u64>>, failure: Failure, cause: String) -> Error {
        Error::Request {
            url: Box::new(self.url.clone()),
            range,
            failure,
            cause,
        }
    }

    /// What follows a refusal of a request signed for the region
    /// `signed_for` with the credentials `signed_by`.
    fn after(
        &self,
        refused: &Refused,
        said: &Refusal,
        range: Option<&Range<u64>>,
        signed_for: &str,
        signed_by: Option<&Arc<super::Credentials>>,
        turns: &mut Turns,
    ) -> Next {
        // A range that starts at or after the end (IO-15). S3 gives the size
        // of the object in the body when it gives no Content-Range. Without
        // the size its code says the same, which the scheduler refuses when it
        // knows a length that the range starts within (`Object::learn`).
        if refused.status == 416
            && said.code == Some("InvalidRange")
            && let Some(range) = range
            && said.size.is_none_or(|size| range.start >= size)
        {
            return Next::Answer(Answer {
                bytes: Vec::new(),
                length: said.size,
                redirected: false,
                stamp: Stamp::default(),
            });
        }
        let mut answered = format!("S3 answered {}", refused.status_text());
        let empty = refused.body.trim_ascii().is_empty();
        if let Some(code) = said.code {
            answered.push_str(&format!(" ({code})"));
        } else if let Some(code) = &said.unknown
            && let Some(code) = code.shown(signed_by.map(|by| &**by))
        {
            answered.push_str(&format!(" ({code}, a code that lasr-rs does not know)"));
        } else if !empty {
            answered.push_str(" (for a reason that lasr-rs does not know)");
        }
        let fail = |failure, why: &str| Next::Fail(failure, format!("{answered}{why}"));
        // Where the user finds them, never what is there (IO-19).
        let from = || match self.store.access.chain().source() {
            Some(source) => format!(" (from {source})"),
            None => String::new(),
        };

        if matches!(refused.status, 301 | 302 | 303 | 307 | 308 | 400) {
            let reported = refused
                .bucket_region
                .as_deref()
                .and_then(Region::parse)
                .or_else(|| said.region.clone())
                .filter(|region| region.name() != signed_for);
            if let Some(region) = reported {
                // At another store the region is only what signs, and what the
                // user says of it holds.
                if self.store.access.given_region().is_some() && !self.store.access.is_aws() {
                    let name = region.shown().map_or_else(
                        || "another region".to_string(),
                        |name| format!("the region {name}"),
                    );
                    return fail(
                        Failure::Access,
                        &format!(
                            ": the bucket is in {name}, and AWS_REGION, AWS_DEFAULT_REGION or \
                             the AWS profile names another one"
                        ),
                    );
                }
                if turns.region {
                    return fail(
                        Failure::Access,
                        ": the bucket reports one region after the other",
                    );
                }
                turns.region = true;
                self.store.learn(&self.bucket, region);
                return Next::Again;
            }
        }
        match said.code {
            Some("ExpiredToken" | "InvalidToken" | "InvalidTokenId" | "TokenRefreshRequired") => {
                if !turns.credentials
                    && signed_by.is_some_and(|by| self.store.access.chain().refused(by))
                {
                    turns.credentials = true;
                    return Next::Again;
                }
                fail(
                    Failure::Access,
                    &format!(
                        ": the credentials{} have expired or were withdrawn, and their source \
                         gives no others: renew them and run again",
                        from()
                    ),
                )
            }
            Some("RequestTimeTooSkewed") => fail(
                Failure::Access,
                ": the clock of this machine is off by more than 15 minutes, so that S3 refuses \
                 its signatures: set it right and run again",
            ),
            Some("InvalidAccessKeyId" | "InvalidSecurity") => fail(
                Failure::Access,
                &format!(": the store does not know the credentials{}", from()),
            ),
            Some("SignatureDoesNotMatch") => fail(
                Failure::Access,
                &format!(
                    ": the secret key of the credentials{} is probably not that of their access \
                     key",
                    from()
                ),
            ),
            Some("AccountProblem" | "NotSignedUp" | "UserSuspended") => fail(
                Failure::Access,
                &format!(
                    ": the store does not serve the account of the credentials{}",
                    from()
                ),
            ),
            // Asked for again whatever the status (IO-9): a connection that S3
            // found idle, with 400, and an operation on the object that was
            // under way, with 409.
            Some("RequestTimeout" | "OperationAborted") => fail(Failure::TransientStatus, ""),
            // Not a missing unit of a data set (IO-17): nothing of it is there.
            Some("NoSuchBucket") => fail(
                Failure::Access,
                ": the store has no bucket of this name: correct the location, or the endpoint",
            ),
            _ if matches!(refused.status, 300..=399) => fail(
                Failure::Access,
                ": a redirect, which names no region and is not followed",
            ),
            _ => {
                // Without a known code the status says it: absent, refused,
                // trouble that passed too late, or else that the requests of
                // the run are not taken. A 403 with a body gives a reason
                // that is not known, which may be the credentials.
                let failure = match (said.about(), refused.failure()) {
                    // The end of the object was looked for above.
                    (None, failure) if refused.status == 416 => failure,
                    (Some(About::Access), _) | (None, Failure::Final) => Failure::Access,
                    (None, Failure::Refused) if refused.status == 403 && !empty => Failure::Access,
                    // The status and the code disagree: it is asked again, as
                    // for the status alone, and nothing is taken for missing.
                    (_, failure) if failure.is_transient() => failure,
                    (Some(About::Object), Failure::NotFound) => Failure::NotFound,
                    (Some(About::Object), _) => Failure::Refused,
                    (Some(About::Server), _) => Failure::Final,
                    (None, failure) => failure,
                };
                let unsigned = signed_by.is_none() && matches!(refused.status, 401 | 403);
                fail(
                    failure,
                    if unsigned {
                        ": the request was not signed"
                    } else {
                        ""
                    },
                )
            }
        }
    }
}

/// What an attempt has tried already.
#[derive(Default)]
struct Turns {
    region: bool,
    credentials: bool,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::super::refusal::CODES;
    use super::super::{
        EndpointAnswer, EndpointFailure, EndpointRequest, Endpoints, Files, Outside,
    };
    use super::*;
    use crate::env::Environment;

    /// No file, and a container endpoint that numbers the credentials it
    /// gives, which do not expire.
    #[derive(Default)]
    struct Outer {
        given: Mutex<usize>,
    }

    impl Files for Outer {
        fn read(&self, _: &Path, _: usize) -> std::io::Result<Vec<u8>> {
            Err(std::io::ErrorKind::NotFound.into())
        }
    }

    impl Endpoints for Outer {
        fn send(&self, _: &EndpointRequest<'_>) -> Result<EndpointAnswer, EndpointFailure> {
            let mut given = self.given.lock().unwrap();
            *given += 1;
            let body = format!(r#"{{"AccessKeyId":"ID{given}","SecretAccessKey":"s"}}"#);
            Ok(EndpointAnswer {
                status: 200,
                body: body.into_bytes(),
            })
        }
    }

    const KEYS: [(&str, &str); 2] = [("AWS_ACCESS_KEY_ID", "ENV"), ("AWS_SECRET_ACCESS_KEY", "s")];
    const CONTAINER: [(&str, &str); 1] = [("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/x")];

    /// A store on a clock that `clock` moves.
    fn store(env: &[(&str, &str)], clock: &Arc<Mutex<u64>>) -> Arc<S3Store> {
        let outer = Arc::new(Outer::default());
        let clock = Arc::clone(clock);
        let outside = Outside {
            env: Environment::from_pairs(env.iter().copied()),
            files: outer.clone(),
            endpoints: outer,
            clock: Arc::new(move || -> SystemTime {
                UNIX_EPOCH + Duration::from_secs(1_440_938_160 + *clock.lock().unwrap())
            }),
            wait: Arc::new(|_| {}),
        };
        Arc::new(S3Store::new(outside).unwrap())
    }

    fn refuse(status: u16, header: Option<&str>, body: &str) -> Reply {
        Reply::Refused(Refused {
            status,
            bucket_region: header.map(str::to_string),
            body: body.as_bytes().to_vec(),
        })
    }

    fn code(status: u16, code: &str) -> Reply {
        refuse(status, None, &format!("<Error><Code>{code}</Code></Error>"))
    }

    fn answer() -> Reply {
        Reply::Answer(Answer {
            bytes: b"x".to_vec(),
            length: Some(1),
            redirected: false,
            stamp: Stamp::default(),
        })
    }

    /// The host, the region signed for and the key ID of a request.
    type Sent = (String, String, String);

    /// The requests that an attempt sends, the replies being given in turn,
    /// and what it gives.
    fn attempt(store: &Arc<S3Store>, replies: Vec<Reply>) -> (Vec<Sent>, Result<Vec<u8>, String>) {
        let mut replies = replies.into_iter();
        let mut sent = Vec::new();
        let object = store.object("bucket", "a/b.laz").unwrap();
        let result = object.attempt(&Asked::Range(0..1), |request| {
            let id = request
                .credentials()
                .map(|by| by.access_key_id().to_string())
                .unwrap_or_default();
            sent.push((
                request.url().host().to_string(),
                request.region().to_string(),
                id,
            ));
            Ok(replies.next().expect("no more requests than replies"))
        });
        assert_eq!(replies.len(), 0, "every reply was asked for: {sent:?}");
        (
            sent,
            result
                .map(|answer| answer.bytes)
                .map_err(|error| format!("{:?} {error}", error.failure())),
        )
    }

    fn at(host: &str, region: &str, id: &str) -> Sent {
        (host.to_string(), region.to_string(), id.to_string())
    }

    /// The region that a bucket reports, in the header or in the body, signs
    /// the same request anew at the host of that region, and every later one
    /// of the bucket at once.
    #[test]
    fn the_region_a_bucket_reports_is_followed_and_kept() {
        let body = "<Error><Code>AuthorizationHeaderMalformed</Code>\
                    <Region>eu-west-3</Region></Error>";
        for refusal in [
            refuse(301, Some("eu-west-3"), ""),
            refuse(
                307,
                Some("eu-west-3"),
                "<Error><Code>TemporaryRedirect</Code></Error>",
            ),
            refuse(400, Some(" eu-west-3 "), ""),
            refuse(400, None, body),
        ] {
            let store = store(&KEYS, &Arc::default());
            let (sent, read) = attempt(&store, vec![refusal, answer()]);
            let global = at("bucket.s3.amazonaws.com", "us-east-1", "ENV");
            let regional = at("bucket.s3.eu-west-3.amazonaws.com", "eu-west-3", "ENV");
            assert_eq!(sent, [global, regional.clone()]);
            assert_eq!(read.unwrap(), b"x");
            assert_eq!(attempt(&store, vec![answer()]).0, [regional]);
            // Its name in messages and in the cache stays the same.
            let object = store.object("bucket", "a/b.laz").unwrap();
            assert_eq!(object.url().host(), "bucket.s3.amazonaws.com");
        }
    }

    /// The header goes before the body when the two name two regions.
    #[test]
    fn the_region_of_the_header_goes_first() {
        let store = store(&KEYS, &Arc::default());
        let body = "<Error><Region>us-west-2</Region></Error>";
        let (sent, read) = attempt(&store, vec![refuse(400, Some("eu-west-3"), body), answer()]);
        assert_eq!(sent[1].1, "eu-west-3");
        assert!(read.is_ok());
    }

    /// A 403 says who may read, not where the bucket is: a region in it is
    /// not followed (IO-21).
    #[test]
    fn a_403_names_no_region() {
        let store = store(&KEYS, &Arc::default());
        let body = "<Error><Code>AccessDenied</Code><Region>us-west-2</Region></Error>";
        let (sent, read) = attempt(&store, vec![refuse(403, Some("eu-west-3"), body)]);
        assert_eq!(sent.len(), 1);
        assert!(read.unwrap_err().contains("(AccessDenied)"));
        assert!(store.region("bucket").is_none());
    }

    /// A message names the object by its first host, and the host that
    /// refused or failed when it is another one.
    #[test]
    fn a_failure_at_the_host_of_another_region_names_it() {
        let moved = |region| refuse(301, Some(region), "");
        let denied = || code(403, "AccessDenied");
        let first = store(&KEYS, &Arc::default());
        let error = attempt(&first, vec![denied()]).1.unwrap_err();
        assert!(!error.contains("(at "), "{error}");
        let error = attempt(&first, vec![moved("eu-west-3"), denied()]).1;
        let error = error.unwrap_err();
        assert!(
            error.contains("bucket.s3.amazonaws.com/")
                && error.contains("(at bucket.s3.eu-west-3.amazonaws.com)"),
            "{error}"
        );
        // The same for a request that gets no answer.
        let object = first.object("bucket", "key").unwrap();
        let lost = object.attempt(&Asked::Whole { most: 1000 }, |request| {
            Err(Error::Request {
                url: Box::new(request.url().clone()),
                range: None,
                failure: Failure::Timeout,
                cause: "no answer".to_string(),
            })
        });
        let lost = lost.unwrap_err();
        assert_eq!(lost.failure(), Some(Failure::Timeout));
        let lost = lost.to_string();
        assert!(
            lost.contains("no answer (at bucket.s3.eu-west-3.amazonaws.com)"),
            "{lost}"
        );
        // A host made of a name that is not one of a region is not shown.
        let odd = store(&KEYS, &Arc::default());
        let error = attempt(&odd, vec![moved("AKIAQZXJ"), denied()]).1;
        let error = error.unwrap_err();
        assert!(
            error.contains("(at the host of another region)")
                && !error.to_lowercase().contains("qzxj"),
            "{error}"
        );
    }

    /// Without credentials too, and at another store, whose host stays.
    #[test]
    fn a_region_is_followed_wherever_none_is_given() {
        let store_of = |env: &[(&str, &str)]| store(env, &Arc::default());
        let unsigned = store_of(&[("AWS_NO_SIGN_REQUEST", "YES")]);
        let replies = || vec![refuse(301, Some("eu-west-3"), ""), answer()];
        let (sent, read) = attempt(&unsigned, replies());
        assert_eq!(sent[1].0, "bucket.s3.eu-west-3.amazonaws.com");
        assert!(read.is_ok());
        let custom = store_of(&[KEYS[0], KEYS[1], ("AWS_ENDPOINT_URL", "http://store:9000")]);
        let (sent, read) = attempt(&custom, replies());
        assert_eq!(
            sent,
            [
                at("store", "us-east-1", "ENV"),
                at("store", "eu-west-3", "ENV")
            ]
        );
        assert!(read.is_ok());
        let global = store_of(&[KEYS[0], KEYS[1], ("AWS_REGION", "aws-global")]);
        assert!(attempt(&global, replies()).1.is_ok());
    }

    #[test]
    fn a_region_that_leads_nowhere_is_an_error() {
        // Two regions in turn; the attempt ends, and does not go round.
        let first = || refuse(301, Some("eu-west-3"), "");
        let (sent, read) = attempt(
            &store(&KEYS, &Arc::default()),
            vec![first(), refuse(301, Some("us-west-2"), "")],
        );
        assert_eq!(sent.len(), 2);
        assert!(read.unwrap_err().contains("one region after the other"));
        // The region it was signed for, one that is none, or no region.
        for region in [Some("us-east-1"), Some("evil.example/"), None] {
            let store = store(&KEYS, &Arc::default());
            let (sent, read) = attempt(&store, vec![refuse(301, region, "")]);
            assert_eq!(sent.len(), 1);
            let error = read.unwrap_err();
            assert!(
                error.contains("a redirect, which names no region"),
                "{error}"
            );
        }
    }

    /// At S3 itself, the region that a bucket reports goes before the one that
    /// is given, for that bucket, with one warning that names both (D98).
    #[test]
    fn at_s3_the_region_of_the_bucket_goes_before_the_one_given() {
        let given = |region| {
            let env = [KEYS[0], KEYS[1], ("AWS_REGION", region)];
            store(&env, &Arc::default())
        };
        let west = given("eu-west-1");
        // Asked for there first; no warning as long as nothing contradicts.
        let first = at("bucket.s3.eu-west-1.amazonaws.com", "eu-west-1", "ENV");
        assert_eq!(
            attempt(&west, vec![answer()]).0,
            std::slice::from_ref(&first)
        );
        assert!(west.warnings().is_empty());
        let moved = || refuse(301, Some("us-west-2"), "");
        let (sent, read) = attempt(&west, vec![moved(), answer()]);
        let second = at("bucket.s3.us-west-2.amazonaws.com", "us-west-2", "ENV");
        assert_eq!(sent, [first, second.clone()]);
        assert!(read.is_ok());
        for _ in 0..3 {
            assert_eq!(
                attempt(&west, vec![answer()]).0,
                std::slice::from_ref(&second)
            );
        }
        let warnings = west.warnings();
        let [warning] = &warnings[..] else {
            panic!("{warnings:?}")
        };
        let text = warning.to_string();
        assert!(text.starts_with("s3://bucket/: "), "{text}");
        assert!(
            text.contains("the bucket is in the region us-west-2"),
            "{text}"
        );
        assert!(text.contains("gives the region eu-west-1"), "{text}");
        // Another bucket is asked for in the region that is given.
        let other = west.object("other", "key").unwrap();
        let read = other.attempt(&Asked::Whole { most: 1000 }, |request| {
            assert_eq!(request.region(), "eu-west-1");
            Ok(answer())
        });
        assert!(read.is_ok());
        // Many requests refused at once make one warning.
        let once = given("eu-west-1");
        for _ in 0..3 {
            once.learn("bucket", Region::parse("us-west-2").unwrap());
        }
        assert_eq!(once.warnings().len(), 1);
        // Names that are not those of regions of AWS are not shown.
        let odd = given("QZXJ");
        assert!(
            attempt(&odd, vec![refuse(301, Some("AKIAQZXJ"), ""), answer()])
                .1
                .is_ok()
        );
        let warnings = odd.warnings();
        assert_eq!(warnings.len(), 1);
        let shown = format!("{} {warnings:?}", warnings[0]);
        assert!(!shown.contains("QZXJ"), "{shown}");
    }

    /// At another store the region that is given holds, and a refusal for it
    /// is an error that names the store's.
    #[test]
    fn at_another_store_the_region_given_holds() {
        let env = [
            KEYS[0],
            KEYS[1],
            ("AWS_REGION", "eu-west-1"),
            ("AWS_ENDPOINT_URL", "http://store:9000"),
        ];
        let custom = store(&env, &Arc::default());
        let (sent, read) = attempt(&custom, vec![refuse(400, Some("us-west-2"), "")]);
        assert_eq!(sent, [at("store", "eu-west-1", "ENV")]);
        let error = read.unwrap_err();
        assert!(error.starts_with("Some(Access)"), "{error}");
        assert!(
            error.contains("the bucket is in the region us-west-2"),
            "{error}"
        );
        assert!(!error.contains("region eu-west-1"), "{error}");
        assert!(custom.warnings().is_empty());
        let (_, read) = attempt(&custom, vec![refuse(400, Some("AKIAQZXJ"), "")]);
        let error = read.unwrap_err();
        assert!(
            error.contains("in another region") && !error.contains("QZXJ"),
            "{error}"
        );
    }

    /// Credentials that S3 refuses are replaced once by those that their
    /// source gives, within the attempt, also when it gave them just now; not
    /// when it was asked for a refusal within 30 s, and not when there are no
    /// others.
    #[test]
    fn credentials_that_are_refused_are_replaced() {
        let host = "bucket.s3.amazonaws.com";
        for expired in [
            "ExpiredToken",
            "InvalidToken",
            "InvalidTokenId",
            "TokenRefreshRequired",
        ] {
            let clock = Arc::default();
            let container = store(&CONTAINER, &clock);
            assert_eq!(attempt(&container, vec![answer()]).0[0].2, "ID1");
            // Refused at once, the endpoint is asked once more.
            let (sent, read) = attempt(&container, vec![code(400, expired), answer()]);
            assert_eq!(
                sent,
                [at(host, "us-east-1", "ID1"), at(host, "us-east-1", "ID2")]
            );
            assert!(read.is_ok());
            // Refused again within 30 s, it is not.
            *clock.lock().unwrap() = 29;
            let (sent, read) = attempt(&container, vec![code(400, expired)]);
            assert_eq!(sent, [at(host, "us-east-1", "ID2")]);
            let error = read.unwrap_err();
            assert!(error.contains("their source gives no others"), "{error}");
            assert!(error.contains(expired), "{error}");
            // Another object is asked for with them all the same.
            assert_eq!(attempt(&container, vec![answer()]).0[0].2, "ID2");
            *clock.lock().unwrap() = 30;
            assert_eq!(attempt(&container, vec![answer()]).0[0].2, "ID3");
            // Refused twice in one attempt: once is enough.
            *clock.lock().unwrap() = 60;
            let (sent, read) = attempt(&container, vec![code(400, expired), code(400, expired)]);
            assert_eq!(sent.len(), 2);
            assert!(read.is_err());
            // Keys of the environment stay what they are.
            let fixed = store(&KEYS, &Arc::default());
            let (sent, read) = attempt(&fixed, vec![code(400, expired)]);
            assert_eq!(sent.len(), 1);
            assert!(read.unwrap_err().starts_with("Some(Access)"));
        }
    }

    /// However slow the requests are, so that the endpoint may be asked again
    /// each time, an attempt replaces the credentials once.
    #[test]
    fn credentials_are_replaced_once_in_an_attempt() {
        let clock = Arc::default();
        let container = store(&CONTAINER, &clock);
        let object = container.object("bucket", "key").unwrap();
        let mut sent = 0;
        let read = object.attempt(&Asked::Whole { most: 1000 }, |_| {
            sent += 1;
            assert!(sent < 5, "an attempt without end");
            *clock.lock().unwrap() += 60;
            Ok(code(400, "ExpiredToken"))
        });
        assert_eq!(read.unwrap_err().failure(), Some(Failure::Access));
        assert_eq!(sent, 2);
    }

    /// A region and new credentials in one attempt: three requests, no more.
    #[test]
    fn an_attempt_sends_three_requests_at_most() {
        let clock = Arc::default();
        let container = store(&CONTAINER, &clock);
        assert!(attempt(&container, vec![answer()]).1.is_ok());
        *clock.lock().unwrap() = 60;
        let region = || refuse(301, Some("eu-west-3"), "");
        let (sent, read) = attempt(
            &container,
            vec![region(), code(400, "ExpiredToken"), answer()],
        );
        assert_eq!(
            sent.iter()
                .map(|(_, region, id)| (&**region, &**id))
                .collect::<Vec<_>>(),
            [
                ("us-east-1", "ID1"),
                ("eu-west-3", "ID1"),
                ("eu-west-3", "ID2")
            ]
        );
        assert!(read.is_ok());
    }

    /// The kind of each failure, as IO-9 and IO-17 need it, and its words.
    #[test]
    fn refusals_are_named() {
        let signed = store(&KEYS, &Arc::default());
        for (reply, failure, words) in [
            (
                code(403, "AccessDenied"),
                "Refused",
                "403 Forbidden (AccessDenied)",
            ),
            (
                code(403, "SignatureDoesNotMatch"),
                "Access",
                "(SignatureDoesNotMatch): the secret key of the credentials (from the environment)",
            ),
            (
                code(403, "RequestTimeTooSkewed"),
                "Access",
                "the clock of this machine is off by more than 15 minutes",
            ),
            (
                code(404, "NoSuchKey"),
                "NotFound",
                "404 Not Found (NoSuchKey)",
            ),
            (code(404, "NoSuchBucket"), "Access", "(NoSuchBucket)"),
            (
                refuse(404, None, ""),
                "NotFound",
                "S3 answered 404 Not Found",
            ),
            (code(503, "SlowDown"), "Throttled", "(SlowDown)"),
            (
                code(500, "InternalError"),
                "TransientStatus",
                "(InternalError)",
            ),
            (
                code(400, "RequestTimeout"),
                "TransientStatus",
                "(RequestTimeout)",
            ),
            (code(400, "QZXJ"), "Access", "S3 answered 400 Bad Request"),
        ] {
            let (_, read) = attempt(&signed, vec![reply]);
            let error = read.unwrap_err();
            assert!(error.starts_with(&format!("Some({failure})")), "{error}");
            assert!(error.contains(words), "{error}");
            assert!(
                !error.contains("QZXJ") && !error.contains("not signed"),
                "{error}"
            );
        }
        let unsigned = store(&[("AWS_NO_SIGN_REQUEST", "YES")], &Arc::default());
        let (_, read) = attempt(&unsigned, vec![code(403, "AccessDenied")]);
        assert!(read.unwrap_err().contains("the request was not signed"));
    }

    /// What each code is about, written out here as the table of the
    /// specification does: whether it ends the run, and of which kind the
    /// failure is, which says whether it is asked for again. Without a known
    /// code the status says it, and whether a 403 has a body (IO-17, D145,
    /// D149).
    #[test]
    fn what_a_refusal_is_about_is_marked() {
        let of_the_object = [
            "AccessDenied",
            "InvalidObjectState",
            "InvalidURI",
            "KeyTooLongError",
            "NoSuchKey",
            "NoSuchVersion",
        ];
        let of_the_server = [
            "InternalError",
            "InvalidRange",
            "OperationAborted",
            "RequestTimeout",
            "ServiceUnavailable",
            "SlowDown",
        ];
        let of_the_access = [
            "AccountProblem",
            "AllAccessDisabled",
            "AuthorizationHeaderMalformed",
            "ExpiredToken",
            "InvalidAccessKeyId",
            "InvalidArgument",
            "InvalidBucketName",
            "InvalidPayer",
            "InvalidRequest",
            "InvalidSecurity",
            "InvalidToken",
            "InvalidTokenId",
            "MethodNotAllowed",
            "MissingSecurityHeader",
            "NoSuchBucket",
            "NotImplemented",
            "NotSignedUp",
            "PermanentRedirect",
            "RequestTimeTooSkewed",
            "SignatureDoesNotMatch",
            "TemporaryRedirect",
            "TokenRefreshRequired",
            "UserSuspended",
        ];
        // The table itself, whose entry decides nothing for a code that has
        // words of its own.
        let table = |about: About| {
            let listed = CODES.iter().filter(move |(_, listed)| *listed == about);
            listed.map(|(code, _)| *code).collect::<Vec<_>>()
        };
        assert_eq!(table(About::Object), of_the_object);
        assert_eq!(table(About::Server), of_the_server);
        assert_eq!(table(About::Access), of_the_access);

        // The kind, once it is checked that it says what the error says.
        let failure = |env: &[(&str, &str)], reply| {
            let store = store(env, &Arc::default());
            let object = store.object("bucket", "key").unwrap();
            let mut replies = vec![reply];
            let read = object.attempt(&Asked::Range(0..1), |_| Ok(replies.pop().unwrap()));
            let error = read.unwrap_err();
            let failure = error.failure().unwrap();
            let unit = matches!(failure, Failure::NotFound | Failure::Refused);
            assert_eq!(error.concerns_run(), !unit, "{error}");
            failure
        };
        let unsigned = [("AWS_NO_SIGN_REQUEST", "YES")];
        for env in [&KEYS[..], &unsigned] {
            for status in [400, 403, 404, 500, 503] {
                // What the status alone says, when it says to ask again.
                let again = match status {
                    500 => Some(Failure::TransientStatus),
                    503 => Some(Failure::Throttled),
                    _ => None,
                };
                for name in of_the_object {
                    let absent = if status == 404 {
                        Failure::NotFound
                    } else {
                        Failure::Refused
                    };
                    let expected = again.unwrap_or(absent);
                    let given = failure(env, code(status, name));
                    assert_eq!(given, expected, "{status} {name}");
                }
                for name in of_the_server {
                    let expected = match name {
                        "OperationAborted" | "RequestTimeout" => Failure::TransientStatus,
                        _ => again.unwrap_or(Failure::Final),
                    };
                    let given = failure(env, code(status, name));
                    assert_eq!(given, expected, "{status} {name}");
                }
                for name in of_the_access {
                    let given = failure(env, code(status, name));
                    assert_eq!(given, Failure::Access, "{status} {name}");
                }
            }
        }
        for (status, empty, unknown) in [
            (301, Failure::Access, Failure::Access),
            (400, Failure::Access, Failure::Access),
            (401, Failure::Access, Failure::Access),
            (403, Failure::Refused, Failure::Access),
            (404, Failure::NotFound, Failure::NotFound),
            (405, Failure::Access, Failure::Access),
            (407, Failure::Access, Failure::Access),
            (408, Failure::TransientStatus, Failure::TransientStatus),
            (409, Failure::Access, Failure::Access),
            (410, Failure::NotFound, Failure::NotFound),
            (416, Failure::Final, Failure::Final),
            (429, Failure::Throttled, Failure::Throttled),
            (500, Failure::TransientStatus, Failure::TransientStatus),
            (501, Failure::Access, Failure::Access),
            (502, Failure::TransientStatus, Failure::TransientStatus),
            (503, Failure::Throttled, Failure::Throttled),
            (504, Failure::TransientStatus, Failure::TransientStatus),
            (505, Failure::Access, Failure::Access),
        ] {
            for body in ["", " \r\n"] {
                let given = failure(&KEYS, refuse(status, None, body));
                assert_eq!(given, empty, "{status}");
            }
            for body in [
                "<Error><Code>SecurityTokenExpired</Code></Error>",
                r#"{"code":"InvalidAccessKeyId"}"#,
                "<html><body>Forbidden</body></html>",
            ] {
                let given = failure(&KEYS, refuse(status, None, body));
                assert_eq!(given, unknown, "{status}");
            }
        }
    }

    /// A code that is not known is shown, unless it is a piece of what signed
    /// the request, or what the server sent has not the form of a code.
    #[test]
    fn an_unknown_code_is_shown_but_no_secret() {
        let env = [
            ("AWS_ACCESS_KEY_ID", "Identifier"),
            ("AWS_SECRET_ACCESS_KEY", "Secret/Key"),
            ("AWS_SESSION_TOKEN", "Some.Token.Text"),
        ];
        let said = |env: &[(&str, &str)], reply| {
            attempt(&store(env, &Arc::default()), vec![reply])
                .1
                .unwrap_err()
        };
        let shown = said(&env, code(403, "SecurityTokenExpired"));
        assert!(
            shown.contains("(SecurityTokenExpired, a code that lasr-rs does not know)"),
            "{shown}"
        );
        for secret in [
            "Identifier",
            "MyIdentifierIsKnown",
            "Secret",
            "Token.Text",
            "Some.Token.Text",
            "QZXJQZXJ",
            "Line\nbreak",
        ] {
            let shown = said(&env, code(403, secret));
            assert!(
                shown.contains("(for a reason that lasr-rs does not know)")
                    && !shown.contains(secret),
                "{shown}"
            );
        }
        let empty = said(&env, refuse(403, None, ""));
        assert!(!empty.contains("does not know"), "{empty}");
    }

    /// S3 gives the size of an object in the body of a 416: a range that
    /// starts at or after the end gives no bytes (IO-15).
    #[test]
    fn a_range_past_the_end_gives_no_bytes() {
        let body = |size| {
            format!(
                "<Error><Code>InvalidRange</Code><ActualObjectSize>{size}</ActualObjectSize></Error>"
            )
        };
        let signed = store(&KEYS, &Arc::default());
        let object = signed.object("bucket", "key").unwrap();
        for (range, size, expected) in [
            (100..200, 100, true),
            (99..200, 100, false),
            (0..5, 0, true),
        ] {
            let read = object.attempt(&Asked::Range(range), |_| Ok(refuse(416, None, &body(size))));
            // Within the size, the range is there: the error is of the run.
            if let Err(error) = &read {
                assert_eq!(error.failure(), Some(Failure::Final), "{error}");
                assert!(error.concerns_run(), "{error}");
            }
            assert_eq!(
                read.ok().map(|a| (a.bytes, a.length)),
                expected.then(|| (Vec::new(), Some(size)))
            );
        }
    }

    /// Without the size, the code alone says it; a 416 without it does not.
    #[test]
    fn a_range_past_the_end_without_the_size() {
        let signed = store(&KEYS, &Arc::default());
        let object = signed.object("bucket", "key").unwrap();
        let read = object.attempt(&Asked::Range(5..9), |_| Ok(code(416, "InvalidRange")));
        let read = read.unwrap();
        assert!(read.bytes.is_empty() && read.length.is_none());
        let read = object.attempt(&Asked::Range(5..9), |_| Ok(refuse(416, None, "")));
        assert_eq!(read.unwrap_err().failure(), Some(Failure::Final));
    }

    /// What `Debug` gives of a refusal, whose body may hold a session token.
    #[test]
    fn debug_shows_nothing_of_a_refusal() {
        let reply = refuse(403, Some("QZXJ"), "<Error><Token>QZXJ</Token></Error>");
        let shown = format!("{reply:?}");
        assert!(shown.contains("403") && !shown.contains("QZXJ"), "{shown}");
    }
}
