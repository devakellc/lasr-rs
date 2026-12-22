//! AWS Signature Version 4 in the `Authorization` header (IO-18), as a
//! function of the parts of a request, the credentials, the region and the
//! time, all plain values: "Signature Calculations for the Authorization
//! Header: Transferring Payload in a Single Chunk", Amazon S3.
//!
//! A path is encoded once and never normalised, as S3 asks: other AWS
//! services encode it twice and remove its dot segments. No presigned URL
//! and no payload in chunks, which no request of this engine needs.

use std::fmt;
use std::time::SystemTime;

use super::credentials::Credentials;
use super::hash::{hex, hmac_sha256, sha256};
use super::time::amz_date;

/// The SHA-256 of an empty payload, which every request of this engine has.
pub(super) const EMPTY_PAYLOAD: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// The request to sign.
pub(super) struct Parts<'a> {
    /// `GET`.
    pub(super) method: &'a str,
    /// The path, not encoded, starting with `/`.
    pub(super) path: &'a str,
    /// The parameters of the query string, not encoded, in any order.
    pub(super) query: &'a [(&'a str, &'a str)],
    /// The headers to sign, each name once and in any case, `Host` and
    /// `x-amz-date` among them.
    pub(super) headers: &'a [(&'a str, &'a str)],
    /// The SHA-256 of the payload in hexadecimal.
    pub(super) payload: &'a str,
}

/// A signature and what it was computed from. The canonical request holds the
/// session token, so nothing of it is printed.
pub(super) struct Signature {
    #[cfg_attr(not(test), allow(dead_code))]
    canonical_request: String,
    #[cfg_attr(not(test), allow(dead_code))]
    string_to_sign: String,
    signature: String,
    credential: String,
    signed_headers: String,
}

impl Signature {
    /// The value of the `Authorization` header.
    pub(super) fn authorization(&self) -> String {
        format!(
            "AWS4-HMAC-SHA256 Credential={}, SignedHeaders={}, Signature={}",
            self.credential, self.signed_headers, self.signature
        )
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signature").finish_non_exhaustive()
    }
}

/// Signs `parts` for `service` in `region` at `time`.
pub(super) fn sign(
    parts: &Parts<'_>,
    credentials: &Credentials,
    region: &str,
    service: &str,
    time: SystemTime,
) -> Signature {
    let mut query: Vec<(String, String)> = parts
        .query
        .iter()
        .map(|(name, value)| (uri_encode(name, false), uri_encode(value, false)))
        .collect();
    query.sort();
    let query: Vec<String> = query
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();

    let mut headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(name, value)| {
            // Trimmed, and runs of spaces within the value made one.
            let value: Vec<&str> = value.split_whitespace().collect();
            (name.to_ascii_lowercase(), value.join(" "))
        })
        .collect();
    headers.sort();
    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let names: Vec<&str> = headers.iter().map(|(name, _)| name.as_str()).collect();
    let signed_headers = names.join(";");

    let canonical_request = format!(
        "{}\n{}\n{}\n{canonical_headers}\n{signed_headers}\n{}",
        parts.method,
        uri_encode(parts.path, true),
        query.join("&"),
        parts.payload
    );
    let timestamp = amz_date(time);
    let date = &timestamp[..8];
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
        hex(&sha256(canonical_request.as_bytes()))
    );
    let secret = format!("AWS4{}", credentials.secret_access_key());
    let key = [date, region, service, "aws4_request"]
        .iter()
        .fold(secret.into_bytes(), |key, part| {
            hmac_sha256(&key, part.as_bytes()).to_vec()
        });
    Signature {
        signature: hex(&hmac_sha256(&key, string_to_sign.as_bytes())),
        credential: format!("{}/{scope}", credentials.access_key_id()),
        canonical_request,
        string_to_sign,
        signed_headers,
    }
}

