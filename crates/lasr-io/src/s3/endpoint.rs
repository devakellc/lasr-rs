//! Where an object of S3 is requested (IO-21): the region, the endpoint and
//! the way a bucket is addressed.

use std::net::Ipv4Addr;

use super::access::{Fault, switch, yes_or_no};
use super::profiles::{Section, Sections};
use super::sign::uri_encode;
use crate::env::Environment;
use crate::error::Error;
use crate::location::Url;

/// The region that signs a request whose region is not known: that of S3's
/// global endpoint, and the one MinIO and other stores take.
const DEFAULT_REGION: &str = "us-east-1";

/// The host of S3 without a region, which `AWS_S3_ENDPOINT` of GDAL defaults
/// to.
const GLOBAL_HOST: &str = "s3.amazonaws.com";

/// A region, checked: it becomes part of the host that a signed request is
/// sent to and of its signature, and it may come from a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region(String);

impl Region {
    /// The region named by `text`, spaces around it ignored, or `None` when
    /// it has not the characters of one: 1 to 63 letters, digits, `-` and
    /// `_`. Letters keep their case, since stores other than AWS name
    /// regions as they like. The value of an answer's
    /// `x-amz-bucket-region` is read with it.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let valid = (1..=63).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then(|| Self(text.to_string()))
    }

    /// The name of the region.
    pub fn name(&self) -> &str {
        &self.0
    }

    /// `aws-global`, the name AWS gives to S3's endpoint without a region: it
    /// says that the region of a bucket is not known.
    pub(super) fn is_global(&self) -> bool {
        self.0 == "aws-global"
    }

    /// The region that `region` signs for.
    pub(super) fn to_sign(region: Option<&Self>) -> &str {
        region
            .filter(|region| !region.is_global())
            .map_or(DEFAULT_REGION, Self::name)
    }
}

/// The region of the environment, `AWS_REGION` before `AWS_DEFAULT_REGION`.
pub(super) fn region_of_environment(env: &Environment) -> Result<Option<Region>, Fault> {
    env.first_set(&["AWS_REGION", "AWS_DEFAULT_REGION"])
        .map(|(variable, value)| {
            Region::parse(value).ok_or_else(|| Fault::setup(variable, "it is not a region"))
        })
        .transpose()
}

/// The region of a profile.
pub(super) fn region_of_profile(profile: &Section) -> Result<Option<Region>, Fault> {
    profile
        .get("region")
        .map(|value| {
            Region::parse(value)
                .ok_or_else(|| Fault::setup("the region of the AWS profile", "it is not a region"))
        })
        .transpose()
}

/// Whom requests go to, and how the bucket is named to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    /// S3 itself, over HTTPS, at the host of the region.
    Aws {
        /// The bucket in the name of the host, or first in the path.
        virtual_hosting: bool,
    },
    /// Another store.
    Custom {
        https: bool,
        /// The host and the port.
        authority: String,
        /// What precedes the bucket or the key in the path, empty or
        /// starting with `/`, of characters that need no encoding.
        prefix: String,
        virtual_hosting: bool,
    },
}

/// Where one object is requested.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) url: Url,
    /// The value of the `Host` header.
    pub(super) host: String,
    /// The path before it is encoded.
    pub(super) path: String,
}

impl Endpoint {
    /// The endpoint that the environment gives: `AWS_ENDPOINT_URL_S3`, else
    /// `AWS_ENDPOINT_URL`, both ignored when
    /// `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` is true, else `AWS_S3_ENDPOINT`
    /// with `AWS_HTTPS`; else S3 itself. Returned with it is whether that is
    /// settled: when it is not, no variable names an endpoint, and a profile
    /// may. A variable that names S3 itself settles it as any other value
    /// does: the keys of the environment must not go to the store of a
    /// profile then.
    ///
    /// `AWS_VIRTUAL_HOSTING` says how a bucket is named wherever requests
    /// go. Its default is that of where the endpoint comes from: true for
    /// `AWS_S3_ENDPOINT`, as in GDAL, and for S3 itself; false, the bucket in
    /// the path, for the variables of AWS and the profile, as the AWS command
    /// line does (D53).
    pub(super) fn of_environment(env: &Environment) -> Result<(Self, bool), Fault> {
        let hosting = hosting(env)?;
        let ignored = switch(env, IGNORE)? == Some(true);
        if !ignored
            && let Some((variable, value)) =
                env.first_set(&["AWS_ENDPOINT_URL_S3", "AWS_ENDPOINT_URL"])
        {
            let endpoint =
                Self::of_url(value, hosting).map_err(|reason| Fault::setup(variable, reason))?;
            return Ok((endpoint, true));
        }
        const GDAL: &str = "AWS_S3_ENDPOINT";
        if let Some((_, value)) = env.first_set(&[GDAL]) {
            // GDAL 3.11 takes a URL here too, whose scheme goes before
            // AWS_HTTPS.
            let (https, rest) = match value.trim().split_once("://") {
                Some((scheme, rest)) => (
                    is_https(scheme).ok_or_else(|| Fault::setup(GDAL, NOT_A_HOST))?,
                    rest,
                ),
                None => (switch(env, "AWS_HTTPS")?.unwrap_or(true), value.trim()),
            };
            let virtual_hosting = hosting.unwrap_or(true);
            // GDAL's default, given by hand: S3 itself, at the host of the
            // region.
            let endpoint = if https && rest.trim_end_matches('/').eq_ignore_ascii_case(GLOBAL_HOST)
            {
                Self::Aws { virtual_hosting }
            } else {
                Self::custom(https, rest, virtual_hosting)
                    .map_err(|reason| Fault::setup(GDAL, reason))?
            };
            return Ok((endpoint, true));
        }
        let endpoint = Self::Aws {
            virtual_hosting: hosting.unwrap_or(true),
        };
        Ok((endpoint, ignored))
    }

