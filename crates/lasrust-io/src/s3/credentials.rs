//! Credentials, and the JSON in which the credential endpoints give them.

use std::fmt;
use std::time::SystemTime;

use serde_json::Value;

use super::time::parse_iso8601;

/// The most bytes read of what a credential endpoint or a token file gives.
/// An answer with credentials holds about 1.5 KB.
pub const MAX_ANSWER: usize = 64 << 10;

/// What the EC2 metadata service answers as `Code` instead of `Success`, for
/// messages.
const CODES: [&str; 3] = [
    "AssumeRoleUnauthorizedAccess",
    "Failed",
    "InstanceProfileNotFound",
];

/// Keys that sign requests, and until when. Nothing prints them: `Debug`
/// says only what kind of credentials they are, and nothing of them has a
/// `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expires: Option<SystemTime>,
}

impl Credentials {
    /// Credentials from their parts. The access key and the token are sent in
    /// headers: characters other than visible ASCII make them invalid, and so
    /// does a comma in the key, which would end it there. The secret is never
    /// sent; only a control character, the end of a line left by a copy, is
    /// refused in it. The error says what is wrong and shows nothing of the
    /// values.
    pub fn new(
        access_key_id: &str,
        secret_access_key: &str,
        session_token: Option<&str>,
        expires: Option<SystemTime>,
    ) -> Result<Self, &'static str> {
        if access_key_id.is_empty() {
            return Err("the access key ID is empty");
        }
        if !is_visible(access_key_id) || access_key_id.contains(',') {
            return Err("the access key ID holds a character that no access key ID has");
        }
        if secret_access_key.is_empty() {
            return Err("the secret access key is empty");
        }
        if secret_access_key.chars().any(char::is_control) {
            return Err("the secret access key holds a control character, such as a line end");
        }
        if session_token.is_some_and(|token| token.is_empty() || !is_visible(token)) {
            return Err("the session token is empty or holds a character that no token has");
        }
        Ok(Self {
            access_key_id: access_key_id.to_string(),
            secret_access_key: secret_access_key.to_string(),
            session_token: session_token.map(str::to_string),
            expires,
        })
    }

    /// The access key ID. Sent with every request, never to be printed.
    pub fn access_key_id(&self) -> &str {
        &self.access_key_id
    }

    /// The secret access key. Never to be sent or printed.
    pub fn secret_access_key(&self) -> &str {
        &self.secret_access_key
    }

    /// The session token of temporary credentials. Never to be printed.
    pub fn session_token(&self) -> Option<&str> {
        self.session_token.as_deref()
    }

    /// When the credentials stop working, for those that say so.
    pub fn expires(&self) -> Option<SystemTime> {
        self.expires
    }
}

/// Shows whether there is a token and when the credentials expire, and none
/// of the values.
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("temporary", &self.session_token.is_some())
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// Whether `text` holds visible ASCII characters only, so that it can be the
/// value of a header and cannot end it.
pub(super) fn is_visible(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_graphic())
}

