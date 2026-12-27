//! What a run knows of its sources once their last point is read: it is warned of
//! then, and in the report, once (IO-17, DM-24, EN-49).

use std::path::Path;
use std::sync::Mutex;

use lasrust_engine::engine::{Ended, Engine, Message};
use serde_json::{Value, json};

use super::made::{Dir, Input, data, no_files, pool, run, text, tiles};

/// Runs, and gives how it ended, its report and what it warned of.
fn told(input: &Input, threads: usize, keep_going: bool) -> (Ended, Value, Vec<String>) {
    let plan = input.plan();
    let warnings = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Warning(text) = message {
            warnings.lock().unwrap().push(text.to_owned());
        }
    };
    let (pool, files) = (pool(threads), no_files());
    let engine = Engine::new(&plan).unwrap();
    let ended = run(engine, &pool, &files, |settings| {
        settings.tell = &tell;
        settings.keep_going = keep_going;
    });
    let report = serde_json::from_str(&ended.report.to_json()).unwrap();
    (ended, report, warnings.into_inner().unwrap())
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[test]
fn a_tile_that_is_left_out_is_told_once() {
    let dir = Dir::new();
    copy(Path::new(&data("synthetic/pdrf6/ept")), &dir.0);
    std::fs::remove_file(dir.0.join("ept-data/2-2-1-0.laz")).unwrap();
    let stages = json!([{"algoname": "summarise"}]);
    let catalog = json!({"chunk": 10, "buffer": 2});
    let text = text(&[dir.text("ept.json")], &catalog, &stages);
    let mut reports = Vec::new();
    for threads in [1, 8] {
        let input = Input::allowing(&text, true);
        assert!(input.plan().chunks().len() > 4);
        let (ended, report, warnings) = told(&input, threads, false);
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let tiles = &report["skipped_units"]["tiles"];
        assert_eq!(tiles["listed"].as_array().unwrap().len(), 1, "{tiles}");
        assert_eq!(tiles["listed"][0]["key"], "2-2-1-0");
        let of_tile = warnings.iter().filter(|w| w.contains("2-2-1-0"));
        assert_eq!(of_tile.count(), 1, "{warnings:?}");
        assert_eq!(report["warnings"]["listed"], json!(warnings));
        reports.push((report["skipped_units"].clone(), warnings));
    }
    assert_eq!(reports[0], reports[1]);
}

/// The points beside a stale box are in the report, by the case of the corpus whose
/// numbers the specification explains.
#[test]
fn points_beside_a_box_are_reported_once() {
    let path = super::golden::path("tests/corpus/summarise_strays_chunks.json");
    let document = std::fs::read_to_string(path).unwrap();
    let place = json!(data("")).to_string();
    let place = place.trim_matches('"').trim_end_matches(['/', '\\']);
    let input = Input::of(document.replace("@TESTDATA@", place).as_bytes());
    for threads in [1, 8] {
        let (_, report, _) = told(&input, threads, false);
        let outside = &report["outside_bounds"];
        assert_eq!(outside["listed"].as_array().unwrap().len(), 1, "{outside}");
        assert_eq!(
            (&outside["points"], &outside["without_owner"]),
            (&json!(4), &json!(2))
        );
    }
}

/// DM-6: an attribute that no source has is in the report once, whatever the number
/// of stages that read it, of chunks and of threads. The plan finds it, and the
/// engine does not tell it again.
#[test]
fn an_attribute_that_is_not_there_is_reported_once() {
    let metrics = json!({"algoname": "summarise", "metrics": ["nowhere_max"]});
    let stages = json!([metrics.clone(), metrics]);
    let input = Input::new(&tiles(), &json!({"chunk": 10}), &stages);
    let plan = input.plan();
    assert!(plan.chunks().len() > 1);
    let of_plan: Vec<String> = plan.warnings().iter().map(ToString::to_string).collect();
    for threads in [1, 8] {
        let told = Mutex::new(0);
        let tell = |message: Message<'_>| {
            if let Message::Warning(_) = message {
                *told.lock().unwrap() += 1;
            }
        };
        let (pool, files) = (pool(threads), no_files());
        let ended = run(Engine::new(&plan).unwrap(), &pool, &files, |settings| {
            settings.tell = &tell;
            settings.warnings.clone_from(&of_plan);
        });
        assert!(ended.error.is_none(), "{:?}", ended.message);
        let report: Value = serde_json::from_str(&ended.report.to_json()).unwrap();
        let listed = report["warnings"]["listed"].as_array().unwrap();
        let of_it = listed.iter().filter(|w| w.to_string().contains("nowhere"));
        assert_eq!(of_it.count(), 1, "{listed:?}");
        assert_eq!(*told.lock().unwrap(), 0);
    }
}

