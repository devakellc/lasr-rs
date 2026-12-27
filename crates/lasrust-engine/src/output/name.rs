//! The names of outputs, with their tags (EN-34).

use std::ops::Range;
use std::path::Path;

use lasrust_core::BoundingBox;
use lasrust_io::Location;
use lasrust_io::geojson::VectorFormat;

use super::{OutputError, shown};
use crate::printable;

/// What the names of files are on a system. Given as a value, so that the
/// rules of every system are tested on each.
#[derive(Clone, Copy, Debug)]
pub(super) struct System {
    /// Two names that differ in the case of their letters are one file, as they
    /// are on the disks that macOS and Windows format unless told otherwise.
    pub folds_case: bool,
    /// The separators, the characters and the names of Windows.
    pub windows: bool,
}

impl System {
    pub const HERE: Self = Self {
        folds_case: cfg!(any(windows, target_os = "macos")),
        windows: cfg!(windows),
    };

    fn is_separator(self, c: char) -> bool {
        c == '/' || (self.windows && c == '\\')
    }

    /// What stops a file or a directory from having this name.
    fn refusal(self, component: &str) -> Option<&'static str> {
        if component.contains('\0') {
            return Some("a name cannot hold a NUL character");
        }
        if !self.windows || matches!(component, "" | "." | "..") {
            return None;
        }
        let refused = |c: char| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*');
        if component.contains(refused) {
            return Some("Windows allows none of < > : \" | ? * and no control character in it");
        }
        if component.ends_with(['.', ' ']) {
            // Windows drops them, so that the file would have another name.
            return Some("on Windows a name cannot end with a dot or a space");
        }
        let stem = component.split('.').next().unwrap_or_default().trim_end();
        let device = |name: &str| stem.eq_ignore_ascii_case(name);
        let numbered = stem.len() == 4
            && stem.is_char_boundary(3)
            && ["COM", "LPT"]
                .iter()
                .any(|n| stem[..3].eq_ignore_ascii_case(n))
            && stem.ends_with(|c: char| c.is_ascii_digit());
        if numbered || ["CON", "PRN", "AUX", "NUL"].into_iter().any(device) {
            return Some("a part of it is the name of a device of Windows");
        }
        None
    }
}

/// What the tags of an output name stand for in one chunk.
#[derive(Clone, Copy, Debug)]
pub struct ChunkTags<'a> {
    /// The index of the chunk, for messages.
    pub index: usize,
    /// Its name (DM-17 to DM-19).
    pub name: &'a str,
    /// The box of its core region: of a disc, the box around it, also where the
    /// disc leaves the box of the catalog.
    pub core: BoundingBox,
}

/// A part of a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    Name,
    XCenter,
    YCenter,
    XMin,
    XMax,
    YMin,
    YMax,
}

/// As lasR writes them: another case is no tag.
const TAGS: [(&str, Tag); 8] = [
    ("*", Tag::Name),
    ("{CHUNKNAME}", Tag::Name),
    ("{XCENTER}", Tag::XCenter),
    ("{YCENTER}", Tag::YCenter),
    ("{XMIN}", Tag::XMin),
    ("{XMAX}", Tag::XMax),
    ("{YMIN}", Tag::YMin),
    ("{YMAX}", Tag::YMax),
];

/// The first tag of a text, with its place.
fn next_tag(text: &str) -> Option<(Range<usize>, Tag)> {
    text.char_indices()
        .filter(|(_, c)| matches!(c, '*' | '{'))
        .find_map(|(at, _)| {
            let (written, tag) = TAGS.iter().find(|(t, _)| text[at..].starts_with(t))?;
            Some((at..at + written.len(), *tag))
        })
}

/// Whether a name has a tag, and so stands for one file for each chunk.
pub(crate) fn has_tag(text: &str) -> bool {
    next_tag(text).is_some()
}

/// A coordinate in a name: the nearest integer, halves away from zero, as
/// `std::llround` gives it to lasR.
fn rounded(value: f64) -> String {
    // The sum makes a zero of -0.0, which would be written `-0`.
    format!("{:.0}", value.round() + 0.0)
}

/// The name of an output as a pipeline gives it (EN-34): a plain name for one
/// merged file, or one with tags for a file per chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputName {
    owner: String,
    text: String,
}

