//! One file as a source of every kind, whose readers are asked for a region.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lasrust_core::{PointCloud, Scaling};
use lasrust_engine::plan::box_to_read;
use lasrust_io::copc::{CopcFile, Node, Query};
use lasrust_io::ept::{EptDataset, EptNode, EptQuery, MissingUnits};
use lasrust_io::las::{
    LasContent, LasFile, LasOptions, LasPlan, LasWriter, LaxIndex, Piece, Region, Selection,
    TimedSource,
};
use lasrust_io::{
    ByteSources, CatalogSource, Environment, HttpSettings, LocalFile, Location, MemorySource,
    SourceKind,
};

use super::bytes;
use super::lax_index::Index;

/// How a file is stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Las,
    Laz,
    LazWithLax,
    Copc,
    Ept,
}

pub const KINDS: [Kind; 5] = [
    Kind::Las,
    Kind::Laz,
    Kind::LazWithLax,
    Kind::Copc,
    Kind::Ept,
];

/// A source that gives the points of the units that a region needs. Units are
/// decoded once and kept, as many chunks read them.
pub struct Made {
    readers: Readers,
    kept: RefCell<HashMap<String, Rc<PointCloud>>>,
}

enum Readers {
    Las(LasFile),
    Lax(LasFile, LaxIndex),
    Copc(Box<CopcFile>),
    Ept(
        Box<EptDataset>,
        #[expect(dead_code, reason = "it is dropped")] Directory,
    ),
}

impl From<Readers> for Made {
    fn from(readers: Readers) -> Self {
        let kept = RefCell::default();
        Self { readers, kept }
    }
}

