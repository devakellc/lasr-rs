//! QR-4 on the reads alone: a rectangle of a remote dataset cut into chunks,
//! each with its buffer, asks for every tile once, and with a small limit for
//! what is kept (IO-12) it asks again for those that were dropped, and counts
//! them (IO-13). From the local test server, which serves the recording of the
//! remote benchmark query (plan 2.3), and in the tests that always run the
//! synthetic dataset.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use lasrust_core::grid::BoundingBox;
use lasrust_io::ept::{EptDataset, EptKey, EptNode, EptQuery, MissingUnits};
use lasrust_io::{ByteSources, Counts, Environment, HttpSettings, Location, Units};

use super::test_server::TestServer;
use super::{SYNTHETIC, golden};

/// A rectangle, the buffer of its chunks, and how the chunks are read.
#[derive(Clone, Copy)]
struct Case<'a> {
    dir: &'a Path,
    rectangle: [f64; 4],
    buffer: f64,
    /// The rectangle is cut into this many chunks each way.
    cuts: u32,
    /// The limit of IO-12, when it is not the default.
    limit: Option<u64>,
    /// The chunks read at the same time.
    at_once: usize,
}

/// What a case cost.
struct Cost {
    /// The tiles that touch the rectangle grown by the buffer, and their bytes.
    tiles: usize,
    bytes: u64,
    /// The tiles that each chunk needs, added up, and their bytes.
    needed: usize,
    needed_bytes: u64,
    points: Counts,
}

impl Case<'_> {
    /// The rectangle, or a part of it, grown by the buffer.
    fn grown(&self, [xmin, ymin, xmax, ymax]: [f64; 4]) -> EptQuery {
        let by = self.buffer;
        let grown = BoundingBox::new(xmin - by, ymin - by, xmax + by, ymax + by);
        EptQuery {
            region: Some(grown.unwrap()),
            depth: None,
        }
    }

    /// The chunks, row by row from the north-west as those of a grid (DM-18).
    fn chunks(&self) -> Vec<EptQuery> {
        let [xmin, ymin, xmax, ymax] = self.rectangle;
        let cuts = f64::from(self.cuts);
        let (width, height) = ((xmax - xmin) / cuts, (ymax - ymin) / cuts);
        let place = |row: u32, column: u32| {
            let (x, y) = (
                xmin + width * f64::from(column),
                ymax - height * f64::from(row),
            );
            self.grown([x, y - height, x + width, y])
        };
        (0..self.cuts)
            .flat_map(|row| (0..self.cuts).map(move |column| (row, column)))
            .map(|(row, column)| place(row, column))
            .collect()
    }

    /// The length of the tile of a node in the recording.
    fn size(&self, key: EptKey) -> u64 {
        let path = self.dir.join(format!("ept-data/{key}.laz"));
        fs::metadata(path).unwrap().len()
    }

    /// Reads the chunks, and checks that each is given its tiles, every one
    /// whole, and that the counters say what the server saw.
    fn read(&self) -> Cost {
        let server = TestServer::start();
        server.serve_dir(self.dir);
        let mut settings = HttpSettings::default();
        if let Some(limit) = self.limit {
            settings.scheduler.max_shared_bytes = limit;
        }
        let sources = ByteSources::new(settings, Environment::default());
        let location = Location::parse(&server.url("/ept.json")).unwrap();
        let ept = EptDataset::open(&sources, &location, MissingUnits::Fail).unwrap();

        let whole = ept.nodes(&sources, &self.grown(self.rectangle)).unwrap();
        let sizes: BTreeMap<EptKey, u64> = (whole.iter())
            .map(|node| (node.key(), self.size(node.key())))
            .collect();
        // Every node but the probe tile, which is in memory, is a unit.
        let (mut reads, mut nodes) = (Vec::new(), Vec::<EptNode>::new());
        let mut unit_of = BTreeMap::new();
        let (mut needed, mut needed_bytes) = (0, 0);
        let mut chunks = Vec::new();
        for query in self.chunks() {
            let of_chunk = ept.nodes(&sources, &query).unwrap();
            needed += of_chunk.len();
            needed_bytes += (of_chunk.iter())
                .map(|node| sizes[&node.key()])
                .sum::<u64>();
            let mut units = Vec::new();
            for node in of_chunk {
                if let Some(&unit) = unit_of.get(&node.key()) {
                    units.push(unit);
                } else if let Some(read) = ept.read_of(&sources, &node).unwrap() {
                    unit_of.insert(node.key(), reads.len());
                    units.push(reads.len());
                    reads.push(read);
                    nodes.push(node);
                }
            }
            chunks.push(units);
        }
        assert_eq!(nodes.len() + 1, sizes.len(), "the chunks need every tile");

        let units = Units::new(reads, chunks.clone());
        let next = AtomicUsize::new(0);
        let read = || {
            loop {
                let chunk = next.fetch_add(1, Ordering::Relaxed);
                let Some(wanted) = chunks.get(chunk) else {
                    return;
                };
                let mut given = BTreeSet::new();
                for (unit, bytes) in units.chunk(chunk) {
                    let bytes = bytes.unwrap();
                    assert!(bytes.starts_with(b"LASF"));
                    assert_eq!(bytes.len() as u64, sizes[&nodes[unit].key()]);
                    assert!(given.insert(unit), "a tile is given once");
                }
                assert_eq!(given, wanted.iter().copied().collect());
            }
        };
        thread::scope(|scope| {
            for _ in 0..self.at_once {
                scope.spawn(read);
            }
        });

        let points = sources.counts().total.points;
        let mut asked: BTreeMap<String, u64> = BTreeMap::new();
        for seen in server.seen() {
            *asked.entry(seen.path().to_owned()).or_default() += 1;
        }
        let of_tiles = |path: &&String| path.starts_with("/ept-data/");
        let tiles = asked.keys().filter(of_tiles).count();
        assert_eq!(tiles, sizes.len(), "every tile is asked for");
        // Whatever is no tile, `ept.json` and the pages, is asked for once.
        let of_others = |(path, _): &(&String, &u64)| !path.starts_with("/ept-data/");
        assert!(asked.iter().filter(of_others).all(|(_, &times)| times == 1));
        let beyond: u64 = (asked.iter().filter(|(path, _)| of_tiles(path)))
            .map(|(_, times)| times - 1)
            .sum();
        assert_eq!(points.refetched, beyond, "IO-13");
        assert_eq!(points.requests, tiles as u64 + beyond);
        assert_eq!((points.retries, points.stopped), (0, 0));
        Cost {
            tiles,
            bytes: sizes.values().sum(),
            needed,
            needed_bytes,
            points,
        }
    }

    /// Within the limit: every tile once, and no byte more.
    fn meets_qr_4(&self) -> Cost {
        let cost = self.read();
        assert!(cost.needed > cost.tiles, "the chunks share tiles");
        assert_eq!(cost.points.refetched, 0);
        assert_eq!(cost.points.requests, cost.tiles as u64);
        // QR-4 allows 1.05 times.
        assert_eq!(cost.points.bytes, cost.bytes);
        cost
    }

    /// Beyond it: some more than once, but no more often than they are needed.
    /// Of chunks read together it depends on time whether any is dropped before
    /// the last of them has it.
    fn drops_tiles(&self) -> Cost {
        let cost = self.read();
        assert!(cost.points.refetched > 0 || self.at_once > 1);
        assert!(cost.points.requests <= cost.needed as u64);
        assert_eq!(cost.points.bytes > cost.bytes, cost.points.refetched > 0);
        cost
    }
}

