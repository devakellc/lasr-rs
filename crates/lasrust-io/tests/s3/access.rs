//! Regions, endpoints and the addresses of buckets (IO-21), and the parts of
//! a request that depend on them. That what is signed is what the client
//! sends is tested in the crate, `src/s3/tests.rs`.

use lasrust_io::s3::{Region, S3Access};
use lasrust_io::{Asked, Error};

use super::{Fakes, WHOLE, lock};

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
        .get(bucket, "dir/a b.laz", &WHOLE, reported.as_ref())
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
        of(&[REGION, DEFAULT], None),
        expect("bucket.s3.eu-west-1.amazonaws.com", "eu-west-1")
    );
    // At S3 itself the region that the bucket reported goes before both
    // (D98), at another store it does not.
    assert_eq!(
        of(&[REGION, DEFAULT], Some("us-west-2")),
        expect("bucket.s3.us-west-2.amazonaws.com", "us-west-2")
    );
    let store = ("AWS_ENDPOINT_URL", "https://store");
    assert_eq!(
        of(&[REGION, store], Some("us-west-2")),
        expect("store/bucket", "eu-west-1")
    );
    assert_eq!(
        of(&[store], Some("us-west-2")),
        expect("store/bucket", "us-west-2")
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
    // Which settles that the region is not known: the profile's is not used,
    // the bucket's is.
    assert_eq!(
        of(&[("AWS_REGION", "aws-global"), DEFAULT], Some("us-west-2")),
        expect("bucket.s3.us-west-2.amazonaws.com", "us-west-2")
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

/// An endpoint that the profile names is used when no variable gives one,
/// the entry for S3 of its `services` before its own (D52), so that keys of
/// another store are not sent to AWS. It names the bucket in the path, as at
/// the endpoints of AWS's variables (D53).
#[test]
fn the_profile_may_name_an_endpoint() {
    let fakes = Fakes::new();
    let of = |config: &str, env: &[(&str, &str)]| {
        fakes.file("/home/user/.aws/config", config);
        let access = S3Access::new(fakes.outside(&[&KEYS, env].concat()));
        access.map(|access| {
            let request = access.get("bucket", "k", &WHOLE, None).unwrap();
            request.url().to_string()
        })
    };
    let own = "[default]\nendpoint_url = http://own:9000\n";
    let both = "[default]\nendpoint_url = http://own:9000\nservices = x\n\
                [services x]\ns3 =\n  endpoint_url = https://service/base\n";
    let other = "[default]\nendpoint_url = http://own:9000\nservices = x\n\
                 [services x]\ndynamodb =\n  endpoint_url = http://wrong\n";
    let aws = "https://bucket.s3.amazonaws.com/k";
    const HOSTING: (&str, &str) = ("AWS_VIRTUAL_HOSTING", "YES");
    for (config, env, expected) in [
        (own, vec![], "http://own:9000/bucket/k"),
        (both, vec![], "https://service/base/bucket/k"),
        (other, vec![], "http://own:9000/bucket/k"),
        (own, vec![HOSTING], "http://bucket.own:9000/k"),
        // Every variable that gives an endpoint goes before it.
        (
            both,
            vec![("AWS_ENDPOINT_URL", "http://any")],
            "http://any/bucket/k",
        ),
        (
            both,
            vec![("AWS_ENDPOINT_URL_S3", "http://s3")],
            "http://s3/bucket/k",
        ),
        (
            both,
            vec![("AWS_S3_ENDPOINT", "gdal")],
            "https://bucket.gdal/k",
        ),
        (
            both,
            vec![("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true")],
            aws,
        ),
        // The profile's own switch turns off what the profile gives.
        (
            "[default]\nendpoint_url = http://own\nservices = none\n\
             ignore_configured_endpoint_urls = true\n",
            vec![],
            aws,
        ),
        (
            "[default]\nendpoint_url = http://own\nignore_configured_endpoint_urls = false\n",
            vec![],
            "http://own/bucket/k",
        ),
        // A FIPS endpoint is given as any other.
        (
            "[default]\nendpoint_url = https://fips.example\nuse_fips_endpoint = true\n",
            vec![],
            "https://fips.example/bucket/k",
        ),
    ] {
        assert_eq!(of(config, &env).unwrap(), expected, "{config} {env:?}");
        // The region in the environment does not hide the profile.
        let env = [&env[..], &[("AWS_REGION", "us-east-1")]].concat();
        let expected = expected.replace("s3.amazonaws", "s3.us-east-1.amazonaws");
        assert_eq!(of(config, &env).unwrap(), expected, "{config} {env:?}");
    }
    for (config, named) in [
        (
            "[default]\nservices = SECRET\n",
            "services of the AWS profile",
        ),
        (
            "[default]\nservices = SECRET\nendpoint_url = http://own\n[services other]\na = 1\n",
            "services of the AWS profile",
        ),
        (
            "[default]\nendpoint_url = SECRET:9000\n",
            "endpoint_url of the AWS profile",
        ),
        (
            "[default]\nservices = x\n[services x]\ns3 =\n endpoint_url = ftp://SECRET\n",
            "endpoint_url for s3 in the services",
        ),
        (
            "[default]\nignore_configured_endpoint_urls = SECRET\n",
            "ignore_configured_endpoint_urls of the AWS profile",
        ),
    ] {
        let message = of(config, &[]).unwrap_err().to_string();
        assert!(message.contains(named), "{message}");
        assert!(!message.contains("SECRET"), "{message}");
    }
}

/// Whatever a variable that names an endpoint holds, S3 itself included, the
/// profile's does not count: the keys and the session token of the environment
/// would go to another store. The second review of part 1 found that they did
/// for `AWS_S3_ENDPOINT=s3.amazonaws.com`.
#[test]
fn a_variable_that_names_s3_itself_goes_before_the_profile() {
    let fakes = Fakes::new();
    let config = "/home/user/.aws/config";
    let aws = "https://bucket.s3.eu-west-1.amazonaws.com/k";
    let path = "https://s3.amazonaws.com/bucket/k";
    for (variable, value, expected) in [
        ("AWS_S3_ENDPOINT", "s3.amazonaws.com", aws),
        ("AWS_S3_ENDPOINT", "S3.amazonaws.com/", aws),
        ("AWS_S3_ENDPOINT", "https://s3.amazonaws.com", aws),
        (
            "AWS_S3_ENDPOINT",
            "s3.eu-west-1.amazonaws.com",
            "https://bucket.s3.eu-west-1.amazonaws.com/k",
        ),
        ("AWS_ENDPOINT_URL", "https://s3.amazonaws.com", path),
        ("AWS_ENDPOINT_URL_S3", "https://s3.amazonaws.com/", path),
    ] {
        let region = ("AWS_REGION", "eu-west-1");
        let env = [&KEYS[..], &[(variable, value), region]].concat();
        // The second is damaged, and is not read (IO-19).
        for text in [
            "[default]\nendpoint_url = http://profile:9000\n",
            "damaged\n",
        ] {
            fakes.file(config, text);
            let access = S3Access::new(fakes.outside(&env)).unwrap();
            let request = access.get("bucket", "k", &WHOLE, None).unwrap();
            assert_eq!(request.url().to_string(), expected, "{variable}={value}");
        }
        // The region of the profile is read without its endpoint.
        fakes.file(
            config,
            "[default]\nendpoint_url = http://profile:9000\nregion = eu-west-1\n",
        );
        let env = [&KEYS[..], &[(variable, value)]].concat();
        let access = S3Access::new(fakes.outside(&env)).unwrap();
        let request = access.get("bucket", "k", &WHOLE, None).unwrap();
        assert_eq!(request.url().to_string(), expected, "{variable}={value}");
    }
}

/// `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS`, whatever it says, goes before the
/// setting of the profile, as for the AWS command line: `false` keeps the
/// profile's endpoint, whose keys must not sign a request to AWS.
#[test]
fn the_variable_that_ignores_endpoints_goes_before_the_profile() {
    let fakes = Fakes::new();
    let of = |setting: &str, env: &[(&str, &str)]| {
        let profile = format!(
            "[default]\nendpoint_url = http://profile:9000\n{setting}\n\
             aws_access_key_id = STORE\naws_secret_access_key = s\n"
        );
        fakes.file("/home/user/.aws/config", &profile);
        let env = [&[("HOME", "/home/user")], env].concat();
        let access = S3Access::new(fakes.outside(&env)).unwrap();
        let request = access.get("bucket", "k", &WHOLE, None).unwrap();
        assert_eq!(request.credentials().unwrap().access_key_id(), "STORE");
        request.url().to_string()
    };
    const IGNORE: &str = "AWS_IGNORE_CONFIGURED_ENDPOINT_URLS";
    let profile = "http://profile:9000/bucket/k";
    let aws = "https://bucket.s3.amazonaws.com/k";
    let ignores = "ignore_configured_endpoint_urls = true";
    let reads = "ignore_configured_endpoint_urls = false";
    for (setting, env, expected) in [
        (ignores, vec![], aws),
        (ignores, vec![(IGNORE, "")], aws),
        (ignores, vec![(IGNORE, "false")], profile),
        (ignores, vec![(IGNORE, "true")], aws),
        (reads, vec![(IGNORE, "true")], aws),
        (reads, vec![], profile),
        ("", vec![(IGNORE, "false")], profile),
        // A variable that gives an endpoint wins, whatever the profile says
        // of its own (D52).
        (
            ignores,
            vec![("AWS_ENDPOINT_URL", "http://variable")],
            "http://variable/bucket/k",
        ),
    ] {
        assert_eq!(of(setting, &env), expected, "{setting:?} {env:?}");
    }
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
            // The way out, which the environments below take.
            for way in [
                "AWS_REGION",
                "AWS_ENDPOINT_URL_S3",
                "AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true",
            ] {
                assert!(message.contains(way), "{message}");
            }
        }
        // It is none for a run whose keys would come from the files.
        let more: Vec<_> = more.into_iter().collect();
        let env = [&[KEYS[2]][..], &more].concat();
        let message = S3Access::new(fakes.outside(&env)).unwrap_err().to_string();
        assert!(!message.contains("AWS_IGNORE"), "{message}");
        lock(&fakes.read).clear();
        for env in [[REGION, ENDPOINT], [REGION, IGNORE]] {
            let access = open(&env).unwrap();
            let request = access.get("bucket", "key", &WHOLE, None).unwrap();
            assert_eq!(request.credentials().unwrap().access_key_id(), "AKID");
        }
        assert!(lock(&fakes.read).is_empty());
    }
}

