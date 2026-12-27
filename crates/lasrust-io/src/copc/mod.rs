//! COPC files, read by their hierarchy (5.6, IO-32 to IO-36), and written from
//! the nodes of an octree (5.13, IO-65, IO-69, `write.rs`): a LAZ 1.4 file
//! whose chunks are the nodes of an octree, with pages that say where each
//! node is and how many points it holds.
//!
//! [`CopcFile`] opens one as the LAS reader opens any LAZ file.
//! [`CopcFile::nodes`] gives the nodes that a [`Query`], a region of the
//! plane and a depth limit, needs, with their point counts and compressed
//! sizes, from the hierarchy, which the first call reads whole (D83);
//! [`CopcFile::batch`] fetches the nodes, and [`CopcFile::decode`] turns the
//! bytes of one into columns. The points of the nodes are not tested against
//! the region: the engine does that in one place, for every kind of source
//! (DM-23, V2).
//!
//! The hierarchy is data of the file and may lie. What the reader checks, and
//! what follows when a check fails, is said in `hierarchy.rs`; in short, a
//! fault that could lose points is an error, never a shorter answer.
//!
//! The module follows the COPC 1.0 specification (<https://copc.io>). What
//! lasR does was read in its LASlib at `c16f7aa9` (`lascopc.cpp`, class
//! `EPToctree` and `COPCindex`, LGPL-2.1) and run; no code is taken from it.

mod file;
mod hierarchy;
mod info;
mod pages;
mod write;

pub use crate::las::Region;
pub use file::{CopcFile, MAX_PAGES_NAMED, MissingPage, MissingPages, Query};
pub use hierarchy::{Node, VoxelKey};
pub(crate) use info::has_info;
pub use info::{CopcInfo, is_copc};
pub use write::{CopcPlan, CopcWriter, EncodedNode, NodeEncoder, Octree};