    /// The endpoint that a profile gives, when no variable does: the
    /// `endpoint_url` for `s3` of its `services` section, else its own
    /// `endpoint_url`, unless it sets `ignore_configured_endpoint_urls` and
    /// the variable of that name does not say otherwise (D52). A `services` section that is named and missing is an error, as
    /// for the AWS command line.
    pub(super) fn of_profile(
        env: &Environment,
        profile: &Section,
        config: &Sections,
    ) -> Result<Option<Self>, Fault> {
        const SERVICES: &str = "services of the AWS profile";
        // The variable, when it is set, goes before the profile, as for the
        // AWS command line: with `false` the endpoint of the profile counts.
        if switch(env, IGNORE)?.is_none()
            && let Some(value) = profile.get("ignore_configured_endpoint_urls")
        {
            let ignored = yes_or_no(value).ok_or_else(|| {
                Fault::setup(
                    "ignore_configured_endpoint_urls of the AWS profile",
                    "it is neither true nor false",
                )
            })?;
            if ignored {
                return Ok(None);
            }
        }
        let of_service = match profile.get("services") {
            None => None,
            Some(name) => config
                .services
                .get(name)
                .ok_or_else(|| Fault::setup(SERVICES, "the config file has no such section"))?
                .nested("s3", "endpoint_url"),
        };
        let (place, value) = match (of_service, profile.get("endpoint_url")) {
            (Some(value), _) => (
                "endpoint_url for s3 in the services of the AWS profile",
                value,
            ),
            (None, Some(value)) => ("endpoint_url of the AWS profile", value),
            (None, None) => return Ok(None),
        };
        Self::of_url(value, hosting(env)?)
            .map(Some)
            .map_err(|reason| Fault::setup(place, reason))
    }

