//! Regions, endpoints and the addresses of buckets (IO-21), and the parts of
//! a request that depend on them. That what is signed is what the client
//! sends is tested in the crate, `src/s3/tests.rs`.

use lasr_io::Error;
use lasr_io::s3::{Region, S3Access};

use super::{Fakes, lock};

const KEYS: [(&str, &str); 3] = [
    ("AWS_ACCESS_KEY_ID", "AKID"),
    ("AWS_SECRET_ACCESS_KEY", "s"),
    ("HOME", "/home/user"),
];

fn access(env: &[(&str, &str)]) -> Result<S3Access, Error> {
    S3Access::new(Fakes::new().outside(&[&KEYS, env].concat()))
}

/// The URL and the region of the signature of `s3://bucket/dir/a b.laz`.
fn requested(env: &[(&str, &str)], bucket: &str, reported: Option<&str>) -> (String, String) {
    let reported = reported.map(|region| Region::parse(region).unwrap());
    let request = access(env)
        .unwrap()
        .get(bucket, "dir/a b.laz", None, reported.as_ref())
        .unwrap();
    let (_, authorization) = request
        .headers()
        .iter()
        .find(|(name, _)| name == "authorization")
        .unwrap();
    // Credential=AKID/date/region/s3/aws4_request
    let region = authorization.split('/').nth(2).unwrap();
    assert!(authorization.contains(&format!("{region}/s3/aws4_request")));
    (request.url().to_string(), region.to_string())
}

fn url(env: &[(&str, &str)], bucket: &str) -> String {
    requested(env, bucket, None).0
}

#[test]
fn the_region_comes_from_the_environment_the_profile_or_the_bucket() {
    let of = |env: &[(&str, &str)], reported| requested(env, "bucket", reported);
    let expect = |url: &str, region: &str| (format!("https://{url}/dir/a%20b.laz"), region.into());
    const REGION: (&str, &str) = ("AWS_REGION", "eu-west-1");
    const DEFAULT: (&str, &str) = ("AWS_DEFAULT_REGION", "eu-north-1");
    assert_eq!(
        of(&[REGION, DEFAULT], Some("us-west-2")),
        expect("bucket.s3.eu-west-1.amazonaws.com", "eu-west-1")
    );
    assert_eq!(
        of(&[("AWS_REGION", ""), DEFAULT], None),
        expect("bucket.s3.eu-north-1.amazonaws.com", "eu-north-1")
    );
    // No region: S3's endpoint without one, whose answer reports the
    // bucket's.
    assert_eq!(
        of(&[], None),
        expect("bucket.s3.amazonaws.com", "us-east-1")
    );
    assert_eq!(
        of(&[], Some("us-west-2")),
        expect("bucket.s3.us-west-2.amazonaws.com", "us-west-2")
    );
    assert_eq!(
        of(&[("AWS_REGION", "aws-global")], None),
        expect("bucket.s3.amazonaws.com", "us-east-1")
    );
    assert_eq!(
        of(&[("AWS_REGION", "cn-north-1")], None),
        expect("bucket.s3.cn-north-1.amazonaws.com.cn", "cn-north-1")
    );

    let fakes = Fakes::new();
    fakes.file("/home/user/.aws/config", "[default]\nregion = ap-south-1\n");
    let region = |env: &[(&str, &str)]| {
        let access = S3Access::new(fakes.outside(&[&KEYS, env].concat())).unwrap();
        access.region().map(|region| region.name().to_string())
    };
    assert_eq!(region(&[]).as_deref(), Some("ap-south-1"));
    assert_eq!(region(&[DEFAULT]).as_deref(), Some("eu-north-1"));
}

/// A region is part of the host a signed request goes to: nothing that
/// could make it another host is taken, from a user or from a server.
#[test]
fn a_region_has_the_characters_of_one() {
    for text in ["us-east-1", "RegionOne", "auto", " eu-west-1 "] {
        assert_eq!(Region::parse(text).unwrap().name(), text.trim());
    }
    let long = "a".repeat(64);
    for text in [
        "",
        "evil.example/",
        "a.b",
        "a:1",
        "a@b",
        "a b",
        "a\r\nb",
        "\u{e9}",
        &long,
    ] {
        assert_eq!(Region::parse(text), None, "{text:?}");
    }
    let error = access(&[("AWS_REGION", "evil.example/#")]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "cannot set up S3 access: AWS_REGION: it is not a region"
    );
}

