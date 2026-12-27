//! Reads from a real S3 server, whichever plays the store: what the test
//! server of the other tests cannot say, that a server which is not ours
//! accepts the signatures of `lasrust-io` and refuses wrong ones.
//!
//! The server, its keys and its bucket are given in variables of this test
//! alone, so that it never uses the AWS setup of who runs it. Without them it
//! is skipped, and says so. The job `s3` of `.github/workflows/nightly.yml`
//! starts one, a fork of MinIO (D97), puts the files of a directory in a bucket with the AWS
//! command line, and runs this test:
//!
//! | Variable | What it gives |
//! |---|---|
//! | `LASRUST_S3_STORE` | host and port of the server, which serves plain HTTP and names buckets in the path and before that host |
//! | `LASRUST_S3_STORE_REGION` | its region, one that is not `us-east-1` |
//! | `LASRUST_S3_STORE_KEY`, `LASRUST_S3_STORE_SECRET` | the keys |
//! | `LASRUST_S3_STORE_TEMP_KEY`, `LASRUST_S3_STORE_TEMP_SECRET`, `LASRUST_S3_STORE_TEMP_TOKEN` | temporary credentials, with their session token |
//! | `LASRUST_S3_STORE_BUCKET` | the bucket |
//! | `LASRUST_S3_STORE_FILES` | the directory whose files are its objects |

#![cfg(feature = "remote")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use lasrust_io::s3::Outside;
use lasrust_io::{
    Batch, BatchRead, ByteSource, ByteSources, Environment, Error, Failure, HttpSettings, Location,
    ReadKind,
};

struct Store {
    host: String,
    region: String,
    key: String,
    secret: String,
    /// Temporary credentials: key, secret and session token.
    temporary: [String; 3],
    bucket: String,
    files: PathBuf,
}

/// The store that the environment gives, `None` without one. Some of the
/// variables without the others is a mistake, not a reason to skip.
fn store() -> Option<Store> {
    let host = std::env::var("LASRUST_S3_STORE").ok()?;
    let given = |name: &str| {
        let name = format!("LASRUST_S3_STORE_{name}");
        std::env::var(&name).unwrap_or_else(|_| panic!("LASRUST_S3_STORE is set and {name} is not"))
    };
    Some(Store {
        host,
        region: given("REGION"),
        key: given("KEY"),
        secret: given("SECRET"),
        temporary: [given("TEMP_KEY"), given("TEMP_SECRET"), given("TEMP_TOKEN")],
        bucket: given("BUCKET"),
        files: PathBuf::from(given("FILES")),
    })
}

impl Store {
    /// Byte sources with the keys and `env`, on a clock that is `ahead`. The
    /// environment is these variables alone: no home directory, no file.
    fn sources(&self, env: &[(&str, &str)], ahead: Duration) -> ByteSources {
        let keys = [
            ("AWS_ACCESS_KEY_ID", self.key.as_str()),
            ("AWS_SECRET_ACCESS_KEY", self.secret.as_str()),
        ];
        let env = Environment::from_pairs(keys.into_iter().chain(env.iter().copied()));
        let mut outside = Outside::system(env);
        outside.clock = Arc::new(move || SystemTime::now() + ahead);
        ByteSources::with_outside(HttpSettings::default(), outside)
    }

    fn open(&self, sources: &ByteSources, key: &str) -> Arc<dyn ByteSource> {
        let location = format!("s3://{}/{key}", self.bucket);
        sources.open(&Location::parse(&location).unwrap()).unwrap()
    }

