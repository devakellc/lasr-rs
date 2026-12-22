//! The shared credentials and config files of AWS (IO-19, IO-21), parsed as
//! a function of their bytes, and the profile a run uses.
//!
//! The format is that of "Using shared config and credentials files to
//! globally configure AWS SDKs and tools" (AWS SDKs and Tools Reference
//! Guide). What that page leaves open follows the AWS command line, which
//! refuses a file it cannot parse: a line that is none of a comment, a
//! section or a setting, a setting before any section, and a setting given
//! twice in a section are errors, since what they would make of a user's
//! identity is a guess. Errors give the line's number and never its text,
//! which may hold a secret.

use std::collections::BTreeMap;
use std::fmt;

/// The most bytes read of a shared file.
pub const MAX_SHARED_FILE: usize = 1 << 20;

/// Which of the two shared files: they name their profiles differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedFile {
    /// `~/.aws/credentials`: every section is a profile, `[name]`.
    Credentials,
    /// `~/.aws/config`: a profile is `[default]` or `[profile name]`; other
    /// sections, such as `[sso-session name]`, are not profiles.
    Config,
}

/// A setting: its value, and the settings nested under it when it has none,
/// as `endpoint_url` under `s3 =`.
#[derive(Clone, Default, PartialEq, Eq)]
struct Setting {
    value: String,
    nested: BTreeMap<String, String>,
}

/// The settings of a section, by name in lower case.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Section {
    settings: BTreeMap<String, Setting>,
}

impl Section {
    /// The value of a setting, `None` when it is absent or empty.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.settings
            .get(name)
            .map(|setting| setting.value.as_str())
            .filter(|value| !value.is_empty())
    }

    /// The value of a setting nested under another, `None` when it is absent
    /// or empty.
    pub fn nested(&self, parent: &str, name: &str) -> Option<&str> {
        self.settings
            .get(parent)?
            .nested
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }

    /// The settings of this section, and those of `other` that it has not.
    #[cfg(feature = "remote")]
    pub(super) fn over(&self, other: &Self) -> Self {
        let mut settings = other.settings.clone();
        settings.extend(self.settings.clone());
        Self { settings }
    }

    /// The names of the settings that have a value, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.settings
            .iter()
            .filter(|(_, setting)| !setting.value.is_empty())
            .map(|(name, _)| name.as_str())
    }
}

/// Shows how many settings there are: their values may be secrets, and so
/// may a name in a file that is not what it should be.
impl fmt::Debug for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Section")
            .field("settings", &self.settings.len())
            .finish()
    }
}

/// The sections of a shared file that lasr-rs reads.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Sections {
    /// The profiles, by name.
    pub profiles: BTreeMap<String, Section>,
    /// The `[services name]` sections of a config file, by name.
    pub services: BTreeMap<String, Section>,
}

impl fmt::Debug for Sections {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sections")
            .field("profiles", &self.profiles.len())
            .field("services", &self.services.len())
            .finish()
    }
}

/// A line that cannot be read. Its text is not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// The line, counted from 1; 0 for the file as a whole.
    pub line: usize,
    /// What is wrong with it.
    pub reason: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            0 => f.write_str(self.reason),
            line => write!(f, "line {line} {}", self.reason),
        }
    }
}

impl std::error::Error for ParseError {}

/// What the lines after a section header belong to.
enum Target {
    /// Before the first header.
    None,
    /// A section that lasr-rs does not read; its settings are checked and
    /// dropped.
    Ignored(Section),
    Profile(String),
    Services(String),
}

