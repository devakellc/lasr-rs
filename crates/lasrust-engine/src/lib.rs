//! Engine of lasrust: pipeline model, JSON format, planner, scheduler and
//! stages.
//!
//! **A program uses [`api`], and nothing else of this crate stays as it is** (BN-3,
//! BN-9). [`process`] holds what belongs to a program and not to a run, such as its
//! signals, without a promise (D406). The other modules are public for the crates and the
//! tests of this workspace, and hidden from this documentation; `RUSTDOCFLAGS="--cfg
//! lasrust_all_docs"` shows them.
//!
//! This crate depends on lasrust-core, lasrust-io and lasrust-algo (AR-1). Its Cargo
//! feature `remote`, on by default, turns on the one of lasrust-io (AR-4).
//!
//! `pipeline` holds the model of a pipeline, its constructors and the reader
//! of lasR's JSON; `describe` says what each stage needs of a run (6.5);
//! `plan` cuts a run into chunks, `reads` says what each will read, and what
//! is wrong with a run before it reads, and `runner` runs them; `summarise`
//! makes the result of that stage from the parts of the chunks, `raster` merges
//! the cells of the chunks, and `result` writes what a run returns; `output` names, writes
//! and removes its files; `progress` and `report` say what it did, and
//! `checkpoint` which chunks are done, for a run that goes on; `platform` asks the
//! operating system; `prepare` makes the plan of a run from its options, `listing` prints
//! it, and `ending` gives the exit status. The order of a run, from the first check to
//! the last file, is in `api/work.rs`.

#![deny(unsafe_code)]

// The only module of this crate allowed to contain `unsafe` code (AR-5,
// QR-15).
#[allow(unsafe_code)]
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod platform;

pub mod api;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod checkpoint;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod describe;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod ending;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod engine;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod info;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod listing;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod output;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod pipeline;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod plan;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod prepare;
mod printable;
pub mod process;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod progress;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod raster;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod raster_file;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod reads;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod report;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod result;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod run;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod runner;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod summarise;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod trees;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod vectors;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub mod write_las;

#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub use describe::Description;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub use info::Info;
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub use printable::printable;

// What a program on top of this crate needs to open sources: AR-1 lets
// lasrust-cli depend on this crate alone.
#[cfg_attr(not(lasrust_all_docs), doc(hidden))]
pub use lasrust_io::{ByteSources, Environment, HttpSettings, Location};

/// Version of lasrust. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The version of lasR whose JSON and behaviour lasrust follows (CL-3): the
/// tag of the reference (plan 2.2, D22).
pub const LASR_VERSION: &str = "v0.23";

/// The commit of [`LASR_VERSION`].
pub const LASR_COMMIT: &str = "c16f7aa913fdcdad23e0966850693570d5aaff7d";

/// Whether network access, the Cargo feature `remote`, is compiled in.
pub const REMOTE: bool = lasrust_io::REMOTE;

#[cfg(test)]
mod tests {
    use super::{REMOTE, VERSION};

    #[test]
    fn versions_agree() {
        assert_eq!(VERSION, lasrust_core::VERSION);
        assert_eq!(VERSION, lasrust_io::VERSION);
        assert_eq!(VERSION, lasrust_algo::VERSION);
    }

    // Fails when the feature is not forwarded, or when lasrust-io gets `remote`
    // from its default features while this crate is built without it.
    #[test]
    fn remote_feature_matches_lasrust_io() {
        assert_eq!(REMOTE, cfg!(feature = "remote"));
    }
}
