//! Engine of lasr-rs: pipeline model, JSON format, planner, scheduler and
//! stages.
//!
//! This crate depends on lasr-core, lasr-io and lasr-algo (AR-1). Its Cargo
//! feature `remote`, on by default, turns on the one of lasr-io (AR-4).
//!
//! [`pipeline`] holds the model of a pipeline, its constructors and the reader
//! of lasR's JSON; [`describe`] says what each stage needs of a run (6.5);
//! [`plan`] cuts a run into chunks, [`reads`] says what each will read, and what
//! is wrong with a run before it reads, and [`runner`] runs them; [`summarise`]
//! makes the result of that stage from the parts of the chunks, [`raster`] merges
//! the cells of the chunks, and [`result`] writes what a run returns; [`output`] names, writes and removes its files;
//! [`progress`] and [`report`] say what it did; [`platform`] asks the operating
//! system. For the command line, [`prepare`] makes the plan of a run from its
//! options, [`listing`] prints it, and [`ending`] gives the exit status.

#![deny(unsafe_code)]

// The only module of this crate allowed to contain `unsafe` code (AR-5,
// QR-15).
#[allow(unsafe_code)]
pub mod platform;

pub mod describe;
pub mod ending;
pub mod engine;
pub mod info;
pub mod listing;
pub mod output;
pub mod pipeline;
pub mod plan;
pub mod prepare;
mod printable;
pub mod progress;
pub mod raster;
pub mod raster_file;
pub mod reads;
pub mod report;
pub mod result;
pub mod run;
pub mod runner;
pub mod summarise;
pub mod trees;
pub mod vectors;
pub mod write_las;

pub use describe::Description;
pub use info::Info;
pub use printable::printable;

// What a program on top of this crate needs to open sources: AR-1 lets
// lasr-cli depend on this crate alone.
pub use lasr_io::{ByteSources, Environment, HttpSettings, Location};

/// Version of lasr-rs. Every crate of the workspace has the same version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The version of lasR whose JSON and behaviour lasr-rs follows (CL-3): the
/// tag of the reference (plan 2.2, D22).
pub const LASR_VERSION: &str = "v0.23";

/// The commit of [`LASR_VERSION`].
pub const LASR_COMMIT: &str = "c16f7aa913fdcdad23e0966850693570d5aaff7d";

/// Whether network access, the Cargo feature `remote`, is compiled in.
pub const REMOTE: bool = lasr_io::REMOTE;

#[cfg(test)]
mod tests {
    use super::{REMOTE, VERSION};

    #[test]
    fn versions_agree() {
        assert_eq!(VERSION, lasr_core::VERSION);
        assert_eq!(VERSION, lasr_io::VERSION);
        assert_eq!(VERSION, lasr_algo::VERSION);
    }

    // Fails when the feature is not forwarded, or when lasr-io gets `remote`
    // from its default features while this crate is built without it.
    #[test]
    fn remote_feature_matches_lasr_io() {
        assert_eq!(REMOTE, cfg!(feature = "remote"));
    }
}
