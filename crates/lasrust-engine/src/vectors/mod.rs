//! The vector files of a stage (IO-61): one for the run, in the order of the chunks
//! (EN-30, EN-38), or one for each chunk.
//!
//! A stage makes a [`VectorOutput`] when it is set up, with the [`Layer`] that its
//! features are of, and hands it the calls that it gets from the engine:
//!
//! | In | Call |
//! |---|---|
//! | setup | [`VectorOutput::new`], [`VectorOutput::warnings`] |
//! | `needs`, `prepare`, `sink`, `grown` | the methods of these names |
//! | `points`, `take`, `end` | [`VectorOutput::add`], or [`VectorOutput::add_trees`] for features of trees, as often as it has some |
//! | `end` | [`VectorOutput::end`] |
//! | `commit`, `join`, `finish`, `result` | the methods of these names |
//!
//! Features are encoded on the pool, piece by piece, and go out in the order in which
//! they were given. The bytes of a file follow from the features alone: neither the
//! threads nor the pieces change them (EN-40).
//!
//! The extension of the output says the format, GeoJSON, FlatGeobuf or GeoPackage. A
//! FlatGeobuf file has its features in the order of its index, a GeoPackage file in that of
//! their numbers, and not in that of the chunks; both have one more scratch file while they
//! are written (IO-70, IO-72).
//!
//! A run without a feature writes a file without one (IO-62), and so does a chunk that
//! has a file of its own, unless its core region is empty, as for a raster (EN-46).
//!
//! With [`Numbers::OfRun`] a feature gets the number that is its place among those of the
//! run, from 0 (ST-30). It is known once the chunks before have ended, so that files of
//! chunks go through an ordered output too: each is written, and gets its name, when the
//! turn of its chunk comes (D391). One that cannot be written then ends the run, also one
//! that keeps going (D393), while a file whose features have no such numbers fails its
//! chunk alone. Features wait encoded, in 64 MiB of memory that are reserved for the output
//! (EN-23), then in its spill file, and beyond that their chunks wait (EN-30).
//!
//! Where queries overlap, several chunks have a feature of one tree. It has the first
//! number in each of their files, and the file of the run has it once (D408).
//!
//! [`Layer`]: lasrust_core::vector::Layer

mod format;
mod write;

#[cfg(test)]
pub(crate) use write::POINT_BYTES;
pub use write::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};