/// Reads the JSON in which the container endpoint and the EC2 metadata
/// service give credentials: an object with `AccessKeyId`,
/// `SecretAccessKey`, `Token` and `Expiration`, and from EC2 a `Code` that
/// says `Success`. Without `Expiration` the credentials do not expire.
///
/// It uses the bytes and nothing else, takes at most [`MAX_ANSWER`] of them,
/// and its error, in fixed words, shows nothing of them: a `Code` is named
/// when it is one that the metadata service is known to give.
pub fn parse_credentials(bytes: &[u8]) -> Result<Credentials, String> {
    if bytes.len() > MAX_ANSWER {
        return Err(format!("the answer is longer than {MAX_ANSWER} bytes"));
    }
    // The error of the parser is not shown: it is about secret bytes.
    let Ok(Value::Object(answer)) = serde_json::from_slice(bytes) else {
        return Err("the answer is not a JSON object".to_string());
    };
    let text = |name: &str| match answer.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(format!("the {name} of the answer is not a string")),
    };
    if let Some(code) = text("Code")?
        && code != "Success"
    {
        return Err(if CODES.contains(&code) {
            format!("the answer says {code} instead of Success")
        } else {
            "the answer does not say Success".to_string()
        });
    }
    let required = |name: &str| text(name)?.ok_or_else(|| format!("the answer has no {name}"));
    let expires = match text("Expiration")? {
        None => None,
        Some(time) => Some(
            parse_iso8601(time)
                .ok_or_else(|| "the Expiration of the answer is not a time".to_string())?,
        ),
    };
    Credentials::new(
        required("AccessKeyId")?,
        required("SecretAccessKey")?,
        text("Token")?.filter(|token| !token.is_empty()),
        expires,
    )
    .map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    /// The answer shown by "Retrieve security credentials from instance
    /// metadata", Amazon EC2 User Guide, read on 2026-12-22 at
    /// <https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/instance-metadata-security-credentials.html>.
    const DOCUMENTED: &str = r#"{
  "Code" : "Success",
  "LastUpdated" : "2012-04-26T16:39:16Z",
  "Type" : "AWS-HMAC",
  "AccessKeyId" : "ASIAIOSFODNN7EXAMPLE",
  "SecretAccessKey" : "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
  "Token" : "token",
  "Expiration" : "2017-05-17T15:09:54Z"
}"#;

    #[test]
    fn the_documented_answer_is_read() {
        let credentials = parse_credentials(DOCUMENTED.as_bytes()).unwrap();
        assert_eq!(credentials.access_key_id(), "ASIAIOSFODNN7EXAMPLE");
        assert_eq!(
            credentials.secret_access_key(),
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        );
        assert_eq!(credentials.session_token(), Some("token"));
        assert_eq!(
            credentials.expires(),
            Some(UNIX_EPOCH + Duration::from_secs(1_495_033_794))
        );
    }

    #[test]
    fn what_is_missing_or_wrong_is_named_without_its_value() {
        let cases = [
            ("", "not a JSON object"),
            ("[]", "not a JSON object"),
            ("{\"AccessKeyId\": \"SECRET", "not a JSON object"),
            ("{}", "no AccessKeyId"),
            (r#"{"AccessKeyId":"SECRET"}"#, "no SecretAccessKey"),
            (
                r#"{"AccessKeyId":["SECRET"]}"#,
                "AccessKeyId of the answer is not a string",
            ),
            (
                r#"{"AccessKeyId":"","SecretAccessKey":"SECRET"}"#,
                "access key ID is empty",
            ),
            (
                r#"{"AccessKeyId":"A\r\nSECRET","SecretAccessKey":"S"}"#,
                "no access key ID has",
            ),
            (
                r#"{"AccessKeyId":"A,SECRET","SecretAccessKey":"S"}"#,
                "no access key ID has",
            ),
            (
                r#"{"AccessKeyId":"A","SecretAccessKey":"SECRET\n"}"#,
                "control character",
            ),
            (
                r#"{"AccessKeyId":"A","SecretAccessKey":"S","Token":"SECRET\nx"}"#,
                "session token",
            ),
            (
                r#"{"AccessKeyId":"A","SecretAccessKey":"S","Expiration":"SECRET"}"#,
                "Expiration of the answer is not a time",
            ),
            (
                r#"{"Code":"AssumeRoleUnauthorizedAccess"}"#,
                "says AssumeRoleUnauthorizedAccess",
            ),
            (r#"{"Code":"SECRET"}"#, "does not say Success"),
        ];
        for (json, expected) in cases {
            let error = parse_credentials(json.as_bytes()).unwrap_err();
            assert!(error.contains(expected), "{json}: {error}");
            assert!(!error.contains("SECRET"), "{json}: {error}");
        }
        let long = vec![b' '; MAX_ANSWER + 1];
        assert!(parse_credentials(&long).unwrap_err().contains("longer"));
    }

    #[test]
    fn a_token_and_an_expiration_may_be_absent() {
        for json in [
            r#"{"AccessKeyId":"A","SecretAccessKey":"S"}"#,
            r#"{"AccessKeyId":"A","SecretAccessKey":"S","Token":null,"Expiration":null}"#,
            r#"{"AccessKeyId":"A","SecretAccessKey":"S","Token":""}"#,
        ] {
            let credentials = parse_credentials(json.as_bytes()).unwrap();
            assert_eq!(credentials.session_token(), None);
            assert_eq!(credentials.expires(), None);
        }
    }

    #[test]
    fn debug_shows_no_value() {
        let credentials =
            Credentials::new("SECRETID", "SECRETKEY", Some("SECRETTOKEN"), None).unwrap();
        let shown = format!("{credentials:?}");
        assert!(shown.contains("temporary: true"), "{shown}");
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}
