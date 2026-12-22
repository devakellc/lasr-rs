//! The name of a region (IO-21), checked: it becomes part of the host that a
//! signed request is sent to and of its signature, and it may come from a
//! server.

/// The region that signs a request whose region is not known: that of S3's
/// global endpoint, and the one MinIO and other stores take.
#[cfg(feature = "remote")]
const DEFAULT_REGION: &str = "us-east-1";

/// The name of a region.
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

    /// Whether it is written as AWS writes its regions, words of lower-case
    /// letters and digits joined by hyphens, the first of letters. Only such a
    /// name that a server gives is shown: a server that sends back a key or a
    /// token as a region does not put it in a message.
    #[cfg(feature = "remote")]
    pub(super) fn is_usual(&self) -> bool {
        let mut words = self.0.split('-');
        let first = words.next().unwrap_or_default();
        let more: Vec<&str> = words.collect();
        let made_of = |word: &str, of: fn(u8) -> bool| !word.is_empty() && word.bytes().all(of);
        self.0.len() <= 24
            && made_of(first, |b| b.is_ascii_lowercase())
            && (1..=4).contains(&more.len())
            && more
                .iter()
                .all(|word| made_of(word, |b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    }

    /// The name, for a message, when it is written as a region of AWS.
    #[cfg(feature = "remote")]
    pub(crate) fn shown(&self) -> Option<String> {
        self.is_usual().then(|| self.0.clone())
    }

    /// `aws-global`, the name AWS gives to S3's endpoint without a region: it
    /// says that the region of a bucket is not known.
    #[cfg(feature = "remote")]
    pub(super) fn is_global(&self) -> bool {
        self.0 == "aws-global"
    }

    /// The region that `region` signs for.
    #[cfg(feature = "remote")]
    pub(super) fn to_sign(region: Option<&Self>) -> &str {
        region
            .filter(|region| !region.is_global())
            .map_or(DEFAULT_REGION, Self::name)
    }
}

#[cfg(all(test, feature = "remote"))]
mod tests {
    use super::*;

    #[test]
    fn usual_names_are_those_of_aws() {
        for name in [
            "us-east-1",
            "eu-west-3",
            "us-gov-west-1",
            "cn-northwest-1",
            "eusc-de-east-1",
        ] {
            assert!(Region::parse(name).unwrap().is_usual(), "{name}");
        }
        for name in [
            "auto",
            "RegionOne",
            "AKIAIOSFODNN7EXAMPLE",
            "us-east-",
            "-us-east",
            "a_b-c",
            "us-east-1-wjalrxutnfemik7mdeng",
        ] {
            assert!(!Region::parse(name).unwrap().is_usual(), "{name}");
        }
    }
}