/// The endpoints of S3 whose names lasrust does not know are refused by name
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
        let refused = access(&env).unwrap().get("bucket", "key", &WHOLE, None);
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
                .get("bucket", "key", &WHOLE, Some(&reported))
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

/// A request that is not signed goes where the profile says, too: to AWS
/// instead, it would ask another store.
#[test]
fn unsigned_requests_go_to_the_endpoint_of_the_profile() {
    let fakes = Fakes::new();
    let unsigned = ("AWS_NO_SIGN_REQUEST", "YES");
    fakes.file(
        "/home/user/.aws/config",
        "[default]\nendpoint_url = http://own\nregion = eu-west-1\nrole_arn = x\n",
    );
    let open = |env: &[(&str, &str)]| S3Access::new(fakes.outside(&[&KEYS[..], env].concat()));
    let access = open(&[unsigned]).unwrap();
    let request = access.get("bucket", "key", &WHOLE, None).unwrap();
    assert_eq!(request.url().to_string(), "http://own/bucket/key");
    assert!(request.headers().is_empty() && request.credentials().is_none());
    // A file that cannot be read may name one: an error until the variables
    // of the region and the endpoint hide it.
    fakes.file("/home/user/.aws/config", "not a config file");
    let message = open(&[unsigned]).unwrap_err().to_string();
    assert!(
        message.contains("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true"),
        "{message}"
    );
    let region = ("AWS_REGION", "eu-west-1");
    let ignore = ("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS", "true");
    assert!(open(&[unsigned, region, ignore]).is_ok());
}

