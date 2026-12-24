//! `rasterize` through `lasr run`: the cases of the corpus, against the cells that
//! lasR wrote, for several settings of a run, and a disk that is full.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

#[path = "../../lasr-io/tests/geotiff/reader.rs"]
mod tiff;

use tiff::Tiff;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// A directory of a test, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasr-rasters-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        let read = |entry: std::io::Result<std::fs::DirEntry>| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read(entry.path()).unwrap())
        };
        entries.map(read).collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A case of the corpus, written beside its outputs in `out`.
fn document(id: &str, dir: &Scratch, out: &Scratch, change: impl Fn(String) -> String) -> PathBuf {
    let file = repository().join(format!("tests/corpus/{id}.json"));
    let mut text = std::fs::read_to_string(file).unwrap();
    // As JSON writes a path of Windows.
    let within = |path: &Path| path.to_str().unwrap().replace('\\', "\\\\");
    text = text.replace("@TESTDATA@", &within(&repository().join("tests/data")));
    text = text.replace("@OUT@", &within(&out.0));
    if text.contains("@DATA@") {
        let data = std::env::var_os("LASR_RS_DATA").expect("LASR_RS_DATA");
        text = text.replace("@DATA@", &within(Path::new(&data)));
    }
    let path = dir.0.join("p.json");
    std::fs::write(&path, change(text)).unwrap();
    path
}

/// Compares the cells of a file with those of lasR, but for those that a deviation
/// names: the tests of `lasr-engine` say what these are.
fn compare(id: &str, manifest: &Value, name: &str, bytes: &[u8]) {
    let golden = repository().join("tests/golden").join(id);
    let header = json(&golden.join(format!("{name}.json")));
    let cells = std::fs::read(golden.join(header["cells"].as_str().unwrap())).unwrap();
    let cells: Vec<f32> = cells
        .chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let read = |at: u64, n: usize| bytes[at as usize..][..n].to_vec();
    let tiff = Tiff::open(bytes.len() as u64, &read);
    let of = |key: &str| header[key].as_u64().unwrap() as usize;
    assert_eq!(
        [tiff.ncols, tiff.nrows],
        [of("width"), of("height")],
        "{id}"
    );
    let named = manifest["cases"][id]["deviations"].as_array().unwrap();
    for (band, golden) in cells.chunks(tiff.ncols * tiff.nrows).enumerate() {
        let of = header["bands"][band]["name"].as_str().unwrap();
        let field = format!("{name}#band:{of}");
        let skipped = named.iter().filter_map(|d| d["cells"][&field].as_array());
        let skipped: Vec<_> = skipped.flatten().collect();
        for (i, (&ours, &lasr)) in tiff.band(band).iter().zip(golden).enumerate() {
            let near = (ours - lasr).abs() <= 1e-5 * lasr.abs();
            if near {
                continue;
            }
            let at = serde_json::json!([i / tiff.ncols, i % tiff.ncols]);
            assert!(
                skipped.contains(&&at),
                "{id} {field} {at}: {ours}, lasR {lasr}"
            );
        }
    }
}

/// Runs a case in several ways, whose files are the same bytes.
fn is_as_lasr(id: &str, manifest: &Value) {
    let ways: [&[&str]; 4] = [
        &["--threads", "1"],
        &["--threads", "2", "--keep-going"],
        &["--threads", "8"],
        // The least that a run takes: a mean of two tiles has a scratch file.
        &["--threads", "2", "--memory", LITTLE],
    ];
    let mut first = None;
    for way in ways {
        let (dir, out) = (Scratch::new(), Scratch::new());
        let file = document(id, &dir, &out, |text| text);
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasr"));
        let output = command.arg("run").arg(file).args(way).output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{id} {way:?}: {error}");
        let files = out.files();
        if let Some(first) = &first {
            assert!(&files == first, "{id} {way:?}");
        } else {
            for (name, bytes) in &files {
                compare(id, manifest, name, bytes);
            }
            assert!(!files.is_empty(), "{id}");
            first = Some(files);
        }
    }
}

fn cases(large: bool) -> Vec<String> {
    let index = json(&repository().join("tests/corpus/index.json"));
    let cases = index["cases"].as_array().unwrap().iter();
    let cases = cases.filter(|case| {
        let text = std::fs::read_to_string(repository().join(case["file"].as_str().unwrap()));
        let text = text.unwrap();
        // The VRT is for P2b-3.
        text.contains("@DATA@") == large && !text.contains(".vrt")
    });
    let ids = cases.map(|case| case["id"].as_str().unwrap().to_owned());
    ids.filter(|id| id.starts_with("rasterize_")).collect()
}

/// What a user can give as `--memory` at least.
const LITTLE: &str = "1M";

/// All in a few threads: a run starts a program.
fn all(cases: &[String]) {
    let manifest = json(&repository().join("tests/golden/manifest.json"));
    let next = AtomicU32::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(id) = cases.get(next.fetch_add(1, Ordering::Relaxed) as usize) {
                    is_as_lasr(id, &manifest);
                }
            });
        }
    });
}

#[test]
fn the_rasters_of_the_corpus_are_those_of_lasr() {
    let cases = cases(false);
    assert!(cases.len() >= 20, "{cases:?}");
    all(&cases);
}

#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_the_rasters_of_the_corpus_are_those_of_lasr() {
    let cases = cases(true);
    assert!(cases.len() >= 15, "{cases:?}");
    all(&cases);
}

/// A disk that is full, as far as a program without rights can play one: no file may
/// grow beyond some blocks. The run ends with 1, whether the raster or its scratch file
/// does not fit, says what could not be written, and leaves nothing; what had the name
/// of the raster stays.
#[cfg(unix)]
#[test]
fn a_full_disk_ends_the_run_and_leaves_no_file() {
    for (id, name, res, memory) in [
        ("rasterize_scales_chunks", "scales_count.tif", 0.01, "1G"),
        ("rasterize_scales_chunks", "scales_count.tif", 0.01, LITTLE),
        (
            "rasterize_cell_lines_per_chunk",
            "cell_lines_3_count.tif",
            0.1,
            "1G",
        ),
    ] {
        for goes_on in [&[][..], &["--keep-going"]] {
            let (dir, out) = (Scratch::new(), Scratch::new());
            let file = document(id, &dir, &out, |text| {
                let mut document: Value = serde_json::from_str(&text).unwrap();
                let raster = document["pipeline"].as_array_mut().unwrap().last_mut();
                let raster = raster.unwrap();
                raster["res"] = res.into();
                raster["window"] = res.into();
                document.to_string()
            });
            std::fs::write(out.0.join(name), "before").unwrap();
            let script = r#"trap '' XFSZ; ulimit -f 1; exec "$0" "$@""#;
            let mut command = Command::new("sh");
            command.args(["-c", script, env!("CARGO_BIN_EXE_lasr"), "run"]);
            command.arg(file).args(["--memory", memory]).args(goes_on);
            let output = command.output().unwrap();
            let error = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(1), "{id} {memory}: {error}");
            let what = if memory == LITTLE {
                "a scratch file"
            } else {
                "_count.tif"
            };
            assert!(error.contains(what), "{id} {memory}: {error}");
            let left = BTreeMap::from([(name.to_owned(), b"before".to_vec())]);
            assert_eq!(out.files(), left, "{id} {memory} {goes_on:?}");
        }
    }
}
