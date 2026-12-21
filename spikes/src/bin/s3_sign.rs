//! P0-6: Signature Version 4 against an S3 server (MinIO in a container).
//! Creates a private bucket and objects with signed PUTs, then shows that
//! an unsigned ranged GET is refused, that a signed one answers 206 with the
//! bytes of the range, that a wrong secret or a range changed after signing
//! is refused, that keys which need encoding (space, `+`, non-ASCII,
//! reserved characters, `%`, `~`) sign and read back, and that a signed
//! ListObjectsV2 request with a query string answers. Prints one line per
//! request and a RESULT line.
//!
//!   s3_sign ENDPOINT ACCESS_KEY SECRET_KEY BUCKET KEY
//!
//! ENDPOINT is `http://host:port`; requests use path-style addressing, as
//! IO-21 asks for a custom endpoint. Not covered: session tokens, duplicate
//! header names, virtual-hosted addressing, AWS S3 itself.

use std::time::{SystemTime, UNIX_EPOCH};

use lasr_spikes::sigv4::{Credentials, Request, amz_date, hex, sha256, sign, uri_encode};
use ureq::Agent;

struct Answer {
    status: u16,
    body: Vec<u8>,
    content_range: String,
}

struct Client<'a> {
    agent: Agent,
    endpoint: &'a str,
    host: String,
    region: &'a str,
}

/// What one request sends.
#[derive(Default)]
struct Call<'a> {
    method: &'a str,
    /// The decoded path; it is encoded once, for the URL and for the
    /// canonical request alike.
    path: &'a str,
    query: &'a [(&'a str, &'a str)],
    body: &'a [u8],
    /// None sends the request unsigned.
    keys: Option<&'a Credentials<'a>>,
    /// Signed as a header.
    range: Option<&'a str>,
    /// Replaces the range on the wire after signing.
    send_range: Option<&'a str>,
}

impl Client<'_> {
    fn call(&self, c: &Call<'_>) -> Answer {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before 1970")
            .as_secs();
        let date = amz_date(now);
        let payload = hex(&sha256(c.body));
        let mut headers: Vec<(&str, &str)> = vec![
            ("host", &self.host),
            ("x-amz-content-sha256", &payload),
            ("x-amz-date", &date),
        ];
        if let Some(r) = c.range {
            headers.push(("range", r));
        }
        let query = c
            .query
            .iter()
            .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
            .collect::<Vec<_>>()
            .join("&");
        let mut url = format!("{}{}", self.endpoint, uri_encode(c.path, true));
        if !query.is_empty() {
            url = format!("{url}?{query}");
        }
        let mut request = ureq::http::Request::builder().method(c.method).uri(&url);
        let authorization = c.keys.map(|k| {
            sign(
                &Request {
                    method: c.method,
                    path: c.path,
                    query: c.query,
                    headers: &headers,
                    payload_hash: &payload,
                    region: self.region,
                    service: "s3",
                    amz_date: &date,
                },
                k,
            )
            .authorization
        });
        for (k, v) in &headers {
            if *k == "host" {
                continue; // set by the client from the URL
            }
            if *k == "range"
                && let Some(r) = c.send_range
            {
                request = request.header("range", r);
                continue;
            }
            request = request.header(*k, *v);
        }
        if let Some(a) = &authorization {
            request = request.header("authorization", a.as_str());
        }
        let request = request.body(c.body.to_vec()).expect("bad request");
        let mut response = self.agent.run(request).expect("transport error");
        let status = response.status().as_u16();
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .to_string();
        let body = response
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_vec()
            .expect("cannot read the answer");
        let query_shown = if query.is_empty() { "-" } else { &query };
        println!(
            "REQUEST {} {} query={query_shown} signed={} range={} sent_range={} status={status} \
             bytes={} content_range={content_range}",
            c.method,
            uri_encode(c.path, true),
            c.keys.is_some(),
            c.range.unwrap_or("-"),
            c.send_range.or(c.range).unwrap_or("-"),
            body.len()
        );
        Answer {
            status,
            body,
            content_range,
        }
    }
}

/// The error code of an S3 XML error answer.
fn code(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    text.split_once("<Code>")
        .and_then(|(_, r)| r.split_once("</Code>"))
        .map_or_else(|| "-".to_string(), |(c, _)| c.to_string())
}

/// The `<Key>` elements of a ListObjectsV2 answer, XML entities decoded.
fn listed(body: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(body);
    text.split("<Key>")
        .skip(1)
        .filter_map(|p| p.split_once("</Key>").map(|(k, _)| k))
        .map(|k| {
            k.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&#39;", "'")
                .replace("&amp;", "&")
        })
        .collect()
}