impl OutputName {
    /// The name of an output that `owner` writes: the stage, as messages name
    /// it ([`Pipeline::stage_name`](crate::pipeline::Pipeline::stage_name)).
    ///
    /// # Errors
    ///
    /// An empty name, that of a directory, and a URL or a `/vsi…/` name of
    /// GDAL: outputs are local files.
    pub fn new(owner: impl ToString, text: &str) -> Result<Self, OutputError> {
        let name = Self {
            owner: owner.to_string(),
            text: text.to_owned(),
        };
        if text.is_empty() {
            return Err(name.refused(text, "it is empty"));
        }
        name.check_local()?;
        let last = text.rsplit(|c| System::HERE.is_separator(c)).next();
        if matches!(last, None | Some("" | "." | "..")) {
            return Err(name.refused(text, "it is the name of a directory"));
        }
        Ok(name)
    }

    /// Refuses a URL and a name for GDAL.
    fn check_local(&self) -> Result<(), OutputError> {
        // Of an empty text after its spaces are cut, only the name is wrong.
        let text = &self.text;
        if text.trim().is_empty() || matches!(Location::parse(text), Ok(Location::Local(_))) {
            return Ok(());
        }
        // Shown up to its scheme and host at most: it may be malformed.
        Err(self.refused(
            text,
            "an output is a file of this machine, and this is a URL or a name for GDAL",
        ))
    }

    /// Checks the file of a text that an option names, whose tags are no tags.
    pub(super) fn check_text(owner: &str, path: &Path, system: System) -> Result<(), OutputError> {
        let text = path.to_string_lossy();
        Self::new(owner, &text)?.check_parts(&text, &[], system)
    }

    /// Checks a directory that an option names.
    pub(super) fn check_dir(owner: &str, dir: &Path, system: System) -> Result<(), OutputError> {
        let name = Self {
            owner: owner.to_owned(),
            text: dir.to_string_lossy().into_owned(),
        };
        if name.text.is_empty() {
            return Err(name.refused("", "it is empty"));
        }
        name.check_local()?;
        name.check_parts(&name.text, &[], system)?;
        if dir.metadata().is_ok_and(|m| !m.is_dir()) {
            return Err(name.refused(&name.text, "it is a file, and no directory"));
        }
        Ok(())
    }