/// The plan's test of the defaults: `AWS_HTTPS` and `AWS_VIRTUAL_HOSTING`
/// are both true when they are not set, as in GDAL.
#[test]
fn aws_s3_endpoint_with_the_defaults_of_gdal() {
    let of = |env: &[(&str, &str)]| {
        url(
            &[&[("AWS_S3_ENDPOINT", "store.example:9000")], env].concat(),
            "bucket",
        )
    };
    const HTTP: (&str, &str) = ("AWS_HTTPS", "NO");
    const PATH: (&str, &str) = ("AWS_VIRTUAL_HOSTING", "FALSE");
    assert_eq!(of(&[]), "https://bucket.store.example:9000/dir/a%20b.laz");
    assert_eq!(
        of(&[("AWS_HTTPS", ""), ("AWS_VIRTUAL_HOSTING", "")]),
        of(&[])
    );
    assert_eq!(
        of(&[("AWS_HTTPS", "YES"), ("AWS_VIRTUAL_HOSTING", "TRUE")]),
        of(&[])
    );
    assert_eq!(
        of(&[HTTP]),
        "http://bucket.store.example:9000/dir/a%20b.laz"
    );
    assert_eq!(
        of(&[PATH]),
        "https://store.example:9000/bucket/dir/a%20b.laz"
    );
    // The setup of the GDAL documentation for MinIO.
    assert_eq!(
        of(&[HTTP, PATH]),
        "http://store.example:9000/bucket/dir/a%20b.laz"
    );
}

#[test]
fn how_buckets_are_addressed() {
    let path = "dir/a%20b.laz";
    const S3: &str = "AWS_ENDPOINT_URL_S3";
    const ANY: &str = "AWS_ENDPOINT_URL";
    const GDAL: &str = "AWS_S3_ENDPOINT";
    const HOSTING: &str = "AWS_VIRTUAL_HOSTING";
    type Env = &'static [(&'static str, &'static str)];
    let cases: [(Env, &str, &str); 19] = [
        (&[], "bucket", "https://bucket.s3.amazonaws.com"),
        (&[], "a.bucket", "https://s3.amazonaws.com/a.bucket"),
        (
            &[(HOSTING, "NO")],
            "bucket",
            "https://s3.amazonaws.com/bucket",
        ),
        // The endpoints of AWS's variables name the bucket in the path.
        (&[(S3, "http://h:9000")], "bucket", "http://h:9000/bucket"),
        (&[(ANY, "https://h/")], "bucket", "https://h/bucket"),
        (
            &[(S3, "http://s"), (ANY, "http://a")],
            "bucket",
            "http://s/bucket",
        ),
        (
            &[(ANY, "http://a"), (GDAL, "g")],
            "bucket",
            "http://a/bucket",
        ),
        (
            &[(ANY, "http://h"), (HOSTING, "YES")],
            "bucket",
            "http://bucket.h",
        ),
        (&[(ANY, "https://h/x/y/")], "bucket", "https://h/x/y/bucket"),
        (
            &[(ANY, "https://h/x"), (HOSTING, "YES")],
            "bucket",
            "https://bucket.h/x",
        ),
        (
            &[
                (ANY, "http://a"),
                ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true"),
            ],
            "bucket",
            "https://bucket.s3.amazonaws.com",
        ),
        // GDAL 3.11 takes a URL, whose scheme goes before AWS_HTTPS.
        (&[(GDAL, "http://h")], "bucket", "http://bucket.h"),
        (
            &[(GDAL, "https://h"), ("AWS_HTTPS", "NO")],
            "bucket",
            "https://bucket.h",
        ),
        (
            &[(GDAL, "s3.amazonaws.com")],
            "bucket",
            "https://bucket.s3.amazonaws.com",
        ),
        (&[(GDAL, "h")], "a.bucket", "https://h/a.bucket"),
        // No bucket goes before an address.
        (
            &[(GDAL, "127.0.0.1:9000")],
            "bucket",
            "https://127.0.0.1:9000/bucket",
        ),
        (
            &[(GDAL, "[::1]:9000")],
            "bucket",
            "https://[::1]:9000/bucket",
        ),
        (&[(ANY, "https://H:443")], "bucket", "https://h:443/bucket"),
        (&[(ANY, "http://h:80")], "bucket", "http://h:80/bucket"),
    ];
    for (env, bucket, expected) in cases {
        assert_eq!(url(env, bucket), format!("{expected}/{path}"), "{env:?}");
    }
}

