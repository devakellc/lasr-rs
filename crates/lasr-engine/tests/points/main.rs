//! Filters and metrics (section 7 of the specification) on the corpus, at the
//! level of points: the fixtures of a case are read with the readers of
//! `lasr-io`, the filter of its reader, the filters of its `summarise` and
//! their metrics are parsed from the text of its pipeline and evaluated with
//! `lasr-algo`, and the counts, the histograms and the metrics are compared
//! with what lasR gave (`tests/golden`), honouring the deviations of the case
//! and nothing else.
//!
//! No pipeline runs yet: `pipeline` holds the least of an engine that these
//! cases need (chunks by file, by grid and by query, in one thread), and the
//! packages that build the parts of the engine run the same cases as
//! pipelines (plan, section 6).
//!
//! - `cases`: the cases of the plan's P2a-2 row, and those that read the same
//!   things from files of the repository;
//! - `deviating`: what the specification says of the fields that a deviation
//!   names, computed otherwise than by the product.

// Miri isolates the tests from the file system.
#![cfg(not(miri))]

#[path = "../../../lasr-io/tests/golden/mod.rs"]
mod golden;

mod cases;
mod deviating;
mod pipeline;
