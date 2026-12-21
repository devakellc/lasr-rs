//! P0-6: fetches the tiles of a remote EPT dataset that touch a rectangle,
//! with a fixed number of connections kept open and reused, and optionally
//! decodes them on a thread pool while fetching and counts the points inside
//! the rectangle. Prints one RESULT line per run; spikes/tables.py makes the
//! tables of docs/benchmarks.md from them.
//!
//!   ept_fetch URL --rect XMIN,YMIN,XMAX,YMAX --connections N
//!       [--decode THREADS] [--expect POINTS] [--expect-tiles N]
//!       [--label TEXT] [--tiles 1] [--list 1] [--wait-limit MIB]
//!       [--throttle-limit N]
//!
//! `--decode 0` (the default) only fetches. `--tiles 1` also prints every
//! hierarchy file and every tile with its size. `--list 1` walks the
//! hierarchy and stops before the tiles. Nothing is written to disk.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use lasr_spikes::Args;
use lasr_spikes::ept::{EptInfo, Inside, Key, Rect, TileHeader, decode_and_count, read_hierarchy};
use lasr_spikes::remote::{Kind, Run, process_cpu, quantile};
use rayon::prelude::*;

/// Bytes fetched and not yet decoded, limited as IO-14 says: no request is
/// issued while the limit is reached.
struct Waiting {
    bytes: Mutex<u64>,
    freed: Condvar,
    limit: u64,
    peak: AtomicU64,
    stalls: AtomicU64,
    stall_ns: AtomicU64,
}

impl Waiting {
    fn admit(&self) {
        let mut b = self.bytes.lock().unwrap();
        if *b >= self.limit {
            let start = Instant::now();
            self.stalls.fetch_add(1, Relaxed);
            while *b >= self.limit {
                b = self.freed.wait(b).unwrap();
            }
            self.stall_ns
                .fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        }
    }

    fn add(&self, n: u64) {
        let mut b = self.bytes.lock().unwrap();
        *b += n;
        self.peak.fetch_max(*b, Relaxed);
    }

    fn release(&self, n: u64) {
        let mut b = self.bytes.lock().unwrap();
        *b -= n;
        self.freed.notify_all();
    }
}

/// The directory of `ept.json` and the query string of its URL, which every
/// derived URL carries (IO-41).
fn derive(url: &str, path: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (url, None),
    };
    let dir = &base[..base.rfind('/').map_or(0, |i| i + 1)];
    match query {
        Some(q) => format!("{dir}{path}?{q}"),
        None => format!("{dir}{path}"),
    }
}

fn dist(name: &str, mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    let q = |p| quantile(&v, p);
    format!(
        "{name}_n={} {name}_min={:.6} {name}_p10={:.6} {name}_p25={:.6} {name}_p50={:.6} \
         {name}_p75={:.6} {name}_p90={:.6} {name}_p99={:.6} {name}_max={:.6} {name}_mean={:.6}",
        v.len(),
        q(0.0),
        q(0.10),
        q(0.25),
        q(0.50),
        q(0.75),
        q(0.90),
        q(0.99),
        q(1.0),
        mean
    )
}