/// The encoding of URIs of Signature Version 4: every byte but the
/// unreserved characters of RFC 3986 becomes `%` and two upper-case
/// hexadecimal digits; `/` is kept in the name of an object.
pub(super) fn uri_encode(text: &str, keep_slash: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b'/' if keep_slash => out.push('/'),
            _ => {
                out.push('%');
                out.push(char::from(HEX[usize::from(b >> 4)]));
                out.push(char::from(HEX[usize::from(b & 15)]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    /// The examples of the S3 documentation, "Signature Calculations for the
    /// Authorization Header: Transferring Payload in a Single Chunk (AWS
    /// Signature Version 4)", section "Examples: Signature Calculations",
    /// read on 2026-12-22 at
    /// <https://docs.aws.amazon.com/AmazonS3/latest/developerguide/sig-v4-header-based-auth.html>,
    /// with their keys, time, region and bucket.
    struct Example {
        method: &'static str,
        path: &'static str,
        query: &'static [(&'static str, &'static str)],
        headers: &'static [(&'static str, &'static str)],
        payload: &'static str,
        canonical_request: &'static str,
        /// The SHA-256 of the canonical request, the last line of the string
        /// to sign.
        digest: &'static str,
        signature: &'static str,
    }

    const HOST: (&str, &str) = ("Host", "examplebucket.s3.amazonaws.com");
    const DATE: (&str, &str) = ("x-amz-date", "20130524T000000Z");
    const EMPTY: (&str, &str) = ("x-amz-content-sha256", EMPTY_PAYLOAD);
    const WELCOME: &str = "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072";

    const S3_EXAMPLES: [Example; 4] = [
        // "Example: GET Object", with a range.
        Example {
            method: "GET",
            path: "/test.txt",
            query: &[],
            headers: &[HOST, ("Range", "bytes=0-9"), EMPTY, DATE],
            payload: EMPTY_PAYLOAD,
            canonical_request: "GET\n\
                /test.txt\n\
                \n\
                host:examplebucket.s3.amazonaws.com\n\
                range:bytes=0-9\n\
                x-amz-content-sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
                x-amz-date:20130524T000000Z\n\
                \n\
                host;range;x-amz-content-sha256;x-amz-date\n\
                e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            digest: "7344ae5b7ee6c3e7e6b0fe0640412a37625d1fbfff95c48bbb2dc43964946972",
            signature: "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
        },
        // "Example: PUT Object", whose path needs encoding.
        Example {
            method: "PUT",
            path: "/test$file.text",
            query: &[],
            headers: &[
                HOST,
                ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
                DATE,
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
                ("x-amz-content-sha256", WELCOME),
            ],
            payload: WELCOME,
            canonical_request: "PUT\n\
                /test%24file.text\n\
                \n\
                date:Fri, 24 May 2013 00:00:00 GMT\n\
                host:examplebucket.s3.amazonaws.com\n\
                x-amz-content-sha256:44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072\n\
                x-amz-date:20130524T000000Z\n\
                x-amz-storage-class:REDUCED_REDUNDANCY\n\
                \n\
                date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class\n\
                44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072",
            digest: "9e0e90d9c76de8fa5b200d8c849cd5b8dc7a3be3951ddb7f6a76b4158342019d",
            signature: "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
        },
        // "Example: GET Bucket Lifecycle", a parameter without a value.
        Example {
            method: "GET",
            path: "/",
            query: &[("lifecycle", "")],
            headers: &[HOST, DATE, EMPTY],
            payload: EMPTY_PAYLOAD,
            canonical_request: "GET\n\
                /\n\
                lifecycle=\n\
                host:examplebucket.s3.amazonaws.com\n\
                x-amz-content-sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
                x-amz-date:20130524T000000Z\n\
                \n\
                host;x-amz-content-sha256;x-amz-date\n\
                e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            digest: "9766c798316ff2757b517bc739a67f6213b4ab36dd5da2f94eaebf79c77395ca",
            signature: "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
        },
        // "Example: Get Bucket (List Objects)", two parameters, given here
        // in the other order.
        Example {
            method: "GET",
            path: "/",
            query: &[("prefix", "J"), ("max-keys", "2")],
            headers: &[HOST, DATE, EMPTY],
            payload: EMPTY_PAYLOAD,
            canonical_request: "GET\n\
                /\n\
                max-keys=2&prefix=J\n\
                host:examplebucket.s3.amazonaws.com\n\
                x-amz-content-sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
                x-amz-date:20130524T000000Z\n\
                \n\
                host;x-amz-content-sha256;x-amz-date\n\
                e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            digest: "df57d21db20da04d7fa30298dd4488ba3a2b47ca3a489c74750e0f1e7df1b9b7",
            signature: "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
        },
    ];

    #[test]
    fn the_examples_of_the_s3_documentation_pass() {
        let credentials = Credentials::new(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            None,
            None,
        )
        .unwrap();
        // The payload of the PUT, as the page gives it.
        assert_eq!(hex(&sha256(b"Welcome to Amazon S3.")), WELCOME);
        assert_eq!(hex(&sha256(b"")), EMPTY_PAYLOAD);
        let time = UNIX_EPOCH + Duration::from_secs(1_369_353_600);
        for example in &S3_EXAMPLES {
            let signature = sign(
                &Parts {
                    method: example.method,
                    path: example.path,
                    query: example.query,
                    headers: example.headers,
                    payload: example.payload,
                },
                &credentials,
                "us-east-1",
                "s3",
                time,
            );
            assert_eq!(signature.canonical_request, example.canonical_request);
            assert_eq!(
                signature.string_to_sign,
                format!(
                    "AWS4-HMAC-SHA256\n20130524T000000Z\n\
                     20130524/us-east-1/s3/aws4_request\n{}",
                    example.digest
                )
            );
            assert_eq!(signature.signature, example.signature);
            // The page writes no space after the commas; with one is the form
            // of the test suite below, and AWS takes both.
            assert_eq!(
                signature.authorization().replace(", ", ","),
                format!(
                    "AWS4-HMAC-SHA256 \
                     Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,\
                     SignedHeaders={},Signature={}",
                    signature.signed_headers, example.signature
                )
            );
        }
    }

    /// Cases of the test suite of Signature Version 4 that AWS publishes with
    /// its C library, read on 2026-12-22 at
    /// <https://github.com/awslabs/aws-c-auth/tree/main/tests/aws-signing-test-suite/v4>
    /// (`context.json`, `request.txt`, `header-canonical-request.txt`,
    /// `header-string-to-sign.txt`, `header-signature.txt` of each): the S3
    /// page has no example with a session token.
    #[test]
    fn cases_of_the_aws_test_suite_pass() {
        const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
        const TOKEN: &str = "6e86291e8372ff2a2260956d9b8aae1d763fbf315fa00fa31553b73ebf194267";
        const STS_TOKEN: &str = "AQoDYXdzEPT//////////wEXAMPLEtc764bNrC9SAPBSM22wDOk4x4HIZ8j4FZ\
             TwdQWLWsKWHGBuFqwAeMicRXmxfpSPfIeoIYRqTflfKD8YUuwthAx7mSEI/qkPpKPi/kMcGdQrmGdee\
             hM4IC1NtBmUpp2wUE8phUZampKsburEDy0KPkyQDYwT7WZ0wq5VSXDvp75YU9HFvlRd8Tx6q6fE8YQc\
             HNVXAkiY9q6d+xo0rKwT38xVqr7ZD0u0iPPkUL64lIZbqBAz+scqKmlzm8FDrypNC9Yjc8fPOLn9FX9\
             KSYvKTr4rvx3iSIlTJabIQwj2ICCR/oLxBA==";
        // Name, method, path, token, digest of the canonical request,
        // signature.
        let cases = [
            (
                "get-vanilla",
                "GET",
                "/",
                None,
                "bb579772317eb040ac9ed261061d46c1f17a8133879d6129b6e1c25292927e63",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
            (
                "get-vanilla-with-session-token",
                "GET",
                "/",
                Some(TOKEN),
                "067b36aa60031588cea4a4cde1f21215227a047690c72247f1d70b32fbbfad2b",
                "07ec1639c89043aa0e3e2de82b96708f198cceab042d4a97044c66dd9f74e7f8",
            ),
            (
                "post-sts-header-before",
                "POST",
                "/",
                Some(STS_TOKEN),
                "c237e1b440d4c63c32ca95b5b99481081cb7b13c7e40434868e71567c1a882f6",
                "85d96828115b5dc0cfc3bd16ad9e210dd772bbebba041836c64533a82be05ead",
            ),
            (
                "get-utf8",
                "GET",
                "/\u{1234}",
                None,
                "2a0a97d02205e45ce2e994789806b19270cfbbb0921b278ccf58f5249ac42102",
                "8318018e0b0f223aa2bbf98705b62bb787dc9c0e678f255a891fd03141be5d85",
            ),
            (
                "get-space-unnormalized",
                "GET",
                "/example space/",
                None,
                "63ee75631ed7234ae61b5f736dfc7754cdccfedbff4b5128a915706ee9390d86",
                "652487583200325589f1fba4c7e578f72c47cb61beeca81406b39ddec1366741",
            ),
        ];
        let time = UNIX_EPOCH + Duration::from_secs(1_440_938_160);
        for (name, method, path, token, digest, expected) in cases {
            let credentials = Credentials::new("AKIDEXAMPLE", SECRET, token, None).unwrap();
            let mut headers = vec![
                ("Host", "example.amazonaws.com"),
                ("X-Amz-Date", "20150830T123600Z"),
            ];
            headers.extend(token.map(|token| ("X-Amz-Security-Token", token)));
            let signature = sign(
                &Parts {
                    method,
                    path,
                    query: &[],
                    headers: &headers,
                    payload: EMPTY_PAYLOAD,
                },
                &credentials,
                "us-east-1",
                "service",
                time,
            );
            assert_eq!(
                signature.string_to_sign,
                format!(
                    "AWS4-HMAC-SHA256\n20150830T123600Z\n\
                     20150830/us-east-1/service/aws4_request\n{digest}"
                ),
                "{name}"
            );
            let names = if token.is_some() {
                "host;x-amz-date;x-amz-security-token"
            } else {
                "host;x-amz-date"
            };
            assert_eq!(
                signature.authorization(),
                format!(
                    "AWS4-HMAC-SHA256 \
                     Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
                     SignedHeaders={names}, Signature={expected}"
                ),
                "{name}"
            );
            assert_eq!(format!("{signature:?}"), "Signature { .. }");
        }
    }

    #[test]
    fn paths_are_encoded_once_and_not_normalised() {
        assert_eq!(uri_encode("/a b/c+d/e~f$", true), "/a%20b/c%2Bd/e~f%24");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        assert_eq!(uri_encode("/a//b/../c/./", true), "/a//b/../c/./");
        assert_eq!(
            uri_encode("/%20@?#\u{e9}\n", true),
            "/%2520%40%3F%23%C3%A9%0A"
        );
    }
}
