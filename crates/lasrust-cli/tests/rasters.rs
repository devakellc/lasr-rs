//! `rasterize`, `spikefree`, `focal` and `pit_fill` through `lasrust run`: the cases of the
//! corpus, against the cells that lasR wrote, for several settings of a run, and a disk that is full.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::Value;

mod cases;
#[path = "../../lasrust-io/tests/geotiff/reader.rs"]
mod tiff;

#[path = "../../lasrust-io/tests/golden/sha256.rs"]
mod sha256;

use tiff::{Tiff, Vrt};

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
        let name = format!("lasrust-rasters-{}-{n}", std::process::id());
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
        let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
        text = text.replace("@DATA@", &within(Path::new(&data)));
    }
    let path = dir.0.join("p.json");
    std::fs::write(&path, change(text)).unwrap();
    path
}

/// One cell in how many may differ from that of lasR, by the rules of
/// `tests/golden/README.md`: none of a `rasterize`, whose deviations are named.
fn one_in(id: &str) -> Option<usize> {
    match id {
        "spikefree_mixed" | "spikefree_adaptive" | "spikefree_megaplot" => Some(200),
        _ => id.starts_with("spikefree_").then_some(10_000),
    }
}

/// How many cells within the edge of the query of `spikefree_adaptive` the points count
/// that lasR does not read, whose buffer is 2 m and not 20 (D307, D330), and how many
/// cells may differ there: 145 did when this was written.
const AT_THE_EDGE: (i64, usize) = (7, 150);

/// The cells of the first row of `spikefree_megaplot` whose centres are on the outline
/// of the points and to which lasR gives a value (V341): it leaves 393 more empty.
const ON_THE_OUTLINE: usize = 8;

/// The bands of a filter of a loaded raster, laid on the grid of lasR: that of the whole
/// loaded file, without data beyond the region of the points, where ours ends (V482).
fn on_the_grid_of_lasr(
    tiff: &Tiff,
    header: &Value,
    bands: &[Vec<f32>],
) -> (usize, usize, Vec<Vec<f32>>) {
    let of = |key: &str| header[key].as_u64().unwrap() as usize;
    let [ncols, nrows] = [of("width"), of("height")];
    let [west, north] = [0, 1].map(|axis| header["origin"][axis].as_f64().unwrap());
    let [x, y, res] = tiff.origin();
    let [row, col] = [(north - y) / res, (x - west) / res].map(|by| by as usize);
    assert!(row + tiff.nrows <= nrows && col + tiff.ncols <= ncols);
    let laid = bands.iter().map(|band| {
        let mut laid = vec![-9999.0; ncols * nrows];
        for (i, line) in band.chunks(tiff.ncols).enumerate() {
            laid[(row + i) * ncols + col..][..tiff.ncols].copy_from_slice(line);
        }
        laid
    });
    (ncols, nrows, laid.collect())
}