    /// An endpoint given as AWS gives it, by its URL.
    fn of_url(url: &str, hosting: Option<bool>) -> Result<Self, &'static str> {
        let (scheme, rest) = url.trim().split_once("://").ok_or(NOT_A_URL)?;
        let https = is_https(scheme).ok_or(NOT_A_URL)?;
        Self::custom(https, rest, hosting.unwrap_or(false))
    }

    /// An endpoint from what follows the scheme of its URL. The error does
    /// not show it: it may hold a password.
    fn custom(https: bool, rest: &str, virtual_hosting: bool) -> Result<Self, &'static str> {
        if rest.contains(['@', '?', '#']) {
            return Err("an endpoint has no user information, query string or fragment");
        }
        if !rest.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("it holds a space or a character that is not ASCII");
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let prefix = path.trim_end_matches('/');
        if uri_encode(prefix, true) != prefix {
            return Err("the path of an endpoint holds letters, digits, -, ., _, ~ and / only");
        }
        let scheme = if https { "https" } else { "http" };
        let url = Url::parse(&format!("{scheme}://{authority}")).map_err(|_| NOT_A_HOST)?;
        let host = url.host();
        // A bucket cannot be put before an address.
        let address = host.starts_with('[') || host.parse::<Ipv4Addr>().is_ok();
        Ok(Self::Custom {
            https,
            authority: authority.to_string(),
            prefix: prefix.to_string(),
            virtual_hosting: virtual_hosting && !address,
        })
    }

    /// Where the object `key` of `bucket` is requested. A bucket whose name
    /// holds a dot is named in the path: as part of a host name, no
    /// certificate of the endpoint matches it.
    pub(super) fn target(
        &self,
        bucket: &str,
        key: &str,
        region: Option<&Region>,
    ) -> Result<Target, Error> {
        let aws_host;
        let (https, authority, prefix, virtual_hosting) = match self {
            Self::Custom {
                https,
                authority,
                prefix,
                virtual_hosting,
            } => (*https, authority, prefix.as_str(), *virtual_hosting),
            Self::Aws { virtual_hosting } => {
                aws_host = match region.filter(|region| !region.is_global()) {
                    None => GLOBAL_HOST.to_string(),
                    Some(region) => {
                        let tld = match domain(region) {
                            Domain::Com => "com",
                            Domain::ComCn => "com.cn",
                            Domain::Other => return Err(apart().into()),
                        };
                        format!("s3.{}.amazonaws.{tld}", region.name())
                    }
                };
                (true, &aws_host, "", *virtual_hosting)
            }
        };
        let (host, path) = if virtual_hosting && !bucket.contains('.') {
            (format!("{bucket}.{authority}"), format!("{prefix}/{key}"))
        } else {
            (authority.clone(), format!("{prefix}/{bucket}/{key}"))
        };
        let scheme = if https { "https" } else { "http" };
        // Encoded, the path holds none of `@`, `?`, `#` and spaces.
        let url = Url::parse(&format!("{scheme}://{host}{}", uri_encode(&path, true)))?;
        // What the client sends, which is what must be signed: the host as
        // the URL has it, in lower case, and the port unless it is that of
        // the scheme.
        let host = match url.port() {
            port if port == if https { 443 } else { 80 } => url.host().to_string(),
            port => format!("{}:{port}", url.host()),
        };
        Ok(Target { url, host, path })
    }
}

/// The domain of the hosts of a region.
enum Domain {
    /// `amazonaws.com`: the regions of the world, and those of GovCloud.
    Com,
    /// `amazonaws.com.cn`: China.
    ComCn,
    /// Another one: the European Sovereign Cloud and the regions of the
    /// intelligence services, `partitions.json` of botocore. lasr-rs keeps no
    /// list of them.
    Other,
}

fn domain(region: &Region) -> Domain {
    let name = region.name().to_ascii_lowercase();
    if name.starts_with("cn-") {
        Domain::ComCn
    } else if ["eusc-", "us-iso", "eu-iso"]
        .iter()
        .any(|start| name.starts_with(start))
    {
        Domain::Other
    } else {
        Domain::Com
    }
}

fn apart() -> Fault {
    Fault::unsupported(
        "the endpoint of a region of the European Sovereign Cloud or of an isolated partition \
         of AWS",
        "give it in AWS_ENDPOINT_URL_S3",
    )
}

/// Refuses the kinds of endpoint of S3 itself that lasr-rs does not know, when
/// the environment or, if it was read, the profile asks for one: requests
/// that must stay on FIPS endpoints must not go elsewhere without a word. An
/// endpoint that is given goes before both.
pub(super) fn refuse_kinds(env: &Environment, profile: Option<&Section>) -> Result<(), Fault> {
    for (kind, variable, setting) in [
        ("a FIPS", "AWS_USE_FIPS_ENDPOINT", "use_fips_endpoint"),
        (
            "a dual-stack",
            "AWS_USE_DUALSTACK_ENDPOINT",
            "use_dualstack_endpoint",
        ),
    ] {
        let asked = match switch(env, variable)? {
            Some(asked) => asked.then_some(variable.to_string()),
            None => profile
                .and_then(|profile| profile.get(setting))
                .filter(|value| !value.eq_ignore_ascii_case("false"))
                .map(|_| format!("{setting} of the AWS profile")),
        };
        if let Some(by) = asked {
            return Err(Fault::unsupported(
                format!("{kind} endpoint of S3 ({by})"),
                "give the endpoint in AWS_ENDPOINT_URL_S3",
            ));
        }
    }
    Ok(())
}

/// `AWS_VIRTUAL_HOSTING`, which goes before the default of every endpoint.
fn hosting(env: &Environment) -> Result<Option<bool>, Fault> {
    switch(env, "AWS_VIRTUAL_HOSTING")
}

const IGNORE: &str = "AWS_IGNORE_CONFIGURED_ENDPOINT_URLS";
const NOT_A_URL: &str = "it is not an http:// or https:// URL";
const NOT_A_HOST: &str = "it is not a host with an optional port";

fn is_https(scheme: &str) -> Option<bool> {
    if scheme.eq_ignore_ascii_case("https") {
        Some(true)
    } else if scheme.eq_ignore_ascii_case("http") {
        Some(false)
    } else {
        None
    }
}