#[test]
fn the_requester_pays_when_the_environment_says_so() {
    let payer = |env: &[(&str, &str)]| {
        let request = access(env).unwrap().get("bucket", "key", &WHOLE, None);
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
        let error = access.get(bucket, key, &WHOLE, None).unwrap_err();
        assert!(matches!(error, Error::InvalidLocation { .. }), "{error}");
    }
    let error = access
        .get("b--usw2-az1--x-s3", "key", &WHOLE, None)
        .unwrap_err();
    assert!(error.to_string().contains("directory bucket"), "{error}");
}

/// An empty range is signed as none, and the ends of a range are inclusive:
/// nothing underflows.
#[test]
fn odd_ranges_are_signed_as_the_client_sends_them() {
    let access = access(&[]).unwrap();
    let signed = |range: std::ops::Range<u64>| {
        let asked = Asked::Range(range);
        let request = access.get("bucket", "key", &asked, None).unwrap();
        // The range to ask for is the one signed.
        assert_eq!(request.asked(), &asked);
        let (_, authorization) = request.headers().last().unwrap().clone();
        authorization.contains("host;range;")
    };
    assert!(signed(0..u64::MAX));
    assert!(!signed(0..0));
    #[allow(clippy::reversed_empty_ranges)]
    let reversed = 5..0;
    assert!(!signed(reversed));
}
