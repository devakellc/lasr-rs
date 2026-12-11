//! P0-6: Signature Version 4 against an S3 server (MinIO in a container).
//! Creates a private bucket and an object with signed PUTs, then shows that
//! an unsigned ranged GET is refused, that a signed one answers 206 with the
//! bytes of the range, and that a wrong secret or a range changed after
//! signing is refused. Prints one line per request and a RESULT line.
//!
//!   s3_sign ENDPOINT ACCESS_KEY SECRET_KEY BUCKET KEY
//!
//! ENDPOINT is `http://host:port`; requests use path-style addressing, as
//! IO-21 asks for a custom endpoint.

use std::time::{SystemTime, UNIX_EPOCH};

use lasr_spikes::sigv4::{Credentials, EMPTY_SHA256, Request, amz_date, hex, sha256, sign};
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

impl Client<'_> {
    /// One request. `keys` None sends it unsigned. `range` is signed as a
    /// header; `send_range` replaces it on the wire after signing.
    fn call(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        keys: Option<&Credentials<'_>>,
        range: Option<&str>,
        send_range: Option<&str>,
    ) -> Answer {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before 1970")
            .as_secs();
        let date = amz_date(now);
        let payload = hex(&sha256(body));
        let mut headers: Vec<(&str, &str)> = vec![
            ("host", &self.host),
            ("x-amz-content-sha256", &payload),
            ("x-amz-date", &date),
        ];
        if let Some(r) = range {
            headers.push(("range", r));
        }
        let url = format!("{}{path}", self.endpoint);
        let mut request = ureq::http::Request::builder().method(method).uri(&url);
        let authorization = keys.map(|k| {
            sign(
                &Request {
                    method,
                    path,
                    query: &[],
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
                && let Some(r) = send_range
            {
                request = request.header("range", r);
                continue;
            }
            request = request.header(*k, *v);
        }
        if let Some(a) = &authorization {
            request = request.header("authorization", a.as_str());
        }
        let request = request.body(body.to_vec()).expect("bad request");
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
        println!(
            "REQUEST {method} {path} signed={} range={} sent_range={} status={status} \
             bytes={} content_range={content_range}",
            keys.is_some(),
            range.unwrap_or("-"),
            send_range.or(range).unwrap_or("-"),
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

    let made = client.call("PUT", &bucket_path, b"", Some(&keys), None, None);
    let put = client.call("PUT", &object_path, &object, Some(&keys), None, None);
    let unsigned = client.call("GET", &object_path, b"", None, Some(&range), None);
    let signed = client.call("GET", &object_path, b"", Some(&keys), Some(&range), None);
    let bad_key = client.call("GET", &object_path, b"", Some(&wrong), Some(&range), None);
    let changed = client.call(
        "GET",
        &object_path,
        b"",
        Some(&keys),
        Some(&range),
        Some("bytes=0-65535"),
    );
    let whole = client.call("GET", &object_path, b"", Some(&keys), None, None);

    let ok = made.status == 200
        && put.status == 200
        && unsigned.status == 403
        && signed.status == 206
        && signed.body == expected
        && signed.content_range == format!("bytes {first}-{last}/{}", object.len())
        && bad_key.status == 403
        && changed.status == 403
        && whole.status == 200
        && whole.body == object;
    println!(
        "RESULT s3sign bucket={} object={} unsigned={}:{} signed={}:{} signed_bytes_equal={} \
         wrong_secret={}:{} range_changed={}:{} whole={}:{} empty_payload={} ok={}",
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
        EMPTY_SHA256 == hex(&sha256(b"")),
        ok
    );
    if !ok {
        std::process::exit(2);
    }
}
