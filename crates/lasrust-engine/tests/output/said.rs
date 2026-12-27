//! The progress, the logs (EN-48) and the report (EN-49).

use std::io::Write;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lasrust_engine::Location;
use lasrust_engine::output::{Claims, OutputPath};
use lasrust_engine::pipeline::{CatalogOptions, Options, Pipeline, stages};
use lasrust_engine::platform::Signal;
use lasrust_engine::progress::{
    ChunkEnd, Done, LogFile, Processing, ProfileFile, Progress, StageTime,
};
use lasrust_engine::report::{MAX_LISTED, Outcome, RunReport, StageReport, Volume};
use lasrust_io::copc::{MissingPage, MissingPages, VoxelKey};
use lasrust_io::ept::{EptKey, EptUnit, SkippedUnit, SkippedUnits};
use lasrust_io::{HostCounts, IoCounts};
use serde_json::{Value, json as value};

use super::{Dir, schema};

const SIGNED: &str = "https://user:SECRET@host/a.las?X-Amz-Signature=SECRET";

fn text(dir: &Dir, name: &str) -> OutputPath {
    let mut claims = Claims::new([]).unwrap();
    claims.claim_text("log_file", &dir.path(name)).unwrap()
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn done(chunks: usize) -> Done {
    Done {
        chunks,
        points: chunks as u64 * 1_500_000,
        bytes: 0,
    }
}

/// What was printed.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);

impl Write for Screen {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Screen {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[test]
fn the_progress_file_holds_the_percentage() {
    let dir = Dir::new();
    let mut progress = Progress::start(3, Some(text(&dir, "new/progress.txt")), None).unwrap();
    let read = || dir.read("new/progress.txt");
    assert_eq!(read(), "0");
    progress.update(&done(1), ms(200)).unwrap();
    assert_eq!(read(), "33.3333");
    // Ten times a second at most.
    progress.update(&done(2), ms(250)).unwrap();
    assert_eq!(read(), "33.3333");
    progress.update(&done(2), ms(300)).unwrap();
    assert_eq!(read(), "66.6667");
    // The files of the run do not have their names yet.
    progress.update(&done(3), ms(900)).unwrap();
    assert_eq!(read(), "99.9999");
    progress.finish(&done(3)).unwrap();
    assert_eq!(read(), "100");
    // As lasR's, but for the line end that the golden file has.
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/processing_log_files/progress.txt"
    );
    assert_eq!(std::fs::read_to_string(golden).unwrap().trim_end(), "100");
}

/// A progress file that cannot be written any more is told of once.
#[test]
fn a_progress_file_that_fails_does_not_fail_twice() {
    let dir = Dir::new();
    let mut progress = Progress::start(9, Some(text(&dir, "d/p.txt")), None).unwrap();
    std::fs::remove_file(dir.path("d/p.txt")).unwrap();
    std::fs::create_dir(dir.path("d/p.txt")).unwrap();
    let error = progress.update(&done(1), ms(200)).unwrap_err().to_string();
    assert!(error.contains("p.txt"), "{error}");
    progress.update(&done(2), ms(400)).unwrap();
    progress.finish(&done(9)).unwrap();
}

#[test]
fn a_terminal_has_one_line() {
    let screen = Screen::default();
    let mut progress = Progress::start(4, None, Some((Box::new(screen.clone()), true))).unwrap();
    progress.update(&done(1), ms(0)).unwrap();
    progress.update(&done(2), ms(99)).unwrap();
    assert!(progress.message("warning: x"));
    let mut last = done(4);
    last.bytes = 12_345_678;
    progress.finish(&last).unwrap();
    let first = " 25 %, chunk 1 of 4, 1,500,000 points";
    let blank = " ".repeat(first.len());
    assert_eq!(
        screen.text(),
        format!(
            "\r{first}\r{blank}\rwarning: x\n\r100 %, chunk 4 of 4, 6,000,000 points, 12.3 MB \
             fetched\n"
        )
    );
}

#[test]
fn a_file_has_a_line_for_each_tenth() {
    let screen = Screen::default();
    let mut progress =
        Progress::start(1000, None, Some((Box::new(screen.clone()), false))).unwrap();
    for chunk in 0..=1000 {
        progress.update(&done(chunk), ms(chunk as u64)).unwrap();
    }
    progress.finish(&done(1000)).unwrap();
    let said = screen.text();
    let starts: Vec<&str> = said
        .lines()
        .map(|l| l.split(" %").next().unwrap())
        .collect();
    assert_eq!(
        starts,
        [
            "  0", " 10", " 20", " 30", " 40", " 50", " 60", " 70", " 80", " 90", "100"
        ]
    );
    assert!(!said.contains('\r'));
    // A caller prints itself what nothing shows.
    let mut hidden = Progress::start(1, None, None).unwrap();
    assert!(!hidden.message("x"));
}

/// D452: beside the buffer of a run, that of the pieces of files that are run alone.
#[test]
fn the_log_has_the_buffer_of_pieces() {
    let dir = Dir::new();
    let mut run = Processing {
        reads_points: true,
        is_streaming: false,
        buffer: 0.0,
        buffer_of_pieces: Some(11.25),
        asked: 0.0,
        threads: NonZeroUsize::MIN,
        memory: 1 << 30,
        chunks: 4,
    };
    LogFile::create(&text(&dir, "log.txt"), &run).unwrap();
    let said = "\n  Buffer: 0.0, and 11.25 for the pieces of a file, from that file\n";
    assert!(dir.read("log.txt").contains(said));
    // One of 0 is none.
    run.buffer_of_pieces = Some(0.0);
    LogFile::create(&text(&dir, "none.txt"), &run).unwrap();
    assert!(dir.read("none.txt").contains("\n  Buffer: 0.0\n"));
}

#[test]
fn the_log_has_the_options_and_a_line_for_each_chunk() {
    let dir = Dir::new();
    let run = Processing {
        reads_points: true,
        is_streaming: false,
        buffer: 10.0,
        buffer_of_pieces: None,
        asked: 5.0,
        threads: NonZeroUsize::new(8).unwrap(),
        memory: 3 << 30,
        chunks: 4,
    };
    let log = LogFile::create(&text(&dir, "log.txt"), &run).unwrap();
    let failed = format!("cannot read {SIGNED}: no\nanswer");
    log.chunk(1, "b", ChunkEnd::Completed, 12, ms(1250))
        .unwrap();
    // It is read while the run goes on.
    assert!(
        dir.read("log.txt")
            .ends_with("Chunk 2/4 (b): 12 points, 1.25 s, completed\n")
    );
    log.chunk(0, "a\n\u{1b}[31m", ChunkEnd::Empty, 0, ms(0))
        .unwrap();
    log.chunk(2, "c", ChunkEnd::Stopped, 0, ms(0)).unwrap();
    log.chunk(3, "d", ChunkEnd::Failed(&failed), 0, ms(0))
        .unwrap();
    log.message(&format!("warning of {SIGNED}")).unwrap();
    assert_eq!(
        dir.read("log.txt"),
        "File processing options:\n  Read points: true\n  Streamable: false\n  Buffer: 10, not the 5 \
         asked for: the stages need more\n  Threads: 8\n  Memory: 3.0 GiB\n  Chunks: 4\n\n\
         Chunk 2/4 (b): 12 points, 1.25 s, completed\n\
         Chunk 1/4 (a\\n\\u{1b}[31m): 0 points, 0.00 s, completed without points\n\
         Chunk 3/4 (c): 0 points, 0.00 s, stopped\n\
         Chunk 4/4 (d): 0 points, 0.00 s, ERROR: cannot read https://...\\nanswer\n\
         warning of https://...\n"
    );
}

#[test]
fn the_timings_have_the_columns_of_lasr() {
    let dir = Dir::new();
    let profile = ProfileFile::create(&text(&dir, "profile.csv")).unwrap();
    let time = StageTime {
        stage: "summarise",
        start: ms(1500),
        end: ms(2004),
        thread: 1,
        chunk: 7,
    };
    profile.stage(&time).unwrap();
    let made = dir.read("profile.csv");
    assert_eq!(
        made,
        "name, start, end, thread, chunk\nsummarise, 1.50, 2.00, 1, 7\n"
    );
    let golden = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/processing_log_files/profile.json"
    );
    let golden = std::fs::read_to_string(golden).unwrap();
    assert!(made.starts_with(golden.trim_end()));
}

#[cfg(target_os = "linux")]
#[test]
fn a_log_on_a_full_disk_fails_once() {
    let full = std::path::Path::new("/dev/full");
    let mut claims = Claims::new([]).unwrap();
    let output = claims.claim_text("profile_file", full).unwrap();
    let error = ProfileFile::create(&output).unwrap_err().to_string();
    assert!(error.starts_with("cannot write '/dev/full'"), "{error}");
    let error = lasrust_engine::output::write_text(&output, "x").unwrap_err();
    assert!(error.to_string().contains("/dev/full"), "{error}");
}

fn json(report: &RunReport) -> Value {
    let text = report.to_json();
    assert!(text.ends_with("}\n") && !text.contains("SECRET"), "{text}");
    let report = serde_json::from_str(&text).unwrap();
    schema::assert_valid("report", &report);
    report
}

/// The schema refuses a report without one of its keys, with one that has another name,
/// or with one of another type. Gives how many keys there are.
fn refused_without_its_keys(made: &Value) -> usize {
    let of_report = schema::schema("report");
    let mut keys = 0;
    let mut open = vec![String::new()];
    while let Some(parent) = open.pop() {
        let Some(members) = made.pointer(&parent).unwrap().as_object() else {
            if made.pointer(&format!("{parent}/0")).is_some() {
                open.push(format!("{parent}/0"));
            }
            continue;
        };
        for key in members.keys() {
            open.push(format!("{parent}/{key}"));
            // The names of the servers are not those of the schema.
            if parent == "/io/hosts" {
                continue;
            }
            let old = made.pointer(&format!("{parent}/{key}")).unwrap();
            for another in [
                None,
                Some((format!("{key}_"), old.clone())),
                Some((key.clone(), value!({"of": "another type"}))),
            ] {
                let mut wrong = made.clone();
                let members = wrong.pointer_mut(&parent).unwrap().as_object_mut().unwrap();
                members.remove(key);
                members.extend(another);
                assert!(
                    !schema::errors(&of_report, &wrong).is_empty(),
                    "{parent}/{key}"
                );
            }
            keys += 1;
        }
    }
    keys
}

#[test]
fn the_report_holds_what_en_49_asks_for() {
    let files = vec![Location::parse("a.las").unwrap()];
    let stage = stages::reader_coverage(&[], None).unwrap();
    let pipeline =
        Pipeline::new(CatalogOptions::new(files), Options::default(), vec![stage]).unwrap();
    let mut io = IoCounts::default();
    let mut host = HostCounts::default();
    host.points.bytes = 7;
    let points = &mut host.points;
    (points.requests, points.retries, points.throttled) = (11, 12, 13);
    (points.refetched, points.stopped) = (14, 15);
    host.metadata.waiting = ms(500);
    host.connections = 2;
    io.hosts.insert("host:443".into(), host.clone());
    io.total = host;
    let mut report = RunReport::default();
    report.time = ms(1500);
    report.syncing = ms(750);
    report.threads = 8;
    report.memory_budget = 1 << 30;
    report.peak_memory = Some(5);
    report.chunks = 3;
    report.buffer = 2.5;
    report.estimated = Volume {
        points_decoded: Some(10),
        points_kept: Some(9),
        bytes: Some(8),
        chunk_memory: Some(6),
    };
    report.stages.push(StageReport {
        stage: pipeline.stage_name(0).unwrap(),
        time: ms(250),
        points_in: 0,
        points_out: 9,
    });
    report.io = io;
    assert_eq!(json(&report)["outcome"], "completed");
    let signed = Location::parse(SIGNED.replace("user:SECRET@", "").as_str()).unwrap();
    report.failed_chunk(2, "c", &format!("reading {SIGNED} failed"), &[]);
    report.failed_chunk(0, "a\u{9b}", &"short", &["o/a.las".into()]);
    report.outside_bounds(1, &signed, 4, 1);
    report.outside_bounds(0, &signed, 0, 0);
    report.warning(&format!("odd {SIGNED}"));
    report.partial_file(std::path::Path::new("o/a.las.0123.part"));
    report.new_file("o/b.las");
    let made = json(&report);
    assert_eq!(made["outcome"], "incomplete");
    assert_eq!(made["seconds"], 1.5);
    assert_eq!(made["seconds_syncing"], 0.75);
    assert_eq!(made["new_files"]["listed"][0], "o/b.las");
    assert_eq!(made["memory"]["peak"], 5);
    let estimated = value!({
        "points_decoded": 10, "points_kept": 9, "bytes": 8, "chunk_memory": 6,
    });
    assert_eq!(made["plan"]["estimated"], estimated);
    assert_eq!(made["plan"]["measured"]["points_decoded"], Value::Null);
    assert_eq!(made["stages"][0]["stage"], "reader");
    assert_eq!(made["stages"][0]["number"], 1);
    assert_eq!(made["stages"][0]["points_out"], 9);
    let of_points = value!({
        "bytes": 7, "requests": 11, "retries": 12, "throttled": 13, "refetched": 14,
        "stopped": 15, "seconds_waiting": 0.0,
    });
    assert_eq!(made["io"]["hosts"]["host:443"]["points"], of_points);
    assert_eq!(made["io"]["total"]["metadata"]["seconds_waiting"], 0.5);
    // In chunk order (EN-44).
    let failed = &made["failed_chunks"];
    assert_eq!(failed["listed"][0]["name"], "a\u{9b}");
    assert_eq!(failed["listed"][0]["files"], value!(["o/a.las"]));
    assert_eq!(failed["listed"][1]["index"], 2);
    assert_eq!(failed["listed"][1]["error"], "reading https://...");
    assert_eq!(
        made["outside_bounds"]["listed"][0]["location"],
        "https://host/a.las"
    );
    assert_eq!(made["outside_bounds"]["without_owner"], 1);
    assert_eq!(made["warnings"]["listed"][0], "odd https://...");
    assert_eq!(made["partial_files"]["listed"][0], "o/a.las.0123.part");
    // Nothing that acts on a terminal.
    assert!(!report.to_json().contains('\u{9b}'));

    let keys = refused_without_its_keys(&made);
    assert!(keys > 60, "{keys}");
    for (at, value) in [
        ("/format", value!(2)),
        ("/outcome", value!("failed")),
        ("/error", value!("why")),
        ("/signal", value!("SIGINT")),
        ("/seconds", value!(-1.0)),
        ("/stages/0/number", value!(0)),
    ] {
        let mut wrong = made.clone();
        *wrong.pointer_mut(at).unwrap() = value;
        assert!(
            !schema::errors(&schema::schema("report"), &wrong).is_empty(),
            "{at}"
        );
    }

    report.outcome = Outcome::Failed(format!("no {SIGNED}"));
    assert_eq!(json(&report)["error"], "no https://...");
    for (signal, name) in [
        (None, value!(null)),
        (Some(Signal::Interrupt), value!("SIGINT")),
        (Some(Signal::Terminate), value!("SIGTERM")),
        (Some(Signal::HangUp), value!("SIGHUP")),
        (Some(Signal::ProcessorTime), value!("SIGXCPU")),
    ] {
        report.outcome = Outcome::Interrupted(signal);
        let made = json(&report);
        let of_end = ["outcome", "error", "signal"].map(|key| made[key].clone());
        assert_eq!(of_end, [value!("interrupted"), value!(null), name]);
        for wrong in [value!("SIGKILL"), value!(2)] {
            let mut made = made.clone();
            made["signal"] = wrong;
            assert!(!schema::errors(&schema::schema("report"), &made).is_empty());
        }
    }
}

/// The reasons of what was left out come from errors, as the others do.
#[test]
fn the_reasons_of_units_left_out_hold_no_secret() {
    let key = EptKey::new(0, 0, 0, 0).unwrap();
    let host = Location::parse("https://host/ept.json").unwrap();
    let mut report = RunReport::default();
    report.skipped_units(&SkippedUnits {
        named: vec![SkippedUnit {
            location: host.clone(),
            unit: EptUnit::Tile,
            key,
            points: None,
            reason: format!("no {SIGNED}"),
        }],
        other_pages: 0,
        other_tiles: 0,
        other_tile_points: 0,
    });
    let page = MissingPage {
        key: VoxelKey::ROOT,
        bytes: 0..1,
        error: lasrust_io::Error::InvalidLocation {
            location: SIGNED.into(),
            reason: "no",
        },
    };
    let missing = MissingPages {
        named: vec![std::sync::Arc::new(page)],
        others: 0,
    };
    report.missing_pages(&host, &missing);
    let made = json(&report);
    let page = &made["skipped_units"]["pages"]["listed"][0];
    assert_eq!(page["reason"], "invalid location 'https://...");
    let tile = &made["skipped_units"]["tiles"]["listed"][0];
    assert_eq!(tile["reason"], "no https://...");
    refused_without_its_keys(&made);
}

/// Every list has an end, and the report says what it leaves out: the first
/// chunks are named whatever order they fail in.
#[test]
fn lists_are_bounded() {
    let mut report = RunReport::default();
    let count = MAX_LISTED + 500;
    for index in (0..count).rev() {
        report.failed_chunk(index, "c", &"no", &[]);
        report.warning(&index);
        report.partial_file(std::path::Path::new("x"));
        report.outside_bounds(index, &Location::parse("a.las").unwrap(), 2, 1);
    }
    let unit = |unit: EptUnit, x: u32| SkippedUnit {
        location: Location::parse("https://host/t.laz?SECRET").unwrap(),
        unit,
        key: EptKey::new(12, x, 0, 0).unwrap(),
        points: (unit == EptUnit::Tile).then_some(10),
        reason: "404".into(),
    };
    // Two datasets with 600 of each kind, and what they counted beside.
    for _ in 0..2 {
        let kinds = [EptUnit::Page, EptUnit::Tile];
        report.skipped_units(&SkippedUnits {
            named: kinds
                .iter()
                .flat_map(|&k| (0..600).map(move |x| unit(k, x)))
                .collect(),
            other_pages: 3,
            other_tiles: 5,
            other_tile_points: 50,
        });
    }
    let missing = MissingPages {
        named: Vec::new(),
        others: 4,
    };
    report.missing_pages(&Location::parse("a.copc.laz").unwrap(), &missing);
    assert_eq!(report.failed_chunks(), count as u64);
    let made = json(&report);
    let check = |list: &Value, others: u64| {
        assert_eq!(list["listed"].as_array().unwrap().len(), MAX_LISTED);
        assert_eq!(list["others"], others);
    };
    check(&made["failed_chunks"], 500);
    assert_eq!(made["failed_chunks"]["listed"][999]["index"], 999);
    check(&made["warnings"], 500);
    check(&made["partial_files"], 500);
    check(&made["outside_bounds"], 500);
    assert_eq!(made["outside_bounds"]["points"], 3000);
    check(&made["skipped_units"]["pages"], 200 + 6 + 4);
    check(&made["skipped_units"]["tiles"], 200 + 10);
    assert_eq!(made["skipped_units"]["tiles"]["other_points"], 2000 + 100);
}