fn main() {
    let args = Args::parse();
    let url = args
        .positional
        .first()
        .cloned()
        .expect("usage: ept_fetch URL --rect XMIN,YMIN,XMAX,YMAX --connections N");
    let rect = Rect::parse(&args.get("rect", "")).unwrap_or_else(|e| panic!("{e}"));
    let connections = args.number("connections", 8);
    let decode = args.number("decode", 0);
    let expect = args.number("expect", 0) as u64;
    let expect_tiles = args.number("expect-tiles", 0);
    let label = args.get("label", "-");
    let print_tiles = args.number("tiles", 0) == 1;
    let list_only = args.number("list", 0) == 1;
    let wait_limit = args.number("wait-limit", 512) as u64 * 1024 * 1024;
    let throttle_limit = args.number("throttle-limit", 20) as u64;

    let pool = (decode > 0).then(|| lasr_spikes::pool(decode));
    let cpu0 = process_cpu();
    let run = Run::new(connections, throttle_limit);
    let check = |ok: bool, what: String| {
        if !ok {
            println!("CHECK FAIL label={label} conns={connections} decode={decode}: {what}");
            std::process::exit(2);
        }
    };

    // ept.json.
    let meta = run
        .get(Kind::Meta, 0, &url)
        .unwrap_or_else(|e| panic!("{e}"));
    let info = EptInfo::parse(&meta).unwrap_or_else(|e| panic!("{e}"));
    let meta_s = run.start.elapsed().as_secs_f64();
    if print_tiles {
        println!(
            "EPT points={} span={} bounds={:?} bounds_conforming={:?}",
            info.points, info.span, info.bounds, info.bounds_conforming
        );
        println!("RECT {:?} {:?}", rect.min, rect.max);
    }

    // The hierarchy, one depth of files after the other; the files of one
    // depth are fetched concurrently (IO-39).
    let mut tiles: Vec<(Key, u64)> = Vec::new();
    let mut pending = vec![Key::ROOT];
    let (mut hier_files, mut hier_bytes, mut hier_keys) = (0usize, 0u64, 0usize);
    let (mut hier_rounds, mut zero, mut outside) = (0usize, 0usize, 0usize);
    while !pending.is_empty() {
        hier_rounds += 1;
        let urls: Vec<String> = pending
            .iter()
            .map(|k| derive(&url, &format!("ept-hierarchy/{k}.json")))
            .collect();
        let bodies: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; urls.len()]);
        let ok = run.fetch_all(Kind::Hierarchy, &urls, connections, &|| {}, &|i, b| {
            bodies.lock().unwrap()[i] = Some(b);
        });
        if !ok {
            panic!("hierarchy: {:?}", run.error.lock().unwrap());
        }
        let mut next = Vec::new();
        for (key, body) in pending.iter().zip(bodies.into_inner().unwrap()) {
            let body = body.expect("hierarchy file missing");
            let page = read_hierarchy(&info, &rect, &body).unwrap_or_else(|e| panic!("{key}: {e}"));
            if print_tiles {
                println!(
                    "HIER {key} bytes={} keys={} tiles={} links={} zero={} outside={}",
                    body.len(),
                    page.keys,
                    page.tiles.len(),
                    page.links.len(),
                    page.zero,
                    page.outside
                );
            }
            hier_files += 1;
            hier_bytes += body.len() as u64;
            hier_keys += page.keys;
            zero += page.zero;
            outside += page.outside;
            tiles.extend(page.tiles);
            next.extend(page.links);
        }
        pending = next;
    }
    tiles.sort();
    let before = tiles.len();
    tiles.dedup_by_key(|t| t.0);
    check(tiles.len() == before, "a tile is listed twice".into());
    let hier_s = run.start.elapsed().as_secs_f64() - meta_s;
    let points_hier: u64 = tiles.iter().map(|t| t.1).sum();
    if expect_tiles > 0 {
        check(
            tiles.len() == expect_tiles,
            format!("{} tiles selected, expected {expect_tiles}", tiles.len()),
        );
    }
    if list_only {
        println!(
            "LIST tiles={} points_hier={points_hier} hier_files={hier_files} \
             hier_bytes={hier_bytes} hier_keys={hier_keys} hier_rounds={hier_rounds} \
             zero={zero} outside={outside}",
            tiles.len()
        );
        return;
    }

    // The tiles.
    let urls: Vec<String> = tiles
        .iter()
        .map(|(k, _)| derive(&url, &format!("ept-data/{k}.laz")))
        .collect();
    let sizes: Vec<AtomicU64> = tiles.iter().map(|_| AtomicU64::new(0)).collect();
    let header_points: Vec<AtomicU64> = tiles.iter().map(|_| AtomicU64::new(0)).collect();
    let waiting = Waiting {
        bytes: Mutex::new(0),
        freed: Condvar::new(),
        limit: wait_limit,
        peak: AtomicU64::new(0),
        stalls: AtomicU64::new(0),
        stall_ns: AtomicU64::new(0),
    };
    let tiles_start = Instant::now();
    let note = |i: usize, b: &[u8]| -> Result<(), String> {
        sizes[i].store(b.len() as u64, Relaxed);
        let h = TileHeader::parse(b)?;
        header_points[i].store(h.points, Relaxed);
        Ok(())
    };
    let mut counted = Inside::default();
    let mut decode_errors = Vec::new();
    let fetched = match &pool {
        None => run.fetch_all(Kind::Tile, &urls, connections, &|| {}, &|i, b| {
            if let Err(e) = note(i, &b) {
                run.fail(format!("{}: {e}", tiles[i].0));
            }
        }),
        Some(pool) => {
            let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
            let (waiting, rect) = (&waiting, &rect);
            std::thread::scope(|s| {
                let decoder = s.spawn(move || {
                    pool.install(|| {
                        rx.into_iter()
                            .par_bridge()
                            .map_init(Vec::new, |scratch, (i, bytes)| {
                                let r = decode_and_count(&bytes, rect, scratch);
                                waiting.release(bytes.len() as u64);
                                (i, r)
                            })
                            .collect::<Vec<_>>()
                    })
                });
                let ok = run.fetch_all(
                    Kind::Tile,
                    &urls,
                    connections,
                    &|| waiting.admit(),
                    &|i, b| match note(i, &b) {
                        Ok(()) => {
                            waiting.add(b.len() as u64);
                            tx.send((i, b)).expect("the decoder stopped");
                        }
                        Err(e) => run.fail(format!("{}: {e}", tiles[i].0)),
                    },
                );
                drop(tx);
                for (i, r) in decoder.join().expect("decoder panicked") {
                    match r {
                        Ok(c) => {
                            if c.decoded != tiles[i].1 {
                                decode_errors.push(format!(
                                    "{}: {} points decoded, hierarchy {}",
                                    tiles[i].0, c.decoded, tiles[i].1
                                ));
                            }
                            counted += c;
                        }
                        Err(e) => decode_errors.push(format!("{}: {e}", tiles[i].0)),
                    }
                }
                ok
            })
        }
    };
    let tiles_s = tiles_start.elapsed().as_secs_f64();
    let wall_s = run.start.elapsed().as_secs_f64();
    let cpu1 = process_cpu();
    if !fetched {
        println!(
            "ABORT label={label} conns={connections} decode={decode}: {}",
            run.error.lock().unwrap().clone().unwrap_or_default()
        );
        std::process::exit(3);
    }

    // Checks of every run: every tile arrived whole, as a LAS file whose
    // header counts the points the hierarchy gives; when decoding, every
    // point was decoded and the count inside the rectangle is the expected
    // one.
    let requests = run.requests.lock().unwrap().clone();
    let of = |k: Kind| requests.iter().filter(move |r| r.kind == k);
    let tile_requests = of(Kind::Tile).count();
    check(
        tile_requests == tiles.len(),
        format!("{tile_requests} tile answers for {} tiles", tiles.len()),
    );
    for (i, (key, n)) in tiles.iter().enumerate() {
        let h = header_points[i].load(Relaxed);
        check(h == *n, format!("{key}: header {h} points, hierarchy {n}"));
    }
    let tile_bytes: u64 = sizes.iter().map(|s| s.load(Relaxed)).sum();
    check(
        tile_bytes == of(Kind::Tile).map(|r| r.bytes).sum::<u64>(),
        "tile bytes".into(),
    );
    check(decode_errors.is_empty(), decode_errors.join("; "));
    if pool.is_some() {
        check(
            counted.decoded == points_hier,
            format!(
                "{} points decoded, hierarchy {points_hier}",
                counted.decoded
            ),
        );
        if expect > 0 {
            check(
                counted.inside == expect,
                format!(
                    "{} points inside, expected {expect} (on the west or south edge {}, \
                     on the east or north edge {})",
                    counted.inside, counted.on_min_edge, counted.on_max_edge
                ),
            );
        }
    }

    if print_tiles {
        for (i, (key, n)) in tiles.iter().enumerate() {
            println!("TILE {key} points={n} bytes={}", sizes[i].load(Relaxed));
        }
    }
    let statuses = {
        let mut s = run.statuses.lock().unwrap().clone();
        s.sort();
        s.iter()
            .map(|(c, n)| format!("{c}:{n}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let c = &run.counters;
    let meta_bytes: u64 = of(Kind::Meta).map(|r| r.bytes).sum();
    let last_start = of(Kind::Tile).map(|r| r.start).fold(0.0, f64::max);
    let first_tile = of(Kind::Tile)
        .map(|r| r.start)
        .fold(f64::INFINITY, f64::min);
    let decoded = if pool.is_some() {
        format!(
            " decoded={} inside={} on_min_edge={} on_max_edge={} peak_waiting={} \
             stalls={} stall_s={:.3}",
            counted.decoded,
            counted.inside,
            counted.on_min_edge,
            counted.on_max_edge,
            waiting.peak.load(Relaxed),
            waiting.stalls.load(Relaxed),
            waiting.stall_ns.load(Relaxed) as f64 * 1e-9
        )
    } else {
        String::new()
    };
    println!(
        "RESULT ept label={label} conns={connections} decode={decode} wall_s={wall_s:.3} \
         meta_s={meta_s:.3} hier_s={hier_s:.3} tiles_s={tiles_s:.3} first_tile_s={:.3} \
         last_start_s={:.3} tiles={} tile_bytes={tile_bytes} points_hier={points_hier} \
         hier_files={hier_files} hier_bytes={hier_bytes} hier_keys={hier_keys} \
         hier_rounds={hier_rounds} meta_bytes={meta_bytes} requests={} bytes={} \
         connections={} connect_s={:.3} server_closes={} resolves={} resolve_s={:.4} \
         retries={} throttled={} statuses={statuses} user_s={:.2} sys_s={:.2}{decoded} \
         checked=1",
        first_tile - (meta_s + hier_s),
        last_start - (meta_s + hier_s),
        tiles.len(),
        requests.len(),
        requests.iter().map(|r| r.bytes).sum::<u64>(),
        c.connections.load(Relaxed),
        c.connect_ns.load(Relaxed) as f64 * 1e-9,
        run.server_closes.load(Relaxed),
        c.resolves.load(Relaxed),
        c.resolve_ns.load(Relaxed) as f64 * 1e-9,
        run.retries.load(Relaxed),
        run.throttled.load(Relaxed),
        cpu1.0 - cpu0.0,
        cpu1.1 - cpu0.1,
    );
    println!(
        "DIST label={label} conns={connections} decode={decode} {} {} {}",
        dist("total", of(Kind::Tile).map(|r| r.total).collect()),
        dist("headers", of(Kind::Tile).map(|r| r.headers).collect()),
        dist("hier", of(Kind::Hierarchy).map(|r| r.total).collect()),
    );
    // Megabytes per second of the body of each tile request of 200 kB or
    // more: what one connection delivers once the answer has started.
    println!(
        "DIST label={label} conns={connections} decode={decode} {} {}",
        dist(
            "size",
            sizes.iter().map(|s| s.load(Relaxed) as f64).collect()
        ),
        dist(
            "body_mbps",
            of(Kind::Tile)
                .filter(|r| r.bytes >= 200_000)
                .map(|r| r.bytes as f64 / 1e6 / (r.total - r.headers).max(1e-6))
                .collect()
        ),
    );
}
