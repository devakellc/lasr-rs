//! The interface of lasrust for programs that have it inside (BN-3): the one module of
//! this crate whose items stay as they are from version to version (BN-9). `lasrust` itself
//! is written on it.
//!
//! This text is the page of the interface, and `cargo doc -p lasrust-engine --no-deps --open`
//! shows it, as `target/doc/lasrust_engine/api/index.html`. Beside it: the list of the items,
//! `crates/lasrust-engine/api.txt`; the examples as tests, `crates/lasrust-engine/tests/api`; the
//! JSON, `docs/results.md`; and why it is so, BN-1 to BN-5 in `docs/spec.md`.
//!
//! A [`Pipeline`] is read from the JSON that lasR's front ends write. It says what its
//! stages make and need without being run. [`Run::start`] runs it, and [`Run::plan`] says
//! what a run would read; [`Run::info`] gives the headers of files. All have a thread of
//! their own: the caller asks for their [`Event`]s, may [stop](Run::stop) them at any time,
//! and takes the [`Outcome`].
//!
//! ```no_run
//! use lasrust_engine::api::{Options, Pipeline, Run};
//!
//! let text = r#"{"pipeline": [
//!     {"algoname": "build_catalog", "files": ["forest.laz"]},
//!     {"algoname": "reader"},
//!     {"algoname": "rasterize", "res": 1, "window": 1, "method": ["max"], "output": "chm.tif"}
//! ]}"#;
//! let run = Run::start(Pipeline::from_text(text)?, Options::default());
//! // Warnings, errors, what stages say, and progress, each as `lasrust` prints it.
//! let outcome = run.wait_with(|event| eprintln!("{event}"));
//! if let Some(result) = outcome.result() {
//!     println!("{result}"); // [{"rasterize": ["chm.tif"]}]
//! }
//! # Ok::<(), lasrust_engine::api::InputError>(())
//! ```
//!
//! The result and the report are JSON texts, which `docs/results.md` describes.
//!
//! # A front end that can be interrupted
//!
//! R and Python allow their own functions on one thread alone, and look there whether the
//! user pressed Ctrl-C. So a run calls nothing of the caller from another thread: the
//! caller comes for the events, and waits as long as it likes for the next one.
//!
//! ```no_run
//! use std::time::Duration;
//! use lasrust_engine::api::{Event, Kind, Next, Options, Pipeline, Run};
//! # fn interrupted_by_user() -> bool { false }
//!
//! let options = Options::from_json(r#"{"threads": 8, "memory": "16G", "keep-going": true}"#)?;
//! let run = Run::start(Pipeline::from_file("pipeline.json")?, options);
//! loop {
//!     // In each turn, also while events pour in. It may be asked to stop again.
//!     if interrupted_by_user() {
//!         run.stop();
//!     }
//!     match run.next(Duration::from_millis(100)) {
//!         Next::Event(Event::Progress(p)) => eprintln!("chunk {} of {}", p.chunks, p.of),
//!         Next::Event(event) => eprintln!("{event}"),
//!         Next::Quiet => {}
//!         Next::Ended => break,
//!     }
//! }
//! let outcome = run.wait();
//! match outcome.kind() {
//!     Kind::Completed => println!("done"),
//!     // Such as: 3 of 40 chunks failed.
//!     Kind::Incomplete => println!("not whole: {}", outcome.error().unwrap_or_default()),
//!     _ => std::process::exit(outcome.exit_status().into()),
//! }
//! # Ok::<(), lasrust_engine::api::InputError>(())
//! ```
//!
//! # Without a run
//!
//! ```no_run
//! use lasrust_engine::api::{Makes, Options, Pipeline, Run};
//!
//! let pipeline = Pipeline::from_file("pipeline.json")?;
//! for stage in pipeline.stages() {
//!     if stage.makes == Makes::Raster && !stage.output {
//!         println!("stage {}, {}, makes a raster for later stages", stage.number, stage.name);
//!     }
//! }
//! let needs = pipeline.needs();
//! println!("a buffer of {}, points batch by batch: {}", needs.buffer, needs.streams);
//!
//! // Opens the sources, which can take minutes and can be stopped as a run; reads no
//! // point and writes nothing.
//! let outcome = Run::plan(pipeline, Options::default()).wait_with(|event| eprintln!("{event}"));
//! if let Some(plan) = outcome.plan() {
//!     println!("{plan}\n{}", plan.to_json());
//! }
//! # Ok::<(), lasrust_engine::api::InputError>(())
//! ```
//!
//! # The points of each chunk
//!
//! A stage `callback` gives the points of each chunk to the caller, on the thread that asks
//! for the events. The chunk goes on when they are dropped.
//!
//! ```no_run
//! use lasrust_engine::api::{Event, Options, Pipeline, Run, Values};
//!
//! let text = r#"{"pipeline": [
//!     {"algoname": "build_catalog", "files": ["forest.laz"]},
//!     {"algoname": "reader"},
//!     {"algoname": "callback", "expose": "z", "drop_buffer": true}
//! ]}"#;
//! let run = Run::start(Pipeline::from_text(text)?, Options::default());
//! run.wait_with(|event| {
//!     if let Event::Points(points) = event
//!         && let Some(Values::F64(z)) = points.columns().first().map(|z| z.values())
//!     {
//!         let highest = z.iter().copied().fold(f64::NEG_INFINITY, f64::max);
//!         println!("{}: {} points up to {highest}", points.name(), points.len());
//!     }
//! });
//! # Ok::<(), lasrust_engine::api::InputError>(())
//! ```
//!
//! # What a run does to the process
//!
//! It listens to no signal, prints nothing, and never ends the process. A panic in a run
//! is an error of that run; a hook notes its place, and then calls the one that was there.
//! Its threads block `SIGPIPE` and `SIGXFSZ`, and nothing is written on the thread of the
//! caller: a pipe that nobody reads any more, or a file beyond the limit of the process,
//! is an error, also in a program that these signals would end. macOS sends them to the
//! whole process: there a program that has runs ignores them, or has handlers for them,
//! since a file beyond the limit would end it, and so would its own standard output, when a
//! run writes to `/dev/stdout` and nobody reads that. Memory that the system refuses, as
//! with `ulimit -v`, aborts the program, as it does every one in Rust.
//!
//! Its threads are gone when [`Run::wait`] or [`Run::outcome`] gives the outcome, or the
//! [`Run`] is dropped. After a stop some can be left: one that looks up the name of a
//! server or opens a connection, and on Windows one for each request whose server is
//! silent. The end waits a second for these, and they end by their timeouts, within 30 s.
//!
//! Relative names are those of the directory that is current when the run is started, and
//! so are those in the environment, which is read then: the process may go to another while
//! the run goes on. Messages and results have the names as they were given.
//!
//! It raises no limit of open files. A run holds up to 96 local sources open, and beside
//! them its outputs: one for each chunk that runs, for each stage that writes, and one
//! for each file of the whole run. With less than that it closes sources and opens them
//! again, which takes time, and warns; an output that cannot be opened is an error. macOS
//! gives a process 256, often too few: a program raises that limit to some thousands
//! (`setrlimit`, `ulimit -n`) before it runs a pipeline over many tiles.
//!
//! Several runs can go on at once. One without a `memory` of its own gets 60 % of what the
//! machine has available and no other run of the process was given: the first 60 %, the
//! second 24 %. What a run was given is free again when it ends. A program that knows how
//! many runs it will have gives each its `memory`.
//!
//! A process made by `fork` while no run goes on can have runs of its own. A [`Run`] of
//! its parent has no threads there: it is not to be used, nor dropped, and what it was
//! given counts there as given.
//!
//! Several runs can go on at once, and are to write different files: nothing looks for
//! that. A file that two of them write is whole, and that of the run that ended last.
//!
//! # Errors
//!
//! What stands in the way of a run is no `Err` but its outcome, so that a front end has
//! one path for all of it: [`Kind::Refused`] before a point was read, [`Kind::Failed`]
//! after that. Only a text that is no pipeline, or no options, is an [`InputError`],
//! which knows the line or the stage.
//!
//! Enums and structs that are `non_exhaustive` can get more kinds and fields.

mod info;
pub(crate) mod options;
mod pipeline;
mod points;
mod run;
mod work;

pub use info::{Info, Location};
pub use options::Options;
pub use pipeline::{InputError, Makes, Needs, Pipeline, Stage};
pub use points::{Column, Points, Values};
pub use run::{Event, Kind, Next, Outcome, Plan, Progress, Run};

pub(crate) use run::Shared;

pub use crate::{LASR_COMMIT, LASR_VERSION, REMOTE, VERSION};