#[test]
fn an_endpoint_that_cannot_be_used_is_an_error_without_its_value() {
    for (variable, value) in [
        ("AWS_ENDPOINT_URL_S3", "SECRET:9000"),
        ("AWS_ENDPOINT_URL", "ftp://SECRET"),
        ("AWS_ENDPOINT_URL", "http://user:SECRET@h"),
        ("AWS_ENDPOINT_URL", "http://h?SECRET"),
        ("AWS_ENDPOINT_URL", "http://h/SECRET%20"),
        ("AWS_ENDPOINT_URL", "http://"),
        ("AWS_S3_ENDPOINT", "h:SECRET"),
        ("AWS_S3_ENDPOINT", "h SECRET"),
        ("AWS_S3_ENDPOINT", "h\r\nSECRET: 1"),
        ("AWS_VIRTUAL_HOSTING", "SECRET"),
        ("AWS_REQUEST_PAYER", "SECRET"),
    ] {
        let message = access(&[(variable, value)]).unwrap_err().to_string();
        assert!(message.contains(variable), "{message}");
        assert!(!message.contains("SECRET"), "{message}");
    }
    let message = access(&[("AWS_S3_ENDPOINT", "h"), ("AWS_HTTPS", "maybe")])
        .unwrap_err()
        .to_string();
    assert!(message.contains("AWS_HTTPS"), "{message}");
}

/// Keys of another store are not sent to AWS because lasr-rs does not read
/// where the profile says they belong.
#[test]
fn an_endpoint_in_the_profile_is_refused_by_name() {
    let fakes = Fakes::new();
    let open = |env: &[(&str, &str)]| S3Access::new(fakes.outside(&[&KEYS, env].concat()));
    for (config, named) in [
        ("[default]\nendpoint_url = http://minio\n", "endpoint_url"),
        (
            "[default]\nservices = x\n[services x]\ns3 =\n  endpoint_url = http://minio\n",
            "services",
        ),
    ] {
        fakes.file("/home/user/.aws/config", config);
        // The region in the environment does not hide it.
        let refused = open(&[("AWS_REGION", "us-east-1")]).unwrap_err();
        assert!(
            matches!(refused, Error::S3Unsupported { .. }),
            "{refused:?}"
        );
        let message = refused.to_string();
        assert!(message.contains(named), "{message}");
        assert!(message.contains("AWS_ENDPOINT_URL_S3"), "{message}");
        // What goes before it, or turns it off.
        for env in [
            ("AWS_ENDPOINT_URL_S3", "http://minio"),
            ("AWS_S3_ENDPOINT", "minio"),
            ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true"),
        ] {
            open(&[env]).unwrap();
        }
    }
    // An endpoint of another service says nothing of S3.
    fakes.file(
        "/home/user/.aws/config",
        "[default]\nservices = x\n[services x]\ndynamodb =\n  endpoint_url = http://h\n",
    );
    open(&[]).unwrap();
}

/// The profile may give the region and the endpoint that the environment does
/// not, wherever the keys come from: one that cannot be read is an error
/// until the variables of both hide it (IO-19).
#[test]
fn keys_of_the_environment_alone_do_not_hide_the_shared_files() {
    const REGION: (&str, &str) = ("AWS_REGION", "eu-west-1");
    const ENDPOINT: (&str, &str) = ("AWS_ENDPOINT_URL_S3", "https://store.example");
    const IGNORE: (&str, &str) = ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true");
    const PROFILE: (&str, &str) = ("AWS_PROFILE", "unknown");
    const FILE: (&str, &str) = ("AWS_CONFIG_FILE", "/etc/none");
    let damaged = |path| {
        let fakes = Fakes::new();
        fakes.file(path, "[default]\nno setting\n");
        fakes
    };
    let (config, credentials) = (
        damaged("/home/user/.aws/config"),
        damaged("/home/user/.aws/credentials"),
    );
    for (fakes, more, named) in [
        (&config, None, "~/.aws/config: line 2"),
        (&credentials, None, "~/.aws/credentials: line 2"),
        (&Fakes::new(), Some(PROFILE), "AWS_PROFILE: "),
        (
            &Fakes::new(),
            Some(FILE),
            "the file named by AWS_CONFIG_FILE: ",
        ),
    ] {
        let open = |env: &[(&str, &str)]| {
            let more: Vec<_> = more.into_iter().collect();
            S3Access::new(fakes.outside(&[&KEYS[..], env, &more].concat()))
        };
        for env in [&[][..], &[REGION], &[ENDPOINT], &[IGNORE]] {
            let message = open(env).unwrap_err().to_string();
            assert!(message.contains(named), "{env:?}: {message}");
        }
        lock(&fakes.read).clear();
        for env in [[REGION, ENDPOINT], [REGION, IGNORE]] {
            let access = open(&env).unwrap();
            let request = access.get("bucket", "key", None, None).unwrap();
            assert_eq!(request.credentials().unwrap().access_key_id(), "AKID");
        }
        assert!(lock(&fakes.read).is_empty());
    }
}