/// A directory that goes with its value; none when it is empty.
pub struct Directory(pub PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        if self.0 != PathBuf::new() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub fn byte_sources() -> ByteSources {
    ByteSources::new(HttpSettings::default(), Environment::default())
}

pub fn las(bytes: Vec<u8>) -> LasFile {
    let location = Location::local("made.las");
    LasFile::open(Arc::new(MemorySource::new(location, bytes))).unwrap()
}

fn whole(file: &LasFile) -> PointCloud {
    let selected = file.select(&Selection::all());
    file.read(0..file.point_count(), &selected).unwrap()
}

/// X and Y of the points of a cloud.
pub fn places(cloud: &PointCloud) -> Vec<(f64, f64)> {
    let [x, y, _] = cloud.schema().coordinates();
    let points = cloud.x().iter().zip(cloud.y());
    points
        .map(|(&a, &b)| (x.coordinate(a), y.coordinate(b)))
        .collect()
}

/// The points of a LAS file as LAZ, in a point format or that of the file.
pub fn laz(data: Vec<u8>, pdrf: Option<u8>) -> Vec<u8> {
    written(data, pdrf, true)
}

/// The points of a LAS file in point format 6, whose records LAZ stores in layers.
#[allow(dead_code, reason = "the tests of the runs alone use it")]
pub fn extended(data: Vec<u8>) -> Vec<u8> {
    written(data, Some(6), false)
}

fn written(data: Vec<u8>, pdrf: Option<u8>, compressed: bool) -> Vec<u8> {
    let file = las(data);
    let mut cloud = whole(&file);
    let header = file.cloud_header().unwrap();
    let timed = header.gps_encoding().map(|encoding| TimedSource {
        location: file.location().clone(),
        encoding,
    });
    let options = LasOptions {
        version: None,
        pdrf,
        compressed,
    };
    let content = LasContent {
        location: &Location::local("out.laz"),
        schema: file.schema(),
        crs: None,
        header: &header,
        source: Some(Arc::clone(file.source())),
        extended_source: false,
        single_source: true,
        timed_sources: timed.as_slice(),
        most_points: None,
        changed: &[],
    };
    let plan = LasPlan::new(&options, &content).unwrap_or_else(|e| panic!("{e}"));
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    *cloud.header_mut() = header.clone();
    writer.write_cloud(Piece::new(0, 0), &cloud).unwrap();
    writer.finish(file.point_count()).unwrap().0.into_inner()
}

/// The start of the LAZ file of a LAS file up to its points, with chunks of so
/// many of them, and its LASzip record.
pub fn laz_start(data: &[u8], chunk: u32) -> (Vec<u8>, ::laz::LazVlr) {
    let mut out = laz(data.to_vec(), None);
    let start = u32::from_le_bytes(out[96..100].try_into().unwrap()) as usize;
    out.truncate(start);
    let id = out.windows(14).position(|w| w == b"laszip encoded");
    let at = id.unwrap() + 52;
    out[at + 12..at + 16].copy_from_slice(&chunk.to_le_bytes());
    let vlr = ::laz::LazVlr::from_buffer(&out[at..]).unwrap();
    (out, vlr)
}

/// A LAS file as LAZ in chunks of so many points, fewer than a writer makes.
pub fn laz_in_chunks(data: &[u8], chunk: u32) -> Vec<u8> {
    let (out, vlr) = laz_start(data, chunk);
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let count = las(data.to_vec()).point_count() as usize;
    let length = usize::from(u16::from_le_bytes([data[105], data[106]]));
    assert_eq!(vlr.items_size() as usize, length);
    let mut to = Cursor::new(out);
    to.set_position(to.get_ref().len() as u64);
    let mut compressor = ::laz::LasZipCompressor::new(to, vlr).unwrap();
    let records = &data[start..start + count * length];
    compressor.compress_many(records).unwrap();
    compressor.done().unwrap();
    compressor.into_inner().into_inner()
}

/// A LAS 1.2 file with the points of another for which `keep` holds, by their
/// number, and its header.
fn part(data: &[u8], keep: impl Fn(usize) -> bool) -> (Vec<u8>, u32) {
    let number = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let start = number(96) as usize;
    let length = usize::from(u16::from_le_bytes([data[105], data[106]]));
    let mut out = data[..start].to_vec();
    let mut count = 0u32;
    for i in (0..number(107) as usize).filter(|&i| keep(i)) {
        out.extend(&data[start + i * length..][..length]);
        count += 1;
    }
    out[107..111].copy_from_slice(&count.to_le_bytes());
    // All of the first return, as those of the fixtures are.
    out[111..115].copy_from_slice(&count.to_le_bytes());
    (out, count)
}

/// The centre of the cube of an octree, and half its size.
pub type Cube = ([f64; 3], f64);

/// The nodes of depth 1 of a LAS file, by their place in X, Y and Z, each a
/// LAZ file.
fn nodes(data: &[u8], (centre, _): Cube, pdrf: Option<u8>) -> Vec<([u32; 3], Vec<u8>, u32)> {
    let file = las(data.to_vec());
    let cloud = whole(&file);
    let z = file.schema().coordinates()[2];
    let of_point: Vec<[u32; 3]> = places(&cloud)
        .into_iter()
        .zip(cloud.z())
        .map(|((x, y), &stored)| {
            let at = [x, y, z.coordinate(stored)];
            [0, 1, 2].map(|axis| u32::from(at[axis] >= centre[axis]))
        })
        .collect();
    let mut found = Vec::new();
    for place in (0..8).map(|i| [i >> 2, i >> 1 & 1, i & 1]) {
        let (part, count) = part(data, |i| of_point[i] == place);
        if count > 0 {
            found.push((place, laz(part, pdrf), count));
        }
    }
    found
}

/// A COPC file of the nodes of depth 1: the header and the records of one that
/// `tools/reference/run.sh copc` made, and the chunks of the LAZ files.
fn copc(data: &[u8], cube: Cube) -> Vec<u8> {
    const RECORDS_END: usize = 683;
    const INFO: usize = 375 + 54;
    let mut out = bytes("tests/golden/copc/made/small.copc.laz")[..RECORDS_END + 8].to_vec();
    // Neither a chunk table, as of a compressor that wrote none, nor an
    // extended record.
    out[RECORDS_END..].copy_from_slice(&(RECORDS_END as i64).to_le_bytes());
    out[243..247].fill(0);
    // Scales, offsets and bounds.
    out[131..227].copy_from_slice(&data[131..227]);
    let mut entries = Vec::new();
    let mut points = 0;
    for (place, laz, count) in nodes(data, cube, Some(6)) {
        let file = las(laz.clone());
        let [unit] = file.units().unwrap().unwrap() else {
            panic!("one chunk")
        };
        let range = unit.bytes();
        let chunk = &laz[range.start as usize..range.end as usize];
        let [x, y, z] = place;
        entries.extend([1, x, y, z].iter().flat_map(|v| v.to_le_bytes()));
        entries.extend((out.len() as u64).to_le_bytes());
        entries.extend((chunk.len() as u32).to_le_bytes());
        entries.extend(count.to_le_bytes());
        out.extend(chunk);
        points += u64::from(count);
    }
    let root = [out.len() as u64, entries.len() as u64];
    out.extend(entries);
    let (centre, half) = cube;
    for (i, value) in centre.into_iter().chain([half]).enumerate() {
        out[INFO + 8 * i..][..8].copy_from_slice(&value.to_le_bytes());
    }
    for (i, value) in root.into_iter().enumerate() {
        out[INFO + 40 + 8 * i..][..8].copy_from_slice(&value.to_le_bytes());
    }
    out[247..255].copy_from_slice(&points.to_le_bytes());
    out
}

/// An empty directory, removed with its value.
pub fn directory() -> Directory {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("lasrust-engine-chunks-{}-{next}", std::process::id());
    let directory = Directory(PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name));
    let _ = fs::remove_dir_all(&directory.0);
    fs::create_dir_all(&directory.0).unwrap();
    directory
}

