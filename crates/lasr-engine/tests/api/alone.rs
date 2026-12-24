//! What needs a process of its own, since it is about the process: its threads and its
//! current directory. Each test runs itself again in one, where it is the only one.

use std::path::Path;
use std::process::Command;

use super::*;

/// Whether this is the process of its own of the test. Else makes one and waits for it.
fn is_alone(test: &str) -> bool {
    const ALONE: &str = "LASR_RS_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args([&format!("alone::{test}"), "--exact", "--nocapture"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
    false
}

/// The names of the threads of this process that the system still has to run. One that is
/// joined can stay in its list for a moment, and has the flag `PF_EXITING` then.
#[cfg(target_os = "linux")]
fn threads() -> Vec<String> {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap();
    let mut names: Vec<String> = tasks
        .filter_map(|task| {
            let stat = std::fs::read_to_string(task.ok()?.path().join("stat")).ok()?;
            let (start, fields) = stat.rsplit_once(") ")?;
            let flags: u64 = fields.split(' ').nth(6)?.parse().ok()?;
            let name = start.split_once('(')?.1.to_owned();
            (flags & 0x4 == 0).then_some(name)
        })
        .collect();
    names.sort_unstable();
    names
}

/// A program that makes a process by `fork` after a run needs it.
#[cfg(target_os = "linux")]
#[test]
fn no_thread_is_left_after_a_run() {
    if !is_alone("no_thread_is_left_after_a_run") {
        return;
    }
    let scratch = Scratch::new();
    let bad = scratch.name("bad.laz");
    let mut bytes = std::fs::read(data("pdrf6/dataset.laz")).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle..middle + 2000].fill(0xff);
    std::fs::write(&bad, bytes).unwrap();
    let stage = format!(
        r#"{{"algoname": "rasterize", "res": 5, "window": 5, "method": ["max"],
            "output": "{}"}}"#,
        scratch.name("all.tif")
    );
    let pipeline = |text: &str| Pipeline::from_text(text).unwrap();
    let good = pipeline(&text(&[&data("pdrf6/dataset.las")], 10.0, &stage));
    let flood = pipeline(&flood(&scratch));
    let failing = pipeline(&text(&[&bad], 0.0, r#"{"algoname": "summarise"}"#));
    let before = threads();
    let check = |outcome: &Outcome, kind| {
        let after = threads();
        assert_eq!(outcome.kind(), kind, "{:?}", outcome.error());
        assert_eq!(after, before, "{kind:?}");
    };
    for _ in 0..50 {
        let of = |pipeline: &Pipeline| Run::start(pipeline.clone(), options(r#"{"threads": 0}"#));
        check(&of(&good).wait(), Kind::Completed);
        check(&of(&failing).wait(), Kind::Failed);
        let run = of(&flood);
        while !matches!(run.next(Duration::MAX), Next::Event(Event::Text(_))) {}
        run.stop();
        check(&run.wait(), Kind::Stopped);
        let run = of(&flood);
        while !matches!(run.next(Duration::MAX), Next::Event(Event::Text(_))) {}
        drop(run);
        assert_eq!(threads(), before);
    }
}

/// The same with a server, whose threads are in this process too.
#[cfg(all(target_os = "linux", feature = "remote"))]
#[test]
fn no_thread_of_a_request_is_left_after_a_run() {
    if !is_alone("no_thread_of_a_request_is_left_after_a_run") {
        return;
    }
    let ours = || -> Vec<String> {
        let is_ours = |name: &String| {
            let names = ["lasr-", "compute-", "chunk-", "estimates", "run"];
            names.iter().any(|start| name.starts_with(start))
        };
        threads().into_iter().filter(is_ours).collect()
    };
    let tiles = ["west", "east"].map(|name| {
        let tile = data(&format!("edges/tiles/{name}.las"));
        (format!("/{name}.las"), std::fs::read(tile).unwrap())
    });
    for turn in 0..50 {
        let server = server::Server::start();
        for (name, tile) in &tiles {
            server.put(name, tile.clone());
        }
        let urls = tiles.each_ref().map(|(name, _)| server.url(name));
        let sources = urls.each_ref().map(|url| Location::parse(url).unwrap());
        let files = urls.each_ref().map(|url| &**url);
        let summary = r#"{"algoname": "summarise"}"#;
        let pipeline = Pipeline::from_text(&text(&files, 0.0, summary)).unwrap();
        let jobs: [&dyn Fn() -> Run; 3] = [
            &|| Run::start(pipeline.clone(), options("{}")),
            &|| Run::plan(pipeline.clone(), options("{}")),
            &|| Run::info(&sources),
        ];
        for job in jobs {
            let outcome = job().wait();
            assert_eq!((ours(), turn), (vec![], turn));
            assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        }
        server.delay(Duration::from_secs(60));
        for job in jobs {
            let asked = server.asked().len();
            let run = job();
            while server.asked().len() == asked {
                thread::sleep(Duration::from_millis(1));
            }
            run.stop();
            let outcome = run.wait();
            assert_eq!((ours(), turn), (vec![], turn));
            assert_eq!(outcome.kind(), Kind::Stopped);
        }
    }
}

/// Relative names are those of the directory in which the run was started (BN-5), and
/// everything shows them as they were given.
#[test]
fn a_program_may_leave_its_directory() {
    if !is_alone("a_program_may_leave_its_directory") {
        return;
    }
    let scratch = Scratch::new();
    let [home, elsewhere] = ["home", "elsewhere"].map(|name| scratch.0.join(name));
    std::fs::create_dir_all(home.join("in/tiles")).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    for file in ["tiles.vpc", "tiles/west.las", "tiles/east.las"] {
        std::fs::copy(data(&format!("edges/{file}")), home.join("in").join(file)).unwrap();
    }
    let start = |job: &dyn Fn() -> Run| {
        std::env::set_current_dir(&home).unwrap();
        let run = job();
        std::env::set_current_dir(&elsewhere).unwrap();
        let mut said = Vec::new();
        let outcome = run.wait_with(|event| {
            if !matches!(event, Event::Progress(_)) {
                said.push(event.to_string().replace('\\', "/"));
            }
        });
        (outcome, said)
    };
    let raster = |output: &str| {
        format!(
            r#"{{"algoname": "rasterize", "res": 10, "window": 10, "method": ["max"],
                "output": "{output}"}}"#
        )
    };
    let stages = [
        raster("dsm.tif"),
        raster("out/tiles.vrt"),
        r#"{"algoname": "write_las", "output": "out/all.las"}"#.into(),
        r#"{"algoname": "write_las", "output": "out/*.laz"}"#.into(),
    ];
    let of_run = options(
        r#"{"temp-dir": "tmp", "report": "report.json", "result": "out/result.json",
            "threads": 2}"#,
    );
    let names = |dir: &Path| {
        let files = std::fs::read_dir(dir).unwrap();
        let mut names = Vec::from_iter(files.map(|file| file.unwrap().file_name()));
        names.sort_unstable();
        names
    };
    // A directory, a virtual point cloud, and files.
    let two = ["in/tiles/west.las", "in/tiles/east.las"];
    for sources in [&["in/tiles"][..], &["in/tiles.vpc"], &two] {
        let pipeline = text(sources, 0.0, &stages.join(", "));
        let job = || Run::start(Pipeline::from_text(&pipeline).unwrap(), of_run.clone());
        let (outcome, said) = start(&job);
        assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
        let mut result: Value = serde_json::from_str(outcome.result().unwrap()).unwrap();
        // In the order of the sources, which is not the same for each way to name them.
        let files = result[3]["write_las"].as_array_mut().unwrap();
        files.sort_by_key(|file| file.as_str().map(str::to_owned));
        assert_eq!(
            result,
            serde_json::json!([
                { "rasterize": ["dsm.tif"] },
                { "rasterize": ["out/tiles.vrt"] },
                { "write_las": ["out/all.las"] },
                { "write_las": ["out/east.laz", "out/west.laz"] },
            ])
        );
        let out = home.join("out");
        assert_eq!(names(&out).len(), 7, "{:?}", names(&out));
        assert!(home.join("report.json").is_file() && home.join("dsm.tif").is_file());
        assert_eq!(names(&elsewhere), [""; 0]);

        let loads = format!(
            r#"{}, {{"algoname": "load_raster", "file": "dsm.tif"}}"#,
            r#"{"algoname": "summarise"}"#
        );
        let pipeline = text(sources, 0.0, &loads);
        let plan = || Run::plan(Pipeline::from_text(&pipeline).unwrap(), options("{}"));
        let (outcome, said) = start(&plan);
        assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
        let locations: Vec<_> = sources
            .iter()
            .map(|s| Location::parse(s).unwrap())
            .collect();
        let (outcome, said) = start(&|| Run::info(&locations));
        assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
        // Windows joins the names that a directory or a VPC lists in its own way.
        let info = outcome.info().unwrap().to_string().replace('\\', "/");
        assert!(info.starts_with("in/tiles/"), "{info}");
        std::fs::remove_dir_all(&out).unwrap();
    }
    // A name in a message is the one that was given.
    let missing = text(&["in/none.las"], 0.0, &stages[0]);
    let job = || Run::start(Pipeline::from_text(&missing).unwrap(), options("{}"));
    let (outcome, said) = start(&job);
    assert_eq!(outcome.kind(), Kind::Refused);
    assert!(
        said[0].starts_with("error: cannot open in/none.las: "),
        "{said:?}"
    );
    std::fs::write(home.join("file"), "").unwrap();
    let wrong = text(&two, 0.0, &raster("file/a.tif"));
    let job = || Run::start(Pipeline::from_text(&wrong).unwrap(), options("{}"));
    let (outcome, said) = start(&job);
    assert_eq!(outcome.kind(), Kind::Refused);
    assert!(said[0].contains("'file/a.tif'"), "{said:?}");
    // The file of the pipeline is an input too, wherever the process goes, before the
    // start or after it.
    let summary = text(&two, 0.0, r#"{"algoname": "summarise"}"#);
    std::fs::write(home.join("p.json"), &summary).unwrap();
    let over = options(r#"{"result": "p.json"}"#);
    let job = || Run::start(Pipeline::from_file("p.json").unwrap(), over.clone());
    let (outcome, after) = start(&job);
    assert_eq!(outcome.kind(), Kind::Refused, "{after:?}");
    let full = serde_json::json!({ "result": home.join("p.json") }).to_string();
    let job = || {
        let pipeline = Pipeline::from_file("p.json").unwrap();
        std::env::set_current_dir(&elsewhere).unwrap();
        Run::start(pipeline, options(&full))
    };
    let (outcome, before) = start(&job);
    assert_eq!(outcome.kind(), Kind::Refused, "{before:?}");
    assert!(after[0].contains("p.json"), "{after:?}");
    let left = std::fs::read_to_string(home.join("p.json")).unwrap();
    assert_eq!(left, summary);
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