/// The synthetic dataset, whose 10 tiles lie in a square of 100 m, cut into 4,
/// 16 and 64 chunks.
#[test]
fn chunks_that_share_tiles_ask_for_each_once() {
    let dir = golden::path(SYNTHETIC);
    let (x, y) = (500_000.0, 4_400_000.0);
    for cuts in [2, 4, 8] {
        for at_once in [1, 4] {
            let case = Case {
                dir: &dir,
                rectangle: [x + 5.0, y + 5.0, x + 95.0, y + 95.0],
                buffer: 5.0,
                cuts,
                limit: None,
                at_once,
            };
            let cost = case.meets_qr_4();
            let limit = Some(cost.bytes / 8);
            Case { limit, ..case }.drops_tiles();
            let limit = Some(0);
            let none = Case { limit, ..case }.drops_tiles();
            // Without anything kept, a tile is there again only for chunks that
            // are read together. The probe tile, which every chunk needs here,
            // is in memory.
            if at_once == 1 {
                let probe = (cuts * cuts) as usize - 1;
                assert_eq!(none.points.requests, (none.needed - probe) as u64);
            }
        }
    }
}

/// The recording of the remote benchmark query, in the data directory.
fn recording() -> PathBuf {
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let dir = PathBuf::from(data).join("replay/AZ_BrawleyRillito_TL_2018");
    assert!(
        dir.join("ept.json").is_file(),
        "{} is not there: tools/data/fetch.py --group replay",
        dir.display()
    );
    dir
}

/// The remote benchmark query (plan 2.3) with buffers of 20 m, at the default
/// limit of IO-12 and at 16 MiB. It prints what `docs/benchmarks.md` records.
#[test]
#[ignore = "needs the recording: tools/data/fetch.py --group replay, LASRUST_DATA"]
fn replay_of_the_remote_benchmark_query() {
    let dir = recording();
    for cuts in [2, 4, 8] {
        for at_once in [1, 4] {
            let case = Case {
                dir: &dir,
                rectangle: [-12_416_511.5, 3_755_441.5, -12_410_150.5, 3_761_802.5],
                buffer: 20.0,
                cuts,
                limit: None,
                at_once,
            };
            let cost = case.meets_qr_4();
            assert_eq!((cost.tiles, cost.bytes), (1592, 390_893_192));
            let limit = Some(16 << 20);
            let dropped = Case { limit, ..case }.drops_tiles();
            println!(
                "{} chunks, {at_once} at once: {} needed, {} bytes; {} requests, {} bytes; with 16 MiB {} \
                 again, {} bytes",
                cuts * cuts,
                cost.needed,
                cost.needed_bytes,
                cost.points.requests,
                cost.points.bytes,
                dropped.points.refetched,
                dropped.points.bytes,
            );
        }
    }
}
