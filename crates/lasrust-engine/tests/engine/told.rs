//! What a run warns of and fails with: where it goes, how often, in which order, and
//! without what (EN-48, EN-49, IO-4).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lasrust_engine::engine::{Ended, Engine, Message, Needs, Settings, StageChunk};
use lasrust_engine::output::OutputFiles;
use lasrust_engine::report::MAX_LISTED;
use lasrust_engine::result::StageResult;
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::made::{Call, Dir, Input, data, hooked, no_files, pool, run, tiles};

/// Runs with a stage of the test, and gives what was told, in its order, and the report.
fn told(
    input: &Input,
    needs: Needs,
    call: Call<'_>,
    change: impl FnOnce(&mut Settings<'_>),
) -> (Ended, Vec<String>, Value) {
    let plan = input.plan();
    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        let (Message::Text(text) | Message::Warning(text) | Message::Failed(text)) = message else {
            unreachable!()
        };
        told.lock().unwrap().push(text.to_owned());
    };
    let (pool, files) = (pool(2), no_files());
    let ended = run(hooked(&plan, needs, call), &pool, &files, |settings| {
        settings.tell = &tell;
        change(settings);
    });
    let report = serde_json::from_str(&ended.report.to_json()).unwrap();
    (ended, told.into_inner().unwrap(), report)
}

const NOTHING: Call<'_> = &|_, _| Ok(());

fn one_stage() -> Value {
    json!([{"algoname": "filter"}, {"algoname": "summarise"}])
}

/// The warnings of a report.
fn listed(report: &Value) -> Vec<String> {
    let listed = report["warnings"]["listed"].as_array().unwrap();
    listed
        .iter()
        .map(|text| text.as_str().unwrap().to_owned())
        .collect()
}

/// IO-4: the signature of a URL is in no message, whoever made it.
#[test]
fn no_message_has_a_secret() {
    let url = "https://h.example/a.laz?X-Amz-Signature=SECRET123";
    let input = Input::new(&tiles(), &json!({}), &one_stage());
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| match (call, chunk) {
        ("begin", Some(chunk)) => {
            chunk.warn(format!("odd: {url}"));
            Ok(())
        }
        ("end", Some(chunk)) if chunk.plan().place() == 1 => {
            Err(Error::Stage(format!("cannot read {url}").into()))
        }
        _ => Ok(()),
    };
    for keep_going in [false, true] {
        let (ended, told, report) = told(&input, Needs::default(), &call, |settings| {
            settings.keep_going = keep_going;
        });
        let mut all = told;
        assert!(all.iter().any(|text| text.contains("odd: https://")));
        all.extend(ended.message);
        all.extend(ended.failed.iter().map(ToString::to_string));
        all.push(report.to_string());
        assert!(all.iter().any(|text| text.contains("cannot read https://")));
        assert!(!all.iter().any(|text| text.contains("SECRET")), "{all:?}");
    }
}

/// The report has the warnings of the chunks in their order, those that come with the
/// points included, and after them those of the run, whose moment depends on time.
#[test]
fn warnings_have_an_order() {
    let input = Input::new(&tiles(), &json!({}), &one_stage());
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
        if let Some(chunk) = chunk
            && ["begin", "points", "end"].contains(&call)
        {
            chunk.warn(format!("{} {call}", chunk.plan().name()));
        }
        Ok(())
    };
    // More than the budget: the runner warns of the first chunk before it starts, and
    // at the end of all (EN-25).
    let needs = Needs {
        chunk: 1 << 40,
        ..Needs::default()
    };
    let (ended, told, report) = told(&input, needs, &call, |_| {});
    assert!(ended.error.is_none());
    let of_chunks = [
        "west begin",
        "west points",
        "west end",
        "east begin",
        "east points",
        "east end",
    ];
    let listed = listed(&report);
    assert_eq!(listed[..6], of_chunks);
    assert_eq!(listed.len(), 8, "{listed:?}");
    // It was told first.
    assert_eq!(told[0], listed[6]);
    assert_eq!(told[7], listed[7]);
}

/// Of many warnings the first are printed, and the others counted.
#[test]
fn many_warnings_are_counted() {
    let files = [data("synthetic/edges/tiles")];
    let input = Input::new(&files, &json!({"chunk": 5}), &one_stage());
    let chunks = input.plan().chunks().len();
    assert!(chunks < MAX_LISTED && 2 * chunks > MAX_LISTED);
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
        if let Some(chunk) = chunk.filter(|_| ["begin", "end"].contains(&call)) {
            chunk.warn(call);
        }
        Ok(())
    };
    let (_, told, report) = told(&input, Needs::default(), &call, |_| {});
    let others = 2 * chunks - MAX_LISTED;
    assert_eq!(told.len(), MAX_LISTED + 1);
    assert_eq!(
        told[MAX_LISTED],
        format!("{others} more warnings are not printed")
    );
    assert_eq!(report["warnings"]["others"], others);
}

