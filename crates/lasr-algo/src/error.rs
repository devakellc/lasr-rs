//! The errors of the parsers of this crate. Each names the text at fault,
//! shortened, so that a message is one short line whatever the text.

use std::fmt;

use crate::number;

/// The most characters of a text that a message quotes.
const QUOTED: usize = 60;

/// Why a filter or a metric cannot be parsed. The texts it holds are pieces
/// of what was parsed, shortened, the characters that act on a terminal escaped.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A condition without operator (FX-1).
    NoOperator {
        /// The condition.
        condition: String,
    },
    /// A condition without attribute before its operator.
    NoAttribute {
        /// The condition.
        condition: String,
    },
    /// A condition whose text before the operator holds another operator, or
    /// a character of one (D124).
    NotAnAttribute {
        /// The condition.
        condition: String,
        /// The text before the operator.
        attribute: String,
    },
    /// A condition whose operator takes another number of values.
    ValueCount {
        /// The condition.
        condition: String,
        /// The operator.
        operator: &'static str,
        /// How many values it takes, in words.
        expected: &'static str,
    },
    /// A value of a condition that is not a number.
    Value {
        /// The condition.
        condition: String,
        /// The value.
        value: String,
    },
    /// A reader flag that is not among those supported (FX-9).
    UnsupportedFlag {
        /// The flag.
        flag: String,
        /// Why, for the flags that FX-9 names.
        reason: Option<&'static str>,
    },
    /// A reader flag whose arguments are not those it takes.
    FlagArgument {
        /// The flag.
        flag: &'static str,
        /// What it takes, in words.
        expected: &'static str,
        /// The argument at fault; `None` when one is missing.
        found: Option<String>,
    },
    /// A reader flag on a stage that is not the reader (FX-5).
    FlagOnStage {
        /// The flag.
        flag: String,
    },
    /// A filter that starts with `head` and is not `head n` (FX-16).
    Head {
        /// The filter.
        filter: String,
    },
    /// `head n` on a stage that is not the reader (FX-16).
    HeadOnStage {
        /// The filter.
        filter: String,
    },
    /// `head n` or `-depth N` given more than once.
    Repeated {
        /// Which of them.
        what: &'static str,
    },
    /// A metric without function, or with one that is not known (FX-10).
    Function {
        /// The name of the metric.
        metric: String,
        /// The function.
        function: String,
    },
    /// A metric whose function takes a number and has none (FX-11).
    Parameter {
        /// The name of the metric.
        metric: String,
    },
    /// A percentile below 0 or above 100 (FX-11).
    Percentile {
        /// The name of the metric.
        metric: String,
    },
    /// A metric without attribute before its underscore.
    NoMetricAttribute {
        /// The name of the metric.
        metric: String,
    },
}

/// Whether a character acts on a terminal rather than shows: a control
/// character, a line or paragraph separator, or one that changes the direction
/// of the text (Unicode's `Bidi_Control`), with which a name passes for
/// another. The one definition of them for every message and report (CL-2).
pub fn acts(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// `text` for a message: at most [`QUOTED`] characters, those of the escapes
/// of the characters that act on a terminal included, and `…` when it is cut.
/// Every message on a pipeline shows its names so.
pub fn quote(text: &str) -> String {
    let mut out = String::new();
    let mut length = 0;
    for c in text.chars() {
        let escaped = acts(c).then(|| c.escape_default());
        length += escaped.as_ref().map_or(1, ExactSizeIterator::len);
        if length > QUOTED {
            out.push('…');
            break;
        }
        match escaped {
            Some(escaped) => out.extend(escaped),
            None => out.push(c),
        }
    }
    out
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOperator { condition } => write!(
                f,
                "the filter '{condition}' has no operator: a condition is 'attribute operator \
                 values', with one of ==, !=, >, >=, <, <=, %in%, %out%, %between% and %outside%"
            ),
            Self::NoAttribute { condition } => {
                write!(
                    f,
                    "the filter '{condition}' has no attribute before its operator"
                )
            }
            Self::NotAnAttribute {
                condition,
                attribute,
            } => write!(
                f,
                "the filter '{condition}' is not a condition: an attribute there cannot hold <, \
                 >, =, !, & or another operator, as '{attribute}' does; give several conditions \
                 as several filters, and write the operators as ==, !=, >= and <="
            ),
            Self::ValueCount {
                condition,
                operator,
                expected,
            } => write!(
                f,
                "the filter '{condition}' is not a condition: {operator} takes {expected}, \
                 separated by single spaces"
            ),
            Self::Value { condition, value } => write!(
                f,
                "the filter '{condition}' is not a condition: '{value}' is not {}; give several \
                 conditions as several filters",
                number::KIND
            ),
            Self::UnsupportedFlag { flag, reason } => {
                write!(f, "the reader flag '{flag}' is not supported")?;
                match reason {
                    Some(reason) => write!(f, ": {reason}"),
                    None => Ok(()),
                }
            }
            Self::FlagArgument {
                flag,
                expected,
                found,
            } => {
                write!(f, "the reader flag '{flag}' takes {expected}")?;
                match found {
                    Some(found) => write!(f, ", not '{found}'"),
                    None => write!(f, ", and one is missing"),
                }
            }
            Self::FlagOnStage { flag } => write!(
                f,
                "'{flag}' is a flag of the reader: another stage takes conditions, such as \
                 'ReturnNumber == 1'"
            ),
            Self::Head { filter } => write!(
                f,
                "invalid filter '{filter}': expected 'head n', with n a whole number above 0"
            ),
            Self::HeadOnStage { filter } => write!(
                f,
                "'{filter}' is a filter of the reader: another stage takes conditions only"
            ),
            Self::Repeated { what } => {
                write!(f, "'{what}' is given more than once in the filter")
            }
            Self::Function { metric, function } => write!(
                f,
                "invalid metric '{metric}': '{function}' is none of max, min, mean, median, sd, \
                 cv, sum, count, mode, skew, kurt, p and above, the last two followed by a number"
            ),
            Self::Parameter { metric } => write!(
                f,
                "invalid metric '{metric}': its function takes a decimal number, and nothing \
                 after it"
            ),
            Self::Percentile { metric } => write!(
                f,
                "invalid metric '{metric}': a percentile lies between 0 and 100"
            ),
            Self::NoMetricAttribute { metric } => {
                write!(
                    f,
                    "invalid metric '{metric}': no attribute before its underscore"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_text_is_short_and_printable() {
        assert_eq!(quote("Z > 5"), "Z > 5");
        assert_eq!(quote("a\tb\n"), "a\\tb\\n");
        // It shows what follows it from right to left.
        assert_eq!(quote("Z\u{202e} > 5\u{2028}"), "Z\\u{202e} > 5\\u{2028}");
        for c in [
            '\u{61c}', '\u{200e}', '\u{200f}', '\u{2029}', '\u{2066}', '\u{2069}',
        ] {
            assert_eq!(quote(&c.to_string()), c.escape_default().to_string());
        }
        let long = "é".repeat(100);
        assert_eq!(quote(&long).chars().count(), QUOTED + 1);
        assert!(quote(&"x".repeat(QUOTED)).ends_with('x'));
        // Found by the fuzz target: an escape is several characters.
        assert_eq!(quote(&"\0".repeat(100)), "\\u{0}".repeat(12) + "…");
    }
}