/// Compares the cells of a file with those of lasR, but for those that a deviation
/// names: the tests of `lasrust-engine` say what these are.
fn compare(id: &str, manifest: &Value, name: &str, files: &BTreeMap<String, Vec<u8>>) {
    let bytes = &files[name];
    let golden = repository().join("tests/golden").join(id);
    let header = json(&golden.join(format!("{name}.json")));
    let (ncols, nrows, bands) = if name.ends_with(".vrt") {
        let vrt = Vrt::parse(std::str::from_utf8(bytes).unwrap());
        // One for each chunk, in order, all of them written.
        let listed = vrt.bands[0].files.iter();
        let listed: Vec<_> = listed.map(|(n, _)| n.strip_prefix("./").unwrap()).collect();
        assert!(
            files.keys().filter(|n| *n != name).eq(&listed),
            "{listed:?}"
        );
        let read = |name: &str| files[&name[2..]].clone();
        let bands = 0..vrt.bands.len();
        let bands: Vec<_> = bands.map(|band| vrt.band(band, &read)).collect();
        if id == "rasterize_vrt_empty" {
            // lasR lists the first file four times (V34).
            assert_eq!([vrt.ncols, vrt.nrows], [21, 107]);
            assert!(bands[0].iter().any(|&v| v != -9999.0));
            return;
        }
        (vrt.ncols, vrt.nrows, bands)
    } else {
        let read = |at: u64, n: usize| bytes[at as usize..][..n].to_vec();
        let tiff = Tiff::open(bytes.len() as u64, &read);
        let bands = 0..tiff.nbands;
        let bands: Vec<_> = bands.map(|band| tiff.band(band)).collect();
        match id.starts_with("focal_load_raster") {
            true => on_the_grid_of_lasr(&tiff, &header, &bands),
            false => (tiff.ncols, tiff.nrows, bands),
        }
    };
    let of = |key: &str| header[key].as_u64().unwrap() as usize;
    assert_eq!([ncols, nrows], [of("width"), of("height")], "{id}");
    assert_eq!(header["bands"].as_array().unwrap().len(), bands.len());
    let named = manifest["cases"][id]["deviations"].as_array().unwrap();
    let Some(cells) = header["cells"].as_str() else {
        // Of a large raster there are the digests of the bands alone.
        assert!(named.is_empty(), "{id}");
        for (band, expected) in bands.iter().zip(header["bands"].as_array().unwrap()) {
            let band: Vec<u8> = band.iter().flat_map(|v: &f32| v.to_le_bytes()).collect();
            let digest = sha256::hex(&sha256::sha256(&band));
            assert_eq!(digest, expected["sha256"].as_str().unwrap(), "{id} {name}");
        }
        return;
    };
    let cells = std::fs::read(golden.join(cells)).unwrap();
    let cells: Vec<f32> = cells
        .chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    for (band, golden) in cells.chunks(ncols * nrows).enumerate() {
        // lasR gives the band of a filter of a loaded raster no name.
        let of = match header["bands"][band]["name"].as_str().unwrap() {
            "" => "mean",
            of => of,
        };
        let field = format!("{name}#band:{of}");
        let skipped = named.iter().filter_map(|d| d["cells"][&field].as_array());
        let skipped: Vec<_> = skipped.flatten().collect();
        let (mut others, mut at_the_edge, mut on_the_outline) = (0, 0, 0);
        for (i, (&ours, &lasr)) in bands[band].iter().zip(golden).enumerate() {
            let near = (ours - lasr).abs() <= 1e-5 * lasr.abs();
            if near {
                continue;
            }
            if one_in(id).is_some() {
                if id == "spikefree_megaplot" && (ours == -9999.0 || lasr == -9999.0) {
                    assert!(
                        i < ncols && ours == -9999.0,
                        "{id}: {ours} in cell {i}, lasR {lasr}"
                    );
                    on_the_outline += 1;
                    continue;
                }
                // The first row and the last column lie beyond the query of this case.
                let [row, col, nrows, ncols] =
                    [i / ncols, i % ncols, nrows, ncols].map(|n| n as i64);
                let sides = [row - 1, nrows - 1 - row, col, ncols - 2 - col];
                let is_at = sides.iter().any(|&cells| cells < AT_THE_EDGE.0);
                if id == "spikefree_adaptive" && is_at {
                    at_the_edge += 1;
                } else {
                    others += 1;
                }
                continue;
            }
            let at = serde_json::json!([i / ncols, i % ncols]);
            assert!(
                skipped.contains(&&at),
                "{id} {field} {at}: {ours}, lasR {lasr}"
            );
        }
        if let Some(share) = one_in(id) {
            println!(
                "{id}: {others} of {} cells, {at_the_edge} at the edge",
                golden.len()
            );
            assert!(
                at_the_edge <= AT_THE_EDGE.1,
                "{id}: {at_the_edge} at the edge"
            );
            let outline = if id == "spikefree_megaplot" {
                ON_THE_OUTLINE
            } else {
                0
            };
            assert_eq!(on_the_outline, outline, "{id}");
            let most = (golden.len() / share).max(1);
            assert!(others <= most, "{id}: {others} cells, {most} may");
            assert!(golden.iter().any(|&v| v != -9999.0), "{id}");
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        let output = command.arg("run").arg(file).args(way).output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{id} {way:?}: {error}");
        let files = out.files();
        if let Some(first) = &first {
            assert!(&files == first, "{id} {way:?}");
        } else {
            for name in files.keys() {
                compare(id, manifest, name, &files);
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
        text.contains("@DATA@") == large
    });
    let ids = cases.map(|case| case["id"].as_str().unwrap().to_owned());
    let stages = ["rasterize_", "spikefree_", "focal_", "pit_fill_"];
    ids.filter(|id| stages.iter().any(|of| id.starts_with(of)))
        .collect()
}

/// What a user can give as `--memory` at least.
const LITTLE: &str = "1M";

/// All in a few threads: a run starts a program.
fn check(all: &[String]) {
    let manifest = json(&repository().join("tests/golden/manifest.json"));
    cases::each(all, 4, String::clone, |id| is_as_lasr(id, &manifest));
}

#[test]
fn the_rasters_of_the_corpus_are_those_of_lasr() {
    let cases = cases(false);
    assert!(cases.len() >= 20, "{cases:?}");
    check(&cases);
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_the_rasters_of_the_corpus_are_those_of_lasr() {
    let cases = cases(true);
    assert!(cases.len() >= 15, "{cases:?}");
    check(&cases);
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
            command.args(["-c", script, env!("CARGO_BIN_EXE_lasrust"), "run"]);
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

/// The files of a VRT wait for their names until the run ends: more of them than a
/// process may have open, and all of them go when the disk is full at the last.
#[cfg(unix)]
#[test]
fn a_vrt_has_more_files_than_a_process_may_have_open() {
    for full in [false, true] {
        let (dir, out) = (Scratch::new(), Scratch::new());
        let file = document("rasterize_cell_lines_per_chunk", &dir, &out, |text| {
            let mut document: Value = serde_json::from_str(&text).unwrap();
            let stages = document["pipeline"].as_array_mut().unwrap();
            stages[0]["chunk"] = 7.into();
            let raster = stages.last_mut().unwrap();
            raster["output"] = out.0.join("a.vrt").to_str().unwrap().into();
            document["processing"]["chunk"] = 7.into();
            document.to_string()
        });
        std::fs::write(out.0.join("a.vrt"), "before").unwrap();
        // The VRT is the one file beyond it, whether a block is of 512 or 1024 bytes.
        let limits = if full { "ulimit -f 32;" } else { "" };
        let script = format!(r#"trap '' XFSZ; ulimit -n 64; {limits} exec "$0" "$@""#);
        let mut command = Command::new("sh");
        command.args(["-c", &script, env!("CARGO_BIN_EXE_lasrust"), "run"]);
        let output = command.arg(file).args(["--threads", "2"]).output().unwrap();
        let error = String::from_utf8(output.stderr).unwrap();
        let files = out.files();
        if full {
            assert_eq!(output.status.code(), Some(1), "{error}");
            assert!(error.contains("a.vrt"), "{error}");
            let left = BTreeMap::from([("a.vrt".to_owned(), b"before".to_vec())]);
            assert_eq!(files, left);
        } else {
            assert_eq!(output.status.code(), Some(0), "{error}");
            assert!(files.len() > 100, "{}", files.len());
            assert!(files["a.vrt"].len() > 32768);
            assert!(files.iter().all(|(n, f)| n == "a.vrt" || f.len() < 16384));
        }
    }
}