    /// The name of an output of `write_las`: `a.copc.las` stands for `a.las`,
    /// as in lasR (`clean_copc_ext`).
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new).
    pub fn of_las(owner: impl ToString, text: &str) -> Result<Self, OutputError> {
        match text.strip_suffix(".copc.las") {
            Some(start) => Self::new(owner, &format!("{start}.las")),
            None => Self::new(owner, text),
        }
    }

    /// The name of an output of features, whose extension says its format (IO-61).
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new), and an extension that no format has.
    pub fn of_vectors(owner: impl ToString, text: &str) -> Result<Self, OutputError> {
        let name = Self::new(owner, text)?;
        let format = VectorFormat::of_name(Path::new(text));
        format.map_err(|reason| name.refused(text, &reason))?;
        Ok(name)
    }

    /// The names of a VRT and of the raster files that it lists, one for each chunk:
    /// `<chunk>_<stem>.tif` beside it (IO-58).
    ///
    /// # Errors
    ///
    /// Those of [`new`](Self::new), and a name with a tag: a run has one VRT.
    pub fn of_vrt(owner: impl ToString, text: &str) -> Result<(Self, Self), OutputError> {
        let vrt = Self::new(owner, text)?;
        if vrt.is_per_chunk() {
            let reason = "a run writes one VRT, so that its name can hold no * and no tag";
            return Err(vrt.refused(text, reason));
        }
        let start = text.rfind(|c| System::HERE.is_separator(c));
        let (dir, file) = text.split_at(start.map_or(0, |at| at + 1));
        let stem = file.rfind('.').map_or(file, |at| &file[..at]);
        let files = Self {
            owner: vrt.owner.clone(),
            text: format!("{dir}*_{stem}.tif"),
        };
        Ok((vrt, files))
    }

    /// Whether each chunk has a file of its own.
    pub fn is_per_chunk(&self) -> bool {
        has_tag(&self.text)
    }

    /// The name as it was given, but for what [`of_las`](Self::of_las) changes.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What writes it.
    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    /// The name of the file of a chunk, or of the merged file. The name of a
    /// chunk comes from that of a source, which a VPC may choose: it is put in
    /// as it is, no tag is looked for in it, and it can add no directory and
    /// leave none.
    pub(super) fn expand(
        &self,
        chunk: Option<&ChunkTags<'_>>,
        system: System,
    ) -> Result<String, OutputError> {
        let mut name = String::with_capacity(self.text.len() + 32);
        // Where the name of the chunk stands in it.
        let mut named = Vec::new();
        let mut rest = self.text.as_str();
        while let Some((at, tag)) = next_tag(rest) {
            let Some(chunk) = chunk else {
                return Err(self.refused(&self.text, "it has a tag, and no chunk is given"));
            };
            name.push_str(&rest[..at.start]);
            rest = &rest[at.end..];
            let core = &chunk.core;
            match tag {
                Tag::Name => {
                    let refused = |reason: &str| {
                        let of = printable(chunk.name);
                        let reason = format!("chunk {} is named '{of}': {reason}", chunk.index);
                        Err(self.refused(&self.text, &reason))
                    };
                    if chunk.name.is_empty() {
                        return refused("no file can be named after it");
                    }
                    if chunk.name.contains(|c| system.is_separator(c)) {
                        return refused("it would put the file in another directory");
                    }
                    let start = name.len();
                    name.push_str(chunk.name);
                    named.push(start..name.len());
                }
                Tag::XCenter => name += &rounded(f64::midpoint(core.xmin(), core.xmax())),
                Tag::YCenter => name += &rounded(f64::midpoint(core.ymin(), core.ymax())),
                Tag::XMin => name += &rounded(core.xmin()),
                Tag::XMax => name += &rounded(core.xmax()),
                Tag::YMin => name += &rounded(core.ymin()),
                Tag::YMax => name += &rounded(core.ymax()),
            }
        }
        name.push_str(rest);
        self.check_parts(&name, &named, system)?;
        Ok(name)
    }

    /// Checks the directories and the file of an expanded name, in which the
    /// name of the chunk stands at the places `named`.
    fn check_parts(
        &self,
        name: &str,
        named: &[Range<usize>],
        system: System,
    ) -> Result<(), OutputError> {
        // `\\?\` before a path of Windows, which is no part of it.
        let verbatim = system.windows && self.text.starts_with(r"\\?\");
        let first = if verbatim { 4 } else { 0 };
        let mut start = first;
        for component in name[first..].split(|c| system.is_separator(c)) {
            let end = start + component.len();
            // A drive, `C:` or `C:name`, stands before the first name.
            let drive = system.windows
                && start == first
                && component.as_bytes().get(1) == Some(&b':')
                && component.as_bytes()[0].is_ascii_alphabetic()
                && named.first().is_none_or(|n| n.start >= first + 2);
            let alone = if drive { &component[2..] } else { component };
            let of_chunk = named.iter().any(|n| n.start < end && start < n.end);
            if of_chunk && matches!(alone, "." | "..") {
                let reason = "the name of a chunk would put it in another directory";
                return Err(self.refused(name, reason));
            }
            if let Some(reason) = system.refusal(alone) {
                return Err(self.refused(name, reason));
            }
            start = end + 1;
        }
        Ok(())
    }

    /// The error that refuses a name.
    fn refused(&self, name: &str, reason: &str) -> OutputError {
        OutputError::Name {
            owner: self.owner.clone(),
            name: shown(Path::new(name)),
            reason: reason.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIX: System = System {
        folds_case: false,
        windows: false,
    };
    const WINDOWS: System = System {
        folds_case: true,
        windows: true,
    };

    fn expand(text: &str, name: &str, core: [f64; 4], system: System) -> Result<String, String> {
        let core = BoundingBox::new(core[0], core[1], core[2], core[3]).unwrap();
        let chunk = ChunkTags {
            index: 3,
            name,
            core,
        };
        let output = OutputName::new("stage 2, 'write_las'", text).map_err(|e| e.to_string())?;
        output
            .expand(Some(&chunk), system)
            .map_err(|e| e.to_string())
    }

    const CORE: [f64; 4] = [-10.5, 0.49, 11.0, 2.5];

    #[test]
    fn tags_are_replaced_as_in_lasr() {
        for (text, name) in [
            ("o/*.las", "o/t_1.las"),
            ("*/*.las", "t_1/t_1.las"),
            ("{CHUNKNAME}-*.las", "t_1-t_1.las"),
            // Halves go away from zero, and nothing is written `-0`.
            ("{XMIN}_{XMAX}_{YMIN}_{YMAX}", "-11_11_0_3"),
            ("{XCENTER}_{YCENTER}", "0_1"),
            // Another case, or a tag that lasR does not have, is a name.
            ("{xmin}{ZMIN}{XMIN.las", "{xmin}{ZMIN}{XMIN.las"),
            ("{{XMAX}}é*", "{11}ét_1"),
            ("plain.las", "plain.las"),
        ] {
            assert_eq!(expand(text, "t_1", CORE, UNIX).as_deref(), Ok(name));
        }
        assert_eq!(rounded(-0.5), "-1");
        assert_eq!(rounded(-0.49), "0");
        assert_eq!(rounded(2.5), "3");
        assert_eq!(rounded(885_126.45), "885126");
        // The sum of the edges is beyond every number.
        let huge = expand("{XCENTER}", "t", [1e308, 0.0, 1.5e308, 0.0], UNIX).unwrap();
        assert!(huge.starts_with("125") && huge.len() == 309, "{huge}");
    }

    /// lasR looks for tags again in what it put in (V227).
    #[test]
    fn a_tag_in_the_name_of_a_chunk_is_a_part_of_the_name() {
        let name = "odd{XMIN}*{CHUNKNAME}";
        let made = expand("n_*_{XMAX}.las", name, CORE, UNIX).unwrap();
        assert_eq!(made, "n_odd{XMIN}*{CHUNKNAME}_11.las");
    }

    #[test]
    fn a_name_is_per_chunk_when_it_has_a_tag() {
        for (text, per_chunk) in [
            ("a.las", false),
            ("{XMIN", false),
            ("{xmin}.las", false),
            ("*.las", true),
            ("d/{YMAX}/a.las", true),
        ] {
            let name = OutputName::new("x", text).unwrap();
            assert_eq!(name.is_per_chunk(), per_chunk, "{text}");
            assert_eq!(name.expand(None, UNIX).is_ok(), !per_chunk, "{text}");
        }
    }

    #[test]
    fn the_name_of_a_chunk_leaves_no_directory() {
        for (text, name) in [
            ("o/*.las", "../x"),
            ("o/*.las", "/etc/x"),
            ("o/*/a.las", ".."),
            ("o/*/a.las", "."),
            ("o/.*/a.las", "."),
            ("*/a.las", ""),
            ("o/*.las", ""),
            ("o/*.las", "a\0b"),
        ] {
            for system in [UNIX, WINDOWS] {
                let refused = expand(text, name, CORE, system).unwrap_err();
                assert!(
                    refused.starts_with("stage 2, 'write_las': cannot write 'o/")
                        || refused.contains("'*/a.las'"),
                    "{refused}"
                );
                assert!(!refused.contains('\0'), "{refused:?}");
            }
        }
        // What is only odd is a name.
        assert_eq!(expand("o/*.las", "..", CORE, UNIX).unwrap(), "o/...las");
        assert_eq!(
            expand("o/*.las", r"a\b:c", CORE, UNIX).unwrap(),
            r"o/a\b:c.las"
        );
        // A directory that the user wrote is the user's.
        assert_eq!(expand("../*.las", "a", CORE, UNIX).unwrap(), "../a.las");
    }

    #[test]
    fn windows_has_rules_of_its_own() {
        for (text, name) in [
            ("*.las", "C:"),
            ("*.las", "C:x"),
            ("*", r"\\host\share"),
            ("*.las", r"..\x"),
            ("o/*/a.las", ".. "),
            ("o/*/a.las", "a."),
            ("*.las", "a:b"),
            ("*.las", "NUL"),
            ("*.las", "com1"),
            ("*.las", "a?b"),
            ("*.las", "a\nb"),
            ("o/CON/*.las", "a"),
        ] {
            assert!(expand(text, name, CORE, WINDOWS).is_err(), "{text} {name}");
        }
        for (text, made) in [
            (r"C:\out\*.las", r"C:\out\t.las"),
            (r"C:*.las", r"C:t.las"),
            (r"\\?\C:\out\*.las", r"\\?\C:\out\t.las"),
            (r"..\out\*.las", r"..\out\t.las"),
            (r"o/con1/*.las", r"o/con1/t.las"),
        ] {
            assert_eq!(expand(text, "t", CORE, WINDOWS).as_deref(), Ok(made));
        }
    }

    #[test]
    fn an_output_is_a_local_file() {
        for text in [
            "",
            "o/",
            "o/..",
            ".",
            "s3://bucket/a.las",
            "https://u:SECRET@host/a.las?X-Amz-Signature=SECRET",
            "https:/host/a.las?X-Amz-Signature=SECRET",
            "ftp://u:SECRET@host/a.las",
            "/vsimem/a.tif",
            "host/a.las?X-Amz-Signature=SECRET/",
        ] {
            let error = OutputName::new("log_file", text).unwrap_err().to_string();
            assert!(error.starts_with("log_file: cannot write '"), "{error}");
            assert!(!error.contains("SECRET"), "{error}");
        }
    }

    #[test]
    fn a_copc_las_is_a_las_as_in_lasr() {
        let of = |text| OutputName::of_las("w", text).unwrap().text().to_owned();
        assert_eq!(of("o/a.copc.las"), "o/a.las");
        assert_eq!(of("o/*.copc.las"), "o/*.las");
        // lasR looks for it in lower case only.
        assert_eq!(of("o/a.COPC.LAS"), "o/a.COPC.LAS");
        assert_eq!(of("o/a.laz"), "o/a.laz");
    }
}