/// Writes an EPT dataset of the nodes of depth 1.
fn write_ept(path: &Path, data: &[u8], cube: Cube) {
    fs::create_dir_all(path.join("ept-data")).unwrap();
    fs::create_dir_all(path.join("ept-hierarchy")).unwrap();
    let ([x, y, z], half) = cube;
    let bounds = [x - half, y - half, z - half, x + half, y + half, z + half];
    let info = format!(r#"{{"dataType":"laszip","hierarchyType":"json","bounds":{bounds:?}}}"#);
    fs::write(path.join("ept.json"), info).unwrap();
    let mut page = String::from(r#"{"0-0-0-0":0"#);
    for ([x, y, z], laz, count) in nodes(data, cube, None) {
        page += &format!(r#","1-{x}-{y}-{z}":{count}"#);
        fs::write(path.join(format!("ept-data/1-{x}-{y}-{z}.laz")), laz).unwrap();
    }
    fs::write(path.join("ept-hierarchy/0-0-0-0.json"), page + "}").unwrap();
}

/// Writes a LAS file as a source of a kind, and gives its path.
pub fn write(directory: &Directory, name: &str, data: &[u8], kind: Kind, cube: Cube) -> PathBuf {
    write_in_chunks(directory, name, data, kind, cube, None)
}

/// As [`write`], a LAZ file in chunks of so many points.
pub fn write_in_chunks(
    directory: &Directory,
    name: &str,
    data: &[u8],
    kind: Kind,
    cube: Cube,
    chunk: Option<u32>,
) -> PathBuf {
    let laz = |data: Vec<u8>, pdrf| {
        let mut out = match chunk {
            Some(points) => laz_in_chunks(&data, points),
            None => laz(data.clone(), pdrf),
        };
        // The writer declares the box of the points: here it is that of the file,
        // right or wrong.
        out[179..211].copy_from_slice(&data[179..211]);
        out
    };
    let path = |ending: &str| directory.0.join(format!("{name}{ending}"));
    let (path, bytes) = match kind {
        Kind::Las => (path(".las"), data.to_vec()),
        Kind::Laz => (path(".laz"), laz(data.to_vec(), None)),
        Kind::LazWithLax => {
            let bytes = laz(data.to_vec(), None);
            fs::write(path(".lax"), index(&las(bytes.clone()), cube)).unwrap();
            (path(".laz"), bytes)
        }
        Kind::Copc => (path(".copc.laz"), copc(data, cube)),
        Kind::Ept => {
            write_ept(&directory.0.join(name), data, cube);
            return directory.0.join(name).join("ept.json");
        }
    };
    fs::write(&path, bytes).unwrap();
    path
}

/// A LAStools index of a file, over the square of a cube.
pub fn index(file: &LasFile, ([x, y, _], half): Cube) -> Vec<u8> {
    let edges = [x - half, x + half, y - half, y + half].map(|v| v as f32);
    Index::of(&places(&whole(file)), 4, edges, 0, 2).write()
}

fn ept(data: &[u8], cube: Cube) -> (EptDataset, Directory) {
    let directory = directory();
    let path = &directory.0;
    write_ept(path, data, cube);
    let location = Location::local(path.join("ept.json"));
    let dataset = EptDataset::open(&byte_sources(), &location, MissingUnits::Fail);
    (dataset.unwrap_or_else(|e| panic!("{e}")), directory)
}

impl Made {
    /// A source of a catalog, opened by what it is.
    pub fn open(source: &CatalogSource) -> Self {
        let Location::Local(path) = source.location() else {
            panic!("a remote source")
        };
        if source.location().to_string().ends_with("ept.json") {
            let (sources, location) = (byte_sources(), source.location());
            let dataset = EptDataset::open(&sources, location, MissingUnits::Fail).unwrap();
            // Nothing of the repository goes with it.
            return Readers::Ept(Box::new(dataset), Directory(PathBuf::new())).into();
        }
        let file = LasFile::open(Arc::new(LocalFile::open(path.on_disk()).unwrap())).unwrap();
        if source.kind() == Some(SourceKind::Copc) {
            Readers::Copc(Box::new(CopcFile::new(file).unwrap())).into()
        } else {
            Readers::Las(file).into()
        }
    }

    /// A LAS file of the repository as a source of a kind; one with an octree
    /// has this cube, cut once.
    pub fn new(relative: &str, kind: Kind, cube: Cube) -> Self {
        let data = bytes(relative);
        let readers = match kind {
            Kind::Las => Readers::Las(las(data)),
            Kind::Laz => Readers::Las(las(laz(data, None))),
            Kind::LazWithLax => {
                let file = las(laz(data, None));
                let index = LaxIndex::parse(&index(&file, cube)).unwrap();
                let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
                let fits = index.check(file.point_count(), [xmin, ymin, xmax, ymax]);
                fits.unwrap();
                Readers::Lax(file, index)
            }
            Kind::Copc => {
                let location = Location::local("made.copc.laz");
                let source = MemorySource::new(location, copc(&data, cube));
                let file = CopcFile::open(Arc::new(source));
                Readers::Copc(Box::new(file.unwrap_or_else(|e| panic!("{e}"))))
            }
            Kind::Ept => {
                let (dataset, directory) = ept(&data, cube);
                Readers::Ept(Box::new(dataset), directory)
            }
        };
        readers.into()
    }

    /// The scales and offsets of X and Y.
    pub fn scaling(&self) -> [Scaling; 2] {
        let schema = match &self.readers {
            Readers::Las(file) | Readers::Lax(file, _) => file.schema(),
            Readers::Copc(file) => file.las().schema(),
            Readers::Ept(dataset, _) => dataset.schema(),
        };
        let [x, y, _] = schema.coordinates();
        [x, y]
    }

    /// A unit, decoded when it is first asked for.
    fn unit(&self, name: String, decode: impl FnOnce() -> PointCloud) -> Rc<PointCloud> {
        let mut kept = self.kept.borrow_mut();
        Rc::clone(kept.entry(name).or_insert_with(|| Rc::new(decode())))
    }

    /// The points of the units that the region needs, `None` for all, in the
    /// scale of the source.
    pub fn read(&self, region: Option<Region>) -> Vec<Rc<PointCloud>> {
        let all = Selection::all();
        match &self.readers {
            Readers::Las(file) => vec![self.unit(String::new(), || whole(file))],
            Readers::Lax(file, index) => {
                let Some(region) = region else {
                    return vec![self.unit(String::new(), || whole(file))];
                };
                let selected = file.select(&all);
                let candidates = file.candidates(index, &region, &selected);
                let reads = file.candidate_reads(&candidates, &selected).unwrap();
                let read = |r| {
                    let name = format!("{:?}", candidates.intervals());
                    self.unit(name, || {
                        file.read_candidates(r, &candidates, &selected).unwrap()
                    })
                };
                // One chunk of LAZ, so one read at most.
                assert!(reads.len() <= 1);
                reads.iter().map(read).collect()
            }
            Readers::Copc(file) => {
                let selected = file.las().select(&all);
                let query = Query {
                    region,
                    depth: None,
                };
                let nodes = file.nodes(&query, &selected).unwrap();
                let read = |n: &Node| {
                    let decode = || file.read(n, &selected).unwrap_or_else(|e| panic!("{e}"));
                    self.unit(n.key().to_string(), decode)
                };
                nodes.iter().map(read).collect()
            }
            Readers::Ept(dataset, _) => {
                let query = EptQuery {
                    region: region.as_ref().and_then(box_to_read),
                    depth: None,
                };
                let sources = byte_sources();
                let nodes = dataset.nodes(&sources, &query).unwrap();
                let read = |node: &EptNode| {
                    self.unit(node.key().to_string(), || {
                        let mut tiles = dataset.tiles(&sources, &[*node]).unwrap();
                        let tile = tiles.next().unwrap().unwrap().open().unwrap().unwrap();
                        tile.read_whole(&all).unwrap().unwrap()
                    })
                };
                nodes.iter().map(read).collect()
            }
        }
    }
}