/// A GET of `path`, signed with `keys` when given.
fn get<'a>(
    path: &'a str,
    keys: Option<&'a Credentials<'a>>,
    range: Option<&'a str>,
    send_range: Option<&'a str>,
) -> Call<'a> {
    Call {
        method: "GET",
        path,
        keys,
        range,
        send_range,
        ..Call::default()
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [endpoint, access, secret, bucket, key] = a.as_slice() else {
        panic!("usage: s3_sign ENDPOINT ACCESS_KEY SECRET_KEY BUCKET KEY");
    };
    let host = endpoint
        .split_once("://")
        .map_or(endpoint.as_str(), |(_, h)| h)
        .trim_end_matches('/')
        .to_string();
    let agent: Agent = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .accept_encoding("")
        .build()
        .into();
    let client = Client {
        agent,
        endpoint,
        host,
        region: "us-east-1",
    };
    let keys = Credentials {
        access_key: access,
        secret_key: secret,
    };
    let wrong = Credentials {
        access_key: access,
        secret_key: "not-the-secret-key",
    };

    // The object: 1 MiB of bytes that differ from one position to the next.
    let object: Vec<u8> = (0..1u32 << 20)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let bucket_path = format!("/{bucket}");
    let object_path = format!("/{bucket}/{key}");
    let (first, last) = (100_000usize, 165_535usize);
    let range = format!("bytes={first}-{last}");
    let expected = &object[first..=last];
    let made = client.call(&Call {
        method: "PUT",
        path: &bucket_path,
        keys: Some(&keys),
        ..Call::default()
    });
    let put = client.call(&Call {
        method: "PUT",
        path: &object_path,
        body: &object,
        keys: Some(&keys),
        ..Call::default()
    });
    let unsigned = client.call(&get(&object_path, None, Some(&range), None));
    let signed = client.call(&get(&object_path, Some(&keys), Some(&range), None));
    let bad_key = client.call(&get(&object_path, Some(&wrong), Some(&range), None));
    let changed = client.call(&get(
        &object_path,
        Some(&keys),
        Some(&range),
        Some("bytes=0-65535"),
    ));
    let whole = client.call(&get(&object_path, Some(&keys), None, None));

    // Keys that need encoding: each is written, then read back with a range.
    let odd = [
        "a b.bin",
        "a+b.bin",
        "\u{fc}/\u{e9}.bin",
        "r!$&'()*,;=:@.bin",
        "pct%41.bin",
        "~t.bin",
    ];
    let mut odd_ok = 0;
    for name in odd {
        let path = format!("/{bucket}/{name}");
        let p = client.call(&Call {
            method: "PUT",
            path: &path,
            body: &object,
            keys: Some(&keys),
            ..Call::default()
        });
        let g = client.call(&get(&path, Some(&keys), Some(&range), None));
        odd_ok += usize::from(p.status == 200 && g.status == 206 && g.body == expected);
    }

    // Signed ListObjectsV2 with a query string that needs encoding.
    let mut lists_ok = 0;
    for (prefix, wanted) in [("a b", "a b.bin"), ("\u{fc}/", "\u{fc}/\u{e9}.bin")] {
        let l = client.call(&Call {
            method: "GET",
            path: &bucket_path,
            query: &[("list-type", "2"), ("prefix", prefix)],
            keys: Some(&keys),
            ..Call::default()
        });
        let names = listed(&l.body);
        lists_ok += usize::from(l.status == 200 && names == [wanted]);
    }

    let ok = made.status == 200
        && put.status == 200
        && unsigned.status == 403
        && signed.status == 206
        && signed.body == expected
        && signed.content_range == format!("bytes {first}-{last}/{}", object.len())
        && bad_key.status == 403
        && changed.status == 403
        && whole.status == 200
        && whole.body == object
        && odd_ok == odd.len()
        && lists_ok == 2;
    println!(
        "RESULT s3sign bucket={} object={} unsigned={}:{} signed={}:{} signed_bytes_equal={} \
         wrong_secret={}:{} range_changed={}:{} whole={}:{} encoded_keys={odd_ok}/{} \
         signed_lists={lists_ok}/2 ok={}",
        made.status,
        put.status,
        unsigned.status,
        code(&unsigned.body),
        signed.status,
        signed.body.len(),
        signed.body == expected,
        bad_key.status,
        code(&bad_key.body),
        changed.status,
        code(&changed.body),
        whole.status,
        whole.body.len(),
        odd.len(),
        ok
    );
    if !ok {
        std::process::exit(2);
    }
}