    /// The keys of the objects with their bytes, in order.
    fn objects(&self) -> Vec<(String, Vec<u8>)> {
        let mut found = Vec::new();
        let mut dirs = vec![self.files.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    found.push((self.key_of(&path), std::fs::read(&path).unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    fn key_of(&self, path: &Path) -> String {
        let parts = path.strip_prefix(&self.files).unwrap().iter();
        let parts: Vec<_> = parts.map(|part| part.to_str().unwrap()).collect();
        parts.join("/")
    }
}

/// `env` and what is added to it: a name given twice keeps its last value.
fn and<'a>(env: &[(&'a str, &'a str)], more: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    [env, more].concat()
}

/// Reads an object in every way a reader does, and compares.
fn check(source: &Arc<dyn ByteSource>, data: &[u8]) {
    let name = source.location();
    let length = data.len() as u64;
    // A first range that runs past the end of most of them.
    let first = source
        .read(0..70_000)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(first, &data[..data.len().min(70_000)], "{name}");
    assert_eq!(source.length(), Some(length), "{name}");
    assert_eq!(source.read_all(1 << 30).unwrap(), data, "{name}");
    assert_eq!(
        source.read_metadata(0..10.min(length)).unwrap(),
        &data[..data.len().min(10)]
    );
    // Ranges near each other and far apart, merged and not.
    let ranges: Vec<_> = (0..8)
        .map(|i| i * length / 8..(i * length / 8 + 100).min(length))
        .collect();
    let reads = ranges
        .iter()
        .map(|range| BatchRead::range(Arc::clone(source), range.clone(), ReadKind::Points));
    for (index, read) in Batch::new(reads.collect::<Vec<_>>()) {
        let range = ranges[index].start as usize..ranges[index].end as usize;
        assert_eq!(read.unwrap(), &data[range], "{name}");
    }
}

#[test]
fn a_real_store_is_read() {
    let Some(store) = store() else {
        println!(
            "skipped: no S3 server to read from; LASRUST_S3_STORE and the variables named in \
             tests/s3_store.rs give one"
        );
        return;
    };
    let objects = store.objects();
    assert!(!objects.is_empty());
    let url = format!("http://{}", store.host);
    let none = Duration::ZERO;
    // Both ways to name a bucket (D53), the region given and learned from
    // what the server answers (IO-21).
    let path: &[(&str, &str)] = &[("AWS_ENDPOINT_URL", &url)];
    let host: &[(&str, &str)] = &[("AWS_S3_ENDPOINT", &store.host), ("AWS_HTTPS", "NO")];
    let region = ("AWS_REGION", store.region.as_str());
    for (way, endpoint) in [("path", path), ("host", host)] {
        for given in [&[region][..], &[]] {
            let sources = store.sources(&[endpoint, given].concat(), none);
            for (key, data) in &objects {
                let source = store.open(&sources, key);
                check(&source, data);
                // A range of an object whose length is not known yet, past
                // its end.
                let length = data.len() as u64;
                let fresh = store.open(&sources, key);
                let past = fresh.read(length..length + 10);
                assert!(past.unwrap_or_else(|e| panic!("{key}: {e}")).is_empty());
            }
            let counts = sources.counts();
            let hosts: Vec<_> = counts.hosts.keys().cloned().collect();
            assert_eq!(hosts.len(), 1);
            assert_eq!(
                hosts[0].starts_with(&store.bucket),
                way == "host",
                "{hosts:?}"
            );
            println!(
                "read {} objects, bucket in the {way}, region {}: {} requests, {} retries, {} \
                 connections",
                objects.len(),
                if given.is_empty() { "learned" } else { "given" },
                counts.total.points.requests + counts.total.metadata.requests,
                counts.total.points.retries,
                counts.total.connections,
            );
        }
    }

    // With a session token, which is signed too.
    let base = [path, &[region]].concat();
    let [temp_key, temp_secret, temp_token] = &store.temporary;
    let temporary = [
        ("AWS_ACCESS_KEY_ID", temp_key.as_str()),
        ("AWS_SECRET_ACCESS_KEY", temp_secret.as_str()),
        ("AWS_SESSION_TOKEN", temp_token.as_str()),
    ];
    let sources = store.sources(&and(&base, &temporary), none);
    for (key, data) in &objects {
        check(&store.open(&sources, key), data);
    }
    println!("read {} objects with a session token", objects.len());

    // What a server that checks signatures refuses, and the kind of each.
    let key = &objects[0].0;
    let fails = |sources: ByteSources, key: &str| -> Error {
        store.open(&sources, key).read(0..1).unwrap_err()
    };
    let missing = fails(store.sources(&and(&base, &[]), none), "no/such/key");
    assert!(missing.is_not_found(), "{missing}");
    let nowhere = Location::parse("s3://no-such-bucket-here/key").unwrap();
    let nowhere = store.sources(&base, none).open(&nowhere).unwrap();
    let nowhere = nowhere.read(0..1).unwrap_err();
    assert!(nowhere.to_string().contains("NoSuchBucket"), "{nowhere}");
    assert!(nowhere.concerns_run(), "{nowhere}");
    assert!(!missing.concerns_run(), "{missing}");
    // At a store that is not AWS, the region that is given holds (D98): the
    // error names the one that the server reports.
    let elsewhere = format!("the bucket is in the region {}", store.region);
    for (what, sources, words) in [
        (
            "another region than the store's",
            store.sources(&and(&base, &[("AWS_REGION", "us-west-2")]), none),
            elsewhere.as_str(),
        ),
        (
            "a session token that is not one",
            store.sources(
                &and(
                    &base,
                    &[temporary[0], temporary[1], ("AWS_SESSION_TOKEN", "x")],
                ),
                none,
            ),
            "(from the environment) have expired or were withdrawn",
        ),
        (
            "a wrong secret",
            store.sources(&and(&base, &[("AWS_SECRET_ACCESS_KEY", "wrong")]), none),
            "SignatureDoesNotMatch",
        ),
        (
            "an unknown key",
            store.sources(&and(&base, &[("AWS_ACCESS_KEY_ID", "UNKNOWN")]), none),
            "InvalidAccessKeyId",
        ),
        (
            "no signature",
            store.sources(&and(&base, &[("AWS_NO_SIGN_REQUEST", "YES")]), none),
            "the request was not signed",
        ),
        (
            "a clock an hour ahead",
            store.sources(&and(&base, &[]), Duration::from_secs(3600)),
            "the clock of this machine is off",
        ),
    ] {
        let error = fails(sources, key);
        // Without a signature the store answers AccessDenied, as for a key that
        // is not there: that is of the object (IO-17).
        let run = what != "no signature";
        let failure = if run {
            Failure::Access
        } else {
            Failure::Refused
        };
        assert_eq!(error.failure(), Some(failure), "{what}: {error}");
        assert_eq!(error.concerns_run(), run, "{what}: {error}");
        let message = error.to_string();
        assert!(message.contains(words), "{what}: {message}");
        for secret in [&store.secret, &store.key, temp_key, temp_secret, temp_token] {
            assert!(!message.contains(secret.as_str()), "{what}");
        }
        println!("refused as it should be, {what}");
    }
}
