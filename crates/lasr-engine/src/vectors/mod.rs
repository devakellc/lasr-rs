//! The vector files of a stage (IO-61): one for the run, in the order of the chunks
//! (EN-30, EN-38), or one for each chunk.
//!
//! A stage makes a [`VectorOutput`] when it is set up, with the [`Layer`] that its
//! features are of, and hands it the calls that it gets from the engine:
//!
//! | In | Call |
//! |---|---|
//! | setup | [`VectorOutput::new`], [`VectorOutput::warnings`] |
//! | `needs`, `prepare`, `sink` | the methods of these names |
//! | `points`, `take`, `end` | [`VectorOutput::add`], as often as it has features |
//! | `end` | [`VectorOutput::end`] |
//! | `commit`, `held`, `join`, `finish`, `result` | the methods of these names |
//!
//! Features are encoded on the pool, piece by piece, and go out in the order in which
//! they were given. The bytes of a file follow from the features alone: neither the
//! threads nor the pieces change them (EN-40).
//!
//! The extension of the output says the format, GeoJSON or FlatGeobuf. A FlatGeobuf file has
//! its features in the order of its index, not in that of the chunks, and one more scratch
//! file while it is written (IO-70).
//!
//! A run without a feature writes a file without one (IO-62), and so does a chunk that
//! has a file of its own, unless its core region is empty, as for a raster (EN-46).
//!
//! With [`Numbers::OfRun`] a feature gets the number that is its place among those of the
//! run, from 0 (ST-30). It is known once the chunks before have ended: the file of the run
//! gets it as the features are written, and a file of a chunk is written when the turn of
//! the chunk comes, from features that wait encoded in memory. That memory is bounded: what a
//! chunk holds until it ends counts in its need, and what waits after that counts in the
//! sixteenth of the budget that is reserved for the outputs of chunks (EN-23,
//! [`VectorOutput::held`]), beyond which the chunks wait themselves. Only tree tops and their
//! metrics are numbered, some hundred bytes each; features without numbers, such as
//! triangles, go to the file of their chunk as they are encoded, and never wait.
//!
//! [`Layer`]: lasr_core::vector::Layer

mod format;
mod write;

pub use write::{ChunkVectors, Numbers, VectorOutput, VectorSum, VectorsOfChunk};
