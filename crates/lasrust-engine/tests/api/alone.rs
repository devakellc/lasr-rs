//! What needs a process of its own, since it is about the process: its threads and its
//! current directory. Each test runs itself again in one, where it is the only one.

use std::path::Path;
use std::process::Command;

use super::*;

/// Whether this is the process of its own of the test. Else makes one and waits for it.
fn is_alone(test: &str) -> bool {
    const ALONE: &str = "LASRUST_TEST_ALONE";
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
    // The harness prints its lines, and a run nothing.
    let is_harness =
        |line: &str| line.is_empty() || line.starts_with("running 1") || line.starts_with("test ");
    assert!(
        output.stderr.is_empty() && said.lines().all(is_harness),
        "{said}"
    );
    false
}

/// What of the process a run could leave behind or change, beside its threads: the files
/// that are open, the handlers of signals, and the limits.
#[cfg(target_os = "linux")]
fn state() -> String {
    let files = std::fs::read_dir("/proc/self/fd").unwrap();
    // Without the directory that is being read, which is gone by now.
    let links = files.filter_map(|file| std::fs::read_link(file.unwrap().path()).ok());
    let mut links: Vec<_> = links.map(|link| format!("{link:?}\n")).collect();
    links.sort_unstable();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let signals = status.lines().filter(|line| line.starts_with("Sig"));
    // `SigQ` counts those of all processes of the user.
    let signals: Vec<_> = signals.filter(|line| !line.starts_with("SigQ")).collect();
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
    links.concat() + &signals.join("\n") + &limits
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
    // After it a run has a thread that looks at the memory to the end (EN-28).
    drop(std::hint::black_box(vec![1_u8; 1 << 30]));
    let (before, state_before) = (threads(), state());
    let check = |outcome: &Outcome, kind| {
        let after = threads();
        assert_eq!(outcome.kind(), kind, "{:?}", outcome.error());
        assert_eq!(after, before, "{kind:?}");
        assert_eq!(state(), state_before, "{kind:?}");
    };
    let tmp = scratch.name("tmp");
    let with = options(&format!(r#"{{"threads": 0, "temp-dir": "{tmp}"}}"#));
    for _ in 0..50 {
        let of = |pipeline: &Pipeline| Run::start(pipeline.clone(), with.clone());
        check(&of(&good).wait(), Kind::Completed);
        check(&of(&failing).wait(), Kind::Failed);
        let run = of(&flood);
        while !matches!(run.next(Duration::MAX), Next::Event(Event::Text(_))) {}
        run.stop();
        check(&run.wait(), Kind::Stopped);
        let run = of(&flood);
        while !matches!(run.next(Duration::MAX), Next::Event(Event::Text(_))) {}
        drop(run);
        assert_eq!((threads(), state()), (before.clone(), state_before.clone()));
    }
    let left = std::fs::read_dir(&tmp).map_or(0, Iterator::count);
    assert_eq!(
        (left, scratch.files()),
        (0, vec!["all.tif".into(), "bad.laz".to_owned()])
    );
}

fn budget(outcome: &Outcome) -> u64 {
    let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
    report["memory"]["budget"].as_u64().unwrap()
}

/// The default budget is a share of what no other run was given (D432). Other programs take
/// and give back memory meanwhile, so that the figures are not exact here.
#[test]
fn runs_at_once_share_the_memory() {
    if !is_alone("runs_at_once_share_the_memory") {
        return;
    }
    let scratch = Scratch::new();
    let start = |text: &str, json: &str| {
        Run::start(
            Pipeline::from_text(text).unwrap(),
            Options::from_json(json).unwrap(),
        )
    };
    let small = text(
        &[&data("pdrf6/dataset.las")],
        0.0,
        r#"{"algoname": "summarise"}"#,
    );
    let run = |json: &str| {
        let mut said = Vec::new();
        let outcome = start(&small, json).wait_with(|event| said.push(event.to_string()));
        assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        said.retain(|text| text.contains("`memory`"));
        (budget(&outcome), said)
    };
    let (whole, said) = run("{}");
    assert_eq!(said, [""; 0]);
    // Runs that stand still, since nobody takes their texts.
    let stands = |json: &str| {
        let run = start(&flood(&scratch).replace("all.las", "*.las"), json);
        while !matches!(run.next(Duration::MAX), Next::Event(Event::Text(_))) {}
        run
    };
    let ends = |run: Run| {
        run.stop();
        budget(&run.wait())
    };
    let [first, second] = [(); 2].map(|()| stands("{}"));
    let (third, _) = run("{}");
    // One that is asked for is given as it is.
    assert_eq!(run(r#"{"memory": 268435456}"#).0, 268_435_456);
    let first = ends(first);
    let (after, said) = run("{}");
    assert_eq!(said, [""; 0]);
    let second = ends(second);
    let shares = [first, second, third, after].map(|bytes| bytes as f64 / whole as f64);
    assert!(
        shares[0] > 0.7 && shares[1] < 0.6 && shares[2] < 0.4,
        "{shares:?}"
    );
    assert!(shares[..3].iter().sum::<f64>() < 1.7, "{shares:?}");
    // What the first had is free again.
    assert!(shares[3] > shares[1] && shares[3] > shares[2], "{shares:?}");

    // One that was asked for counts, too: here it leaves the least that there is.
    let all = stands(&format!(r#"{{"memory": {}}}"#, u64::MAX >> 11));
    let (least, said) = run("{}");
    assert_eq!((least, said.len()), (1 << 20, 1), "{said:?}");
    assert!(said[0].contains("give each run a `memory`"), "{said:?}");
    // The sum of two is more than 64 bits hold, and still right when one ends.
    let most = stands(&format!(r#"{{"memory": {}}}"#, u64::MAX));
    ends(most);
    assert_eq!(run("{}").0, 1 << 20);
    ends(all);
    let (after, said) = run("{}");
    assert!(
        after as f64 / whole as f64 > 0.7 && said.is_empty(),
        "{after}, {whole}: {said:?}"
    );
}

/// A plan reads and writes nothing, and takes no memory from the runs beside it.
#[cfg(feature = "remote")]
#[test]
fn a_plan_counts_as_given_nothing() {
    if !is_alone("a_plan_counts_as_given_nothing") {
        return;
    }
    let server = server::Server::start();
    let tile = std::fs::read(data("edges/tiles/west.las")).unwrap();
    server.put("/a.las", tile);
    server.delay(Duration::from_secs(60));
    let summary = r#"{"algoname": "summarise"}"#;
    let pipeline = |file: &str| Pipeline::from_text(&text(&[file], 0.0, summary)).unwrap();
    let most = options(&format!(r#"{{"memory": {}}}"#, u64::MAX >> 11));
    let plan = Run::plan(pipeline(&server.url("/a.las")), most);
    while server.asked().is_empty() {
        thread::sleep(Duration::from_millis(1));
    }
    let run = Run::start(
        pipeline(&data("edges/tiles/west.las")),
        Options::from_json("{}").unwrap(),
    );
    let outcome = run.wait();
    assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
    // The least that there is, had the plan counted.
    assert!(budget(&outcome) > 1 << 20, "{}", budget(&outcome));
    plan.stop();
    assert_eq!(plan.wait().kind(), Kind::Stopped);
}

/// Runs at once, with other numbers of threads and other budgets, give what each gives
/// alone.
#[test]
fn runs_at_once_do_not_mix() {
    let settings = [
        r#"{"threads": 1, "memory": 67108864}"#,
        r#"{"threads": 2, "memory": 1073741824}"#,
        r#"{"threads": 0, "memory": 268435456}"#,
    ];
    let clouds = [
        "pdrf6/dataset.las",
        "edges/tiles/west.las",
        "pdrf6/dataset.laz",
    ];
    let start = |scratch: &Scratch, n: usize| {
        let stages = format!(
            r#"{{"algoname": "summarise"}}, {{"algoname": "rasterize", "res": 5, "window": 5,
                "method": ["max", "count"], "output": "{}"}}"#,
            scratch.name("a.tif")
        );
        let text = text(&[&data(clouds[n])], 20.0, &stages);
        Run::start(Pipeline::from_text(&text).unwrap(), options(settings[n]))
    };
    let end = |scratch: &Scratch, run: Run| {
        let outcome = run.wait();
        assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        let result = outcome.result().unwrap().replace(&scratch.name(""), "");
        (result, std::fs::read(scratch.name("a.tif")).unwrap())
    };
    let alone = [0, 1, 2].map(|n| {
        let scratch = Scratch::new();
        end(&scratch, start(&scratch, n))
    });
    assert!(alone[0].0 != alone[1].0 && alone[0].1 != alone[1].1);
    for _ in 0..10 {
        let dirs = [0, 1, 2].map(|_| Scratch::new());
        let runs = [0, 1, 2].map(|n| start(&dirs[n], n));
        for (n, run) in runs.into_iter().enumerate() {
            assert!(end(&dirs[n], run) == alone[n], "{n}");
        }
    }
}

/// Nothing looks for two runs that write one file: it is that of one of them, and whole.
#[test]
fn runs_at_once_into_one_file() {
    let run = |scratch: &Scratch, metric: &str| {
        let stage = format!(
            r#"{{"algoname": "rasterize", "res": 5, "window": 5, "method": ["{metric}"],
                "output": "{}"}}"#,
            scratch.name("a.tif")
        );
        let text = text(&[&data("pdrf6/dataset.las")], 20.0, &stage);
        Run::start(Pipeline::from_text(&text).unwrap(), options("{}"))
    };
    let alone = ["max", "min"].map(|metric| {
        let scratch = Scratch::new();
        assert_eq!(run(&scratch, metric).wait().kind(), Kind::Completed);
        std::fs::read(scratch.name("a.tif")).unwrap()
    });
    assert_ne!(alone[0], alone[1]);
    for _ in 0..20 {
        let scratch = Scratch::new();
        for run in ["max", "min"].map(|metric| run(&scratch, metric)) {
            let outcome = run.wait();
            assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        }
        assert_eq!(scratch.files(), ["a.tif"]);
        assert!(alone.contains(&std::fs::read(scratch.name("a.tif")).unwrap()));
    }
}

/// A stop at any moment leaves all files of the run or none, but for those of the chunks
/// that were done, which are whole (EN-39).
#[test]
fn a_stop_at_every_moment() {
    for step in 0.. {
        let scratch = Scratch::new();
        let stages = format!(
            r#"{{"algoname": "write_las", "output": "{}"}}, {{"algoname": "rasterize",
                "res": 5, "window": 5, "method": ["max"], "output": "{}"}}"#,
            scratch.name("*.laz"),
            scratch.name("a.tif")
        );
        let text = text(&[&data("pdrf6/dataset.las")], 20.0, &stages);
        let run = Run::start(Pipeline::from_text(&text).unwrap(), options("{}"));
        thread::sleep(Duration::from_micros(500) * step);
        run.stop();
        let outcome = run.wait();
        let (of_chunks, of_run): (Vec<_>, Vec<_>) = scratch
            .files()
            .into_iter()
            .partition(|name| name.ends_with(".laz"));
        if outcome.kind() == Kind::Completed {
            assert!(!of_chunks.is_empty() && step > 0);
            assert_eq!(of_run, ["a.tif"]);
            break;
        }
        assert_eq!(
            (outcome.kind(), of_run),
            (Kind::Stopped, vec![]),
            "step {step}"
        );
        let names = of_chunks.iter().map(|name| scratch.name(name));
        let locations: Vec<_> = names.map(|name| Location::parse(name).unwrap()).collect();
        if !locations.is_empty() {
            assert_eq!(Run::info(&locations).wait().kind(), Kind::Completed);
        }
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
            let names = ["lasrust-", "compute-", "chunk-", "estimates", "run"];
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
    let raster = |uid: &str, output: &str| {
        format!(
            r#"{{"algoname": "rasterize", "res": 10, "window": 10, "method": ["max"],
                "uid": "{uid}", "output": "{output}"}}"#
        )
    };
    let stages = [
        raster("r", "dsm.tif"),
        raster("v", "out/tiles.vrt"),
        r#"{"algoname": "write_las", "output": "out/all.las"}"#.into(),
        r#"{"algoname": "write_las", "output": "out/*.laz"}"#.into(),
        r#"{"algoname": "write_las", "output": "out/all.copc.laz"}"#.into(),
        r#"{"algoname": "write_cog", "connect": "r", "output": "out/cog.tif"}"#.into(),
        r#"{"algoname": "hulls", "output": "out/hulls.geojson"}"#.into(),
        r#"{"algoname": "local_maximum", "ws": 5, "output": "out/tops.fgb"}"#.into(),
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
                { "write_las": ["out/all.copc.laz"] },
                { "write_cog": ["out/cog.tif"] },
                { "hulls": ["out/hulls.geojson"] },
                { "local_maximum": ["out/tops.fgb"] },
            ])
        );
        let out = home.join("out");
        assert_eq!(names(&out).len(), 11, "{:?}", names(&out));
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
        // An index goes beside its file.
        let index = text(
            sources,
            0.0,
            r#"{"algoname": "write_lax", "overwrite": true}"#,
        );
        let job = || Run::start(Pipeline::from_text(&index).unwrap(), options("{}"));
        let (outcome, said) = start(&job);
        assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
        for tile in ["west", "east"] {
            std::fs::remove_file(home.join(format!("in/tiles/{tile}.lax"))).unwrap();
        }
        // A damaged index is no obstacle, wherever the program is.
        let lax = home.join("in/tiles/west.lax");
        std::fs::write(&lax, "LASX, cut short").unwrap();
        for stage in [
            r#"{"algoname": "write_lax"}"#,
            r#"{"algoname": "summarise"}"#,
        ] {
            let one = text(sources, 0.0, stage);
            let job = || Run::start(Pipeline::from_text(&one).unwrap(), options("{}"));
            let (outcome, said) = start(&job);
            assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
            let of: Vec<_> = said.iter().filter(|s| s.contains("is not used")).collect();
            assert_eq!(of.len(), 1, "{said:?}");
            assert!(of[0].contains("`overwrite` makes it anew"), "{of:?}");
        }
        std::fs::remove_file(lax).unwrap();
        let _ = std::fs::remove_file(home.join("in/tiles/east.lax"));
        let locations: Vec<_> = sources
            .iter()
            .map(|s| Location::parse(s).unwrap())
            .collect();
        let (outcome, said) = start(&|| Run::info(&locations));
        assert_eq!(outcome.kind(), Kind::Completed, "{said:?}");
        // Windows joins the names that a directory or a VPC lists in its own way.
        let info = outcome.info().unwrap().to_string().replace('\\', "/");
        assert!(info.starts_with("in/tiles/"), "{info}");
        // An index inside a file replaces the file, unless another lies beside it, and two
        // files have none in common.
        let laz = ["out/west.laz", "out/east.laz"];
        let inside = r#"{"algoname": "write_lax", "embedded": true, "overwrite": true}"#;
        let ends_with = |sources: &[&str], stage: &str| {
            let index = text(sources, 0.0, stage);
            let job = || Run::start(Pipeline::from_text(&index).unwrap(), options("{}"));
            let (outcome, said) = start(&job);
            (outcome.kind(), format!("{:?} {said:?}", outcome.error()))
        };
        let before = std::fs::metadata(out.join("west.laz")).unwrap().len();
        let (kind, said) = ends_with(&laz, inside);
        assert_eq!(kind, Kind::Completed, "{said}");
        assert!(std::fs::metadata(out.join("west.laz")).unwrap().len() > before);
        std::fs::write(out.join("east.lax"), "of another").unwrap();
        let (_, said) = ends_with(&laz, inside);
        assert!(said.contains("lies beside out/east.laz"), "{said}");
        std::fs::remove_file(out.join("east.lax")).unwrap();
        std::fs::copy(home.join("in/tiles/east.las"), out.join("east.las")).unwrap();
        // By a link, which nobody follows from the directory where the program is now.
        let link = home.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&out, &link).unwrap();
        let other = if link.exists() { "link" } else { "out" };
        let both = [&format!("{other}/east.las"), "out/east.laz"];
        let (_, said) = ends_with(&both, r#"{"algoname": "write_lax"}"#);
        assert!(said.contains("would be the index of "), "{said}");
        assert_eq!(names(&elsewhere), [""; 0]);
        let _ = std::fs::remove_file(link);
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
    let wrong = text(&two, 0.0, &raster("r", "file/a.tif"));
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

/// The allocator is that of the whole program, and so is the peak of its memory: `lasrust`
/// limits the one and warns by the other, and a run through the library does neither
/// (D436). An arena of glibc reserves 64 MiB of addresses, by which few tell from many:
/// `a_small_budget_has_few_arenas` of `lasrust-cli` has the same run with fewer.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn a_run_leaves_the_allocator_alone_and_warns_of_no_peak() {
    if !is_alone("a_run_leaves_the_allocator_alone_and_warns_of_no_peak") {
        return;
    }
    let stages = r#"{"algoname": "summarise"}, {"algoname": "nothing", "loop": true}"#;
    let text = text(&[&data("edges/tiles")], 8.0, stages);
    let run = |memory: &str| {
        let options = options(&format!(r#"{{"threads": 16, "memory": "{memory}"}}"#));
        let mut said = Vec::new();
        let run = Run::start(Pipeline::from_text(&text).unwrap(), options);
        let outcome = run.wait_with(|event| said.push(event.to_string()));
        assert_eq!(outcome.kind(), Kind::Completed, "{:?}", outcome.error());
        let report: Value = serde_json::from_str(outcome.report().unwrap()).unwrap();
        (report, said)
    };
    run("600M");
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmPeak:"));
    let most = most.unwrap().trim().strip_suffix(" kB").unwrap();
    let most = most.parse::<u64>().unwrap() >> 10;
    assert!(most > 1000, "{most} MiB");

    let (report, said) = run("1M");
    let peak = report["memory"]["peak"].as_u64().unwrap();
    assert!(peak > 1 << 20, "{peak}");
    let listed = report["warnings"].to_string();
    for text in said.iter().chain([&listed]) {
        assert!(!text.contains("the process held"), "{text}");
    }
}