/// The endpoints of S3 whose names lasr-rs does not know are refused by name
/// (IO-20), until one is given.
#[test]
fn endpoints_of_other_kinds_are_refused() {
    const GIVEN: (&str, &str) = ("AWS_ENDPOINT_URL_S3", "https://s3-fips.example");
    for region in [
        "eusc-de-east-1",
        "us-iso-east-1",
        "us-isob-east-1",
        "EU-ISOE-WEST-1",
    ] {
        let env = [("AWS_REGION", region)];
        let refused = access(&env).unwrap().get("bucket", "key", None, None);
        let refused = refused.unwrap_err();
        assert!(
            matches!(refused, Error::S3Unsupported { .. }),
            "{refused:?}"
        );
        assert!(refused.to_string().contains("AWS_ENDPOINT_URL_S3"));
        // One that the bucket reports, too.
        let reported = Region::parse(region).unwrap();
        let access_of_none = access(&[]).unwrap();
        assert!(
            access_of_none
                .get("bucket", "key", None, Some(&reported))
                .is_err()
        );
        assert_eq!(
            requested(&[env[0], GIVEN], "bucket", None),
            (
                "https://s3-fips.example/bucket/dir/a%20b.laz".to_string(),
                region.to_string()
            )
        );
    }
    assert!(
        url(&[("AWS_REGION", "us-gov-west-1")], "bucket").contains("us-gov-west-1.amazonaws.com/")
    );
    for (variable, setting, kind) in [
        ("AWS_USE_FIPS_ENDPOINT", "use_fips_endpoint", "FIPS"),
        (
            "AWS_USE_DUALSTACK_ENDPOINT",
            "use_dualstack_endpoint",
            "dual-stack",
        ),
    ] {
        let message = access(&[(variable, "true")]).unwrap_err().to_string();
        assert!(
            message.contains(variable) && message.contains(kind),
            "{message}"
        );
        access(&[(variable, "false")]).unwrap();
        access(&[(variable, "true"), GIVEN]).unwrap();
        let fakes = Fakes::new();
        fakes.file(
            "/home/user/.aws/config",
            &format!("[default]\n{setting} = true\n"),
        );
        let message = S3Access::new(fakes.outside(&KEYS)).unwrap_err().to_string();
        assert!(message.contains(setting), "{message}");
        // The variable goes before the profile.
        S3Access::new(fakes.outside(&[&KEYS[..], &[(variable, "false")]].concat())).unwrap();
    }
}

/// A public bucket can be read whatever the shared files hold.
#[test]
fn unsigned_access_reads_no_file() {
    let fakes = Fakes::new();
    fakes.file("/home/user/.aws/config", "not a config file");
    let outside = fakes.outside(&[&KEYS[..], &[("AWS_NO_SIGN_REQUEST", "YES")]].concat());
    let access = S3Access::new(outside).unwrap();
    let request = access.get("bucket", "key", None, None).unwrap();
    assert!(request.headers().is_empty());
    assert!(lock(&fakes.read).is_empty());
    assert!(S3Access::new(fakes.outside(&KEYS)).is_err());
}

#[test]
fn the_requester_pays_when_the_environment_says_so() {
    let payer = |env: &[(&str, &str)]| {
        let request = access(env).unwrap().get("bucket", "key", None, None);
        let request = request.unwrap();
        let headers = request.headers().iter();
        let signed = headers
            .clone()
            .any(|(_, value)| value.contains(";x-amz-request-payer"));
        let sent = headers
            .clone()
            .any(|(name, value)| name == "x-amz-request-payer" && value == "requester");
        assert_eq!(signed, sent);
        sent
    };
    assert!(!payer(&[]));
    assert!(payer(&[("AWS_REQUEST_PAYER", "requester")]));
}

#[test]
fn a_bucket_or_key_that_is_none_is_refused() {
    let access = access(&[]).unwrap();
    for (bucket, key) in [
        ("evil.example/", "key"),
        ("UPPER", "key"),
        ("a@b", "key"),
        ("", "key"),
        ("bucket", ""),
    ] {
        let error = access.get(bucket, key, None, None).unwrap_err();
        assert!(matches!(error, Error::InvalidLocation { .. }), "{error}");
    }
    let error = access
        .get("b--usw2-az1--x-s3", "key", None, None)
        .unwrap_err();
    assert!(error.to_string().contains("directory bucket"), "{error}");
}

/// An empty range is signed as none, and the ends of a range are inclusive:
/// nothing underflows.
#[test]
fn odd_ranges_are_signed_as_the_client_sends_them() {
    let access = access(&[]).unwrap();
    let signed = |range: std::ops::Range<u64>| {
        let request = access.get("bucket", "key", Some(&range), None).unwrap();
        // The range to ask for is the one signed.
        let asked = (range.end > range.start).then_some(range);
        assert_eq!(request.range(), asked);
        let (_, authorization) = request.headers().last().unwrap().clone();
        authorization.contains("host;range;")
    };
    assert!(signed(0..u64::MAX));
    assert!(!signed(0..0));
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 5..0;
    assert!(!signed(reversed));
}