#[cfg(feature = "remote")]
mod remote {
    use super::super::server::Server;
    use super::*;

    fn integer(bytes: &[u8], at: usize) -> usize {
        usize::try_from(u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())).unwrap()
    }

    /// The file with a page of its hierarchy, that a root page of it points to, at its
    /// end, farther from its start than what is read of it first. Gives where.
    fn with_a_page_at_the_end(mut file: Vec<u8>) -> (Vec<u8>, std::ops::Range<usize>) {
        // The info record is the first: after 40 bytes, the place of the root page.
        let info = 375 + 54;
        let (root, length) = (integer(&file, info + 40), integer(&file, info + 48));
        let mut entries = (root..root + length).step_by(32);
        let is_page = |&at: &usize| file[at + 28..at + 32] == (-1_i32).to_le_bytes();
        let entry = entries.find(is_page).unwrap();
        let page = integer(&file, entry + 16);
        let length = i32::from_le_bytes(file[entry + 24..entry + 28].try_into().unwrap());
        let page = file[page..page + usize::try_from(length).unwrap()].to_vec();
        file.resize(200_000, 0);
        file[entry + 16..entry + 24].copy_from_slice(&200_000_u64.to_le_bytes());
        file.extend(page);
        let end = file.len();
        (file, 200_000..end)
    }

    #[test]
    fn pages_of_a_copc_file_that_are_left_out_are_told_once() {
        let server = Server::start();
        let path = super::super::golden::path("tests/golden/copc/made/pages.copc.laz");
        let (file, page) = with_a_page_at_the_end(std::fs::read(path).unwrap());
        server.put("/a.copc.laz", file);
        server.lose("/a.copc.laz", page);
        let stages = json!([{"algoname": "summarise"}]);
        let text = text(&[server.url("/a.copc.laz")], &json!({}), &stages);
        for threads in [1, 8] {
            let input = Input::allowing(&text, true);
            let (ended, report, warnings) = told(&input, threads, false);
            assert!(ended.error.is_none(), "{:?}", ended.message);
            let pages = &report["skipped_units"]["pages"]["listed"];
            assert!(!pages.as_array().unwrap().is_empty(), "{report}");
            let of_pages = warnings.iter().filter(|w| w.contains("COPC hierarchy"));
            assert_eq!(of_pages.count(), 1, "{warnings:?}");
            // What came over the network is measured.
            assert!(report["plan"]["measured"]["bytes"].as_u64().unwrap() > 0);
            assert!(
                report["io"]["total"]["points"]["requests"]
                    .as_u64()
                    .unwrap()
                    > 0
            );
        }
    }

    /// EN-44, D172: a server that sends a page in place of a file says nothing of the
    /// file, so that the run ends also with `--keep-going`.
    #[test]
    fn a_page_in_place_of_a_file_ends_a_run_that_keeps_going() {
        let server = Server::start();
        let tiles = ["west", "east"].map(|name| {
            let bytes = std::fs::read(data(&format!("synthetic/edges/tiles/{name}.las")));
            (format!("/{name}.las"), bytes.unwrap())
        });
        let urls = tiles.each_ref().map(|(path, bytes)| {
            server.put(path, bytes.clone());
            server.url(path)
        });
        let stages = json!([{"algoname": "summarise"}]);
        let input = Input::of(&text(&urls, &json!({}), &stages));
        let page = b"<html>Sign in</html>".to_vec();
        for (path, _) in &tiles {
            server.put(path, page.clone());
        }
        let (ended, report, _) = told(&input, 2, true);
        assert!(ended.failed.is_empty() && ended.results.is_empty());
        let message = ended.message.unwrap();
        assert!(message.starts_with("chunk 0, west: "), "{message}");
        assert_eq!(report["outcome"], "failed");
    }
}