/// A log says which chunks were stopped, and which had no point left.
#[test]
fn the_log_tells_stopped_and_empty_chunks() {
    let stages = json!([
        {"algoname": "stop_if", "condition": "chunk_id_below", "index": 2},
        {"algoname": "filter", "filter": ["Z > -1000"]},
        {"algoname": "summarise"},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let dir = Dir::new();
    let log = plan
        .claims()
        .claim_text("a test", &dir.0.join("log.txt"))
        .unwrap();
    let ended = run(Engine::new(&plan).unwrap(), &pool(1), &no_files(), |s| {
        s.log_file = Some(&log);
    });
    assert!(ended.error.is_none());
    let text = dir.read("log.txt");
    let end = |name: &str| {
        let line = text.lines().find(|line| line.contains(name)).unwrap();
        line.rsplit(", ").next().unwrap().to_owned()
    };
    assert_eq!(end("(west)"), "stopped");
    assert_eq!(end("(east)"), "completed without points");
}

/// What the catalog warned of before the run is not told again, and what it counts at
/// the end is told once.
#[test]
fn warnings_of_the_catalog_are_reported_once() {
    let odd = data("synthetic/defects/count_smaller_than_file.las");
    let input = Input::new(&[odd], &json!({}), &one_stage());
    let before: Vec<String> = (input.catalog.warnings().iter())
        .map(ToString::to_string)
        .collect();
    assert_eq!(before.len(), 1);
    let (_, texts, report) = told(&input, Needs::default(), NOTHING, |settings| {
        settings.warnings.clone_from(&before);
    });
    assert_eq!(texts, [""; 0]);
    assert_eq!(listed(&report), before);

    let files = ["wkt_vlr", "geotiff_geographic"].map(|n| data(&format!("synthetic/crs/{n}.las")));
    let input = Input::new(&files, &json!({}), &one_stage());
    let (_, texts, report) = told(&input, Needs::default(), NOTHING, |_| {});
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("CRS"), "{texts:?}");
    assert_eq!(listed(&report), texts);
}

/// What was tolerated when a source was opened is told once, whatever the number of
/// chunks that read it.
#[test]
fn a_hierarchy_that_is_not_used_is_told_once() {
    let path = super::golden::path("tests/golden/copc/made/damaged/page-cycle.copc.laz");
    let path = path
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let input = Input::new(&[path], &json!({}), &one_stage());
    let (ended, texts, report) = told(&input, Needs::default(), NOTHING, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    let of_it = texts.iter().filter(|text| text.contains("hierarchy"));
    assert_eq!(of_it.count(), 1, "{texts:?}");
    assert_eq!(listed(&report), texts);
}

/// IO-1: a file that may have been written again is told of at the end.
#[test]
#[cfg(feature = "remote")]
fn a_remote_file_that_may_have_changed_is_told_once() {
    let server = super::server::Server::start();
    let bytes = std::fs::read(data("synthetic/edges/tiles/west.las")).unwrap();
    server.put("/a.las", bytes);
    server.stamp("Mon, 21 Dec 2026 00:00:00 GMT");
    let text = super::made::text(&[server.url("/a.las")], &json!({"chunk": 25}), &one_stage());
    let input = Input::of(&text);
    server.stamp("Tue, 22 Dec 2026 00:00:00 GMT");
    let (ended, texts, report) = told(&input, Needs::default(), NOTHING, |_| {});
    assert!(ended.error.is_none(), "{:?}", ended.message);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0].contains("/a.las"));
    assert_eq!(listed(&report), texts);
}

/// The file as one of the point format 0, which has no GPS time.
fn without_time(file: &[u8]) -> Vec<u8> {
    let (mut head, points) = (file[..227].to_vec(), &file[227..]);
    assert_eq!((head[104], head[105], points.len() % 28), (1, 28, 0));
    (head[104], head[105]) = (0, 20);
    head.extend(points.chunks(28).flat_map(|point| &point[..20]));
    head
}

/// DM-24: a point outside the box of its file, in a chunk of another that has fewer
/// attributes, loses them, and the run says so.
#[test]
fn points_that_lose_attributes_are_told() {
    let dir = Dir::new();
    let read = |name| std::fs::read(data(&format!("synthetic/edges/strays/{name}.las"))).unwrap();
    std::fs::write(dir.0.join("far.las"), without_time(&read("far"))).unwrap();
    std::fs::write(dir.0.join("near.las"), read("near")).unwrap();
    let files = [dir.text("near.las"), dir.text("far.las")];
    let stages = json!([
        {"algoname": "filter"}, {"algoname": "summarise", "metrics": ["gpstime_max"]},
    ]);
    let input = Input::new(&files, &json!({"chunk": 10, "buffer": 30}), &stages);
    let (_, texts, report) = told(&input, Needs::default(), NOTHING, |_| {});
    let lost: Vec<_> = texts.iter().filter(|t| t.contains("lost these")).collect();
    assert_eq!(lost.len(), 1, "{texts:?}");
    assert!(lost[0].contains("near.las: 1 of its points"), "{lost:?}");
    assert!(listed(&report).contains(lost[0]));
}