/// Reads a shared file. It uses the bytes and nothing else, takes at most
/// [`MAX_SHARED_FILE`] of them, and allocates in proportion to them.
pub fn parse_shared_file(bytes: &[u8], file: SharedFile) -> Result<Sections, ParseError> {
    if bytes.len() > MAX_SHARED_FILE {
        return Err(ParseError {
            line: 0,
            reason: "it is longer than 1 MiB",
        });
    }
    // Editors of Windows write a byte-order mark.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut sections = Sections::default();
    let mut target = Target::None;
    // The setting last read and its indentation: a line indented further
    // continues it.
    let mut last: Option<(String, usize)> = None;
    // How the default profile of a config file is written, when it is there.
    let mut default: Option<bool> = None;

    for (index, line) in bytes.split(|&b| b == b'\n').enumerate() {
        let error = |reason| ParseError {
            line: index + 1,
            reason,
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let text = line.trim_ascii();
        // A comment may be in any encoding.
        if text.is_empty() || matches!(text[0], b'#' | b';') {
            continue;
        }
        let text = std::str::from_utf8(text).map_err(|_| error("is not UTF-8 text"))?;
        let indent = line.len() - line.trim_ascii_start().len();

        if let Some(rest) = text.strip_prefix('[') {
            let (name, after) = rest
                .split_once(']')
                .ok_or_else(|| error("starts a section with [ and has no ]"))?;
            let after = after.trim_start();
            if !(after.is_empty() || after.starts_with(['#', ';'])) {
                return Err(error("has text after the ] of a section"));
            }
            let name = name.trim();
            target = section(name, file);
            last = None;
            if file == SharedFile::Config
                && matches!(&target, Target::Profile(profile) if profile == "default")
                && *default.get_or_insert(name == "default") != (name == "default")
            {
                // The SDKs do not agree on which of the two counts.
                return Err(error(
                    "names the default profile in a second way: keep [default] or [profile default]",
                ));
            }
            match &target {
                Target::Profile(name) => {
                    sections.profiles.entry(name.clone()).or_default();
                }
                Target::Services(name) => {
                    sections.services.entry(name.clone()).or_default();
                }
                Target::None | Target::Ignored(_) => {}
            }
            continue;
        }

        let section = match &mut target {
            Target::None => return Err(error("is a setting before any section")),
            Target::Ignored(section) => Some(section),
            Target::Profile(name) => sections.profiles.get_mut(name),
            Target::Services(name) => sections.services.get_mut(name),
        };
        // The entry was made with the header.
        let Some(section) = section else { continue };

        if let Some((parent, parent_indent)) = &last
            && indent > *parent_indent
            && let Some(parent) = section.settings.get_mut(parent)
        {
            if parent.value.is_empty() {
                let (name, value) =
                    setting(text).ok_or_else(|| error("is neither a setting nor a section"))?;
                if parent.nested.insert(name, value).is_some() {
                    return Err(error("gives a setting a second time"));
                }
            } else {
                // The value goes on: with the line end that credentials
                // refuse.
                parent.value.push('\n');
                parent.value.push_str(text);
            }
            continue;
        }

        let (name, value) =
            setting(text).ok_or_else(|| error("is neither a setting nor a section"))?;
        last = Some((name.clone(), indent));
        let setting = Setting {
            value,
            nested: BTreeMap::new(),
        };
        if section.settings.insert(name, setting).is_some() {
            return Err(error("gives a setting of its section a second time"));
        }
    }
    Ok(sections)
}

/// What a section header names.
fn section(name: &str, file: SharedFile) -> Target {
    let named = |kind: &str| {
        let rest = name.strip_prefix(kind)?;
        let name = rest.trim_start();
        if name.len() == rest.len() || name.is_empty() {
            return None;
        }
        // The AWS command line writes a name with a space in quotes.
        let unquoted = ['"', '\'']
            .iter()
            .find_map(|&quote| name.strip_prefix(quote)?.strip_suffix(quote));
        Some(unquoted.unwrap_or(name).to_string())
    };
    match file {
        SharedFile::Credentials => Target::Profile(name.to_string()),
        SharedFile::Config if name == "default" => Target::Profile(name.to_string()),
        SharedFile::Config => {
            if let Some(profile) = named("profile") {
                Target::Profile(profile)
            } else if let Some(services) = named("services") {
                Target::Services(services)
            } else {
                Target::Ignored(Section::default())
            }
        }
    }
}

/// The name, in lower case, and the value of `name = value`; the command line
/// takes `:` for `=` too. A comment after the value starts with `#` or `;`
/// behind a space, which no key or token holds.
fn setting(text: &str) -> Option<(String, String)> {
    let (name, value) = text.split_once(['=', ':'])?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let comment = value
        .char_indices()
        .zip(value.chars().skip(1))
        .find(|((_, space), mark)| matches!(space, ' ' | '\t') && matches!(mark, '#' | ';'))
        .map_or(value.len(), |((at, _), _)| at);
    Some((
        name.to_ascii_lowercase(),
        value[..comment].trim().to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Sections {
        parse_shared_file(text.as_bytes(), SharedFile::Config).unwrap()
    }

    /// The examples of the page on the format of the files, read on
    /// 2026-12-22 at
    /// <https://docs.aws.amazon.com/sdkref/latest/guide/file-format.html>.
    #[test]
    fn the_documented_examples_are_read() {
        let sections = config(
            "[default]\n\
             #Full line comment, this text is ignored.\n\
             region = us-east-2\n\
             [profile test]\n\
             region = us-west-2\n\
             s3 =\n    max_concurrent_requests=10\n    max_queue_size=1000\n\
             [profile dev]\n\
             sso_session = my-sso\n\
             services = local-dynamodb\n\
             \n\
             [sso-session my-sso]\n\
             sso_region = us-east-1\n\
             [services local-dynamodb]\n\
             dynamodb = \n  endpoint_url = http://localhost:8000\n",
        );
        let names: Vec<&String> = sections.profiles.keys().collect();
        assert_eq!(names, ["default", "dev", "test"]);
        assert_eq!(
            sections.profiles["default"].get("region"),
            Some("us-east-2")
        );
        let test = &sections.profiles["test"];
        assert_eq!(test.get("region"), Some("us-west-2"));
        assert_eq!(test.nested("s3", "max_queue_size"), Some("1000"));
        assert_eq!(test.get("s3"), None);
        assert_eq!(test.names().collect::<Vec<_>>(), ["region"]);
        assert_eq!(sections.profiles["dev"].get("sso_session"), Some("my-sso"));
        assert_eq!(
            sections.services["local-dynamodb"].nested("dynamodb", "endpoint_url"),
            Some("http://localhost:8000")
        );
    }

    #[test]
    fn the_two_files_name_their_profiles_differently() {
        let text = "[default]\na=1\n[foo]\na=2\n[profile foo]\na=3\n[profile \"b c\"]\na=4\n";
        let credentials = parse_shared_file(text.as_bytes(), SharedFile::Credentials).unwrap();
        assert_eq!(credentials.profiles["foo"].get("a"), Some("2"));
        assert_eq!(credentials.profiles["profile foo"].get("a"), Some("3"));
        let config = config(text);
        assert_eq!(config.profiles["foo"].get("a"), Some("3"));
        assert_eq!(config.profiles["b c"].get("a"), Some("4"));
        assert_eq!(config.profiles.len(), 3);
    }

    #[test]
    fn what_editors_and_people_write_is_read() {
        let sections = config(
            "\u{feff}; a comment\r\n  [default]  # the default\r\n\
             \x20 AWS_Access_Key_Id=AKID\r\n\
             \x20 aws_secret_access_key = a+b/c=d#e;f:g  # a comment\r\n\
             \x20 region: eu-west-1\r\n\
             \x20 output =\r\n",
        );
        let default = &sections.profiles["default"];
        assert_eq!(default.get("aws_access_key_id"), Some("AKID"));
        assert_eq!(default.get("aws_secret_access_key"), Some("a+b/c=d#e;f:g"));
        assert_eq!(default.get("region"), Some("eu-west-1"));
        assert_eq!(default.get("output"), None);
        // The default profile in either form, not in both.
        for text in [
            "[default]\nregion = a\n[default]\noutput = b\n",
            "[profile default]\nregion = a\n",
        ] {
            assert_eq!(config(text).profiles["default"].get("region"), Some("a"));
        }
        let both = b"[default]\nregion = a\n[profile default]\noutput = b\n";
        let error = parse_shared_file(both, SharedFile::Config).unwrap_err();
        assert_eq!(error.line, 3);
        assert!(error.to_string().contains("[profile default]"), "{error}");
        let sections = parse_shared_file(both, SharedFile::Credentials).unwrap();
        assert_eq!(sections.profiles.len(), 2);
        // A comment in another encoding is no text to read.
        assert!(parse_shared_file(b"# caf\xe9\n[default]\n", SharedFile::Config).is_ok());
        assert_eq!(config(""), Sections::default());
        // A value that goes on keeps its line end, which no key may hold.
        let sections = config("[default]\naws_session_token = abc\n  def\n");
        assert_eq!(
            sections.profiles["default"].get("aws_session_token"),
            Some("abc\ndef")
        );
    }

    #[test]
    fn a_line_that_cannot_be_read_is_named_by_its_number_alone() {
        for (text, line) in [
            ("aws_secret_access_key = SECRET\n", 1),
            ("[default]\nSECRET\n", 2),
            ("[default\naws_secret_access_key = SECRET\n", 1),
            ("[default] SECRET\n", 1),
            ("[default]\n= SECRET\n", 2),
            ("[default]\na = 1\n\na = SECRET\n", 4),
            ("[default]\na = 1\n[default]\nA = SECRET\n", 4),
            ("[default]\ns3 =\n  SECRET\n", 3),
            ("[default]\ns3 =\n  a = 1\n  a = SECRET\n", 4),
            ("[other]\nSECRET\n", 2),
        ] {
            let error = parse_shared_file(text.as_bytes(), SharedFile::Config).unwrap_err();
            assert_eq!(error.line, line, "{text}");
            assert!(error.to_string().starts_with(&format!("line {line} ")));
            assert!(!format!("{error} {error:?}").contains("SECRET"), "{text}");
        }
        let error = parse_shared_file(b"[default]\na = \xe9\n", SharedFile::Config).unwrap_err();
        assert_eq!(error.line, 2);
        let long = vec![b'\n'; MAX_SHARED_FILE + 1];
        let error = parse_shared_file(&long, SharedFile::Config).unwrap_err();
        assert_eq!(error.to_string(), "it is longer than 1 MiB");
    }

    #[test]
    fn debug_shows_no_setting() {
        let sections = config("[profile SECRET]\naws_secret_access_key = SECRET\nSECRET = 1\n");
        let shown = format!("{sections:?} {:?}", sections.profiles["SECRET"]);
        assert!(!shown.contains("SECRET"), "{shown}");
    }
}