/// The CRS of the result is that of the last `set_crs` before the stage.
#[test]
fn the_last_crs_that_is_set_counts() {
    let stages = json!([
        {"algoname": "set_crs", "epsg": 32617}, {"algoname": "set_crs", "epsg": 26917},
        {"algoname": "summarise"}, {"algoname": "set_crs", "epsg": 32618},
    ]);
    let input = Input::new(&tiles(), &json!({}), &stages);
    let plan = input.plan();
    let ended = run(Engine::new(&plan).unwrap(), &pool(1), &no_files(), |_| {});
    let [StageResult::Summary(summary)] = &ended.results[..] else {
        panic!("one summary: {:?}", ended.message)
    };
    assert_eq!(summary.epsg, 26917);
}

/// A run whose log cannot be made writes its report all the same: that of an earlier
/// run may be there, and say that all went well.
#[test]
fn a_run_that_cannot_begin_has_a_report() {
    let input = Input::new(&tiles(), &json!({}), &one_stage());
    let plan = input.plan();
    let dir = Dir::new();
    std::fs::write(dir.0.join("report.json"), "of an earlier run").unwrap();
    let claim = |name: &str| {
        let path = PathBuf::from(dir.text(name));
        plan.claims().claim_text("a test", &path).unwrap()
    };
    let (log, report) = (claim("log.txt"), claim("report.json"));
    // It comes between the plan and the run.
    std::fs::create_dir(dir.0.join("log.txt")).unwrap();
    let ended = run(Engine::new(&plan).unwrap(), &pool(3), &no_files(), |s| {
        s.log_file = Some(&log);
        s.report_file = Some(&report);
        s.warnings = vec!["said before".into()];
    });
    assert!(ended.message.as_ref().unwrap().contains("log.txt"));
    assert!(ended.unwritten.is_empty());
    assert_eq!(dir.read("report.json"), ended.report.to_json());
    let report: Value = serde_json::from_str(&dir.read("report.json")).unwrap();
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["error"], ended.message.unwrap());
    assert_eq!(report["threads"], 3);
    assert_eq!(report["plan"]["chunks"], 2);
    assert_eq!(listed(&report), ["said before"]);
}

/// The incomplete files that the user asked to keep are in the report.
#[test]
fn kept_files_are_reported() {
    let dir = Dir::new();
    let output = plan_output(&dir.0);
    let files = OutputFiles::new(true, None).unwrap();
    let input = Input::new(&tiles(), &json!({}), &one_stage());
    let plan = input.plan();
    let call = |call: &str, chunk: Option<&StageChunk<'_>>| {
        if let Some(chunk) = chunk.filter(|c| call == "end" && c.plan().place() == 0) {
            drop(chunk.files().create(&output).unwrap());
            return Err(Error::Stage("it fails with a file".into()));
        }
        Ok(())
    };
    let ended = run(
        hooked(&plan, Needs::default(), &call),
        &pool(1),
        &files,
        |_| {},
    );
    assert_eq!(ended.leftovers.kept.len(), 1);
    let report: Value = serde_json::from_str(&ended.report.to_json()).unwrap();
    let kept = report["partial_files"]["listed"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].as_str().unwrap().ends_with(".part"), "{kept:?}");
}

fn plan_output(dir: &Path) -> lasrust_engine::output::OutputPath {
    let mut claims = lasrust_engine::output::Claims::new([]).unwrap();
    claims.claim_text("a test", &dir.join("a.las")).unwrap()
}

/// IO-5: a process that may open few files says that it reads slowly. The bound is one
/// of the process, so the run is in another, started by a shell that lowers it.
#[test]
#[cfg(unix)]
fn a_lowered_bound_of_open_files_is_told() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    const HERE: &str = "LASRUST_FEW_FILES";
    if std::env::var_os(HERE).is_some() {
        let dir = Dir::new();
        let west = std::fs::read(data("synthetic/edges/tiles/west.las")).unwrap();
        for i in 0..80 {
            std::fs::write(dir.0.join(format!("{i}.las")), &west).unwrap();
        }
        let files = [dir.0.to_str().unwrap().to_owned()];
        let input = Input::new(&files, &json!({"chunk": 1000}), &one_stage());
        let (ended, texts, report) = told(&input, Needs::default(), NOTHING, |_| {});
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let of_it = texts.iter().filter(|text| text.contains("ulimit -n"));
        assert_eq!(of_it.count(), 1, "{texts:?}");
        assert_eq!(listed(&report), texts);
        return;
    }
    let mut child = Command::new("sh")
        .args(["-c", "ulimit -n 48 && exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "told::a_lowered_bound_of_open_files_is_told"])
        .env(HERE, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("a run with few files does not end");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(status.success());
}
