//! What the stage `info` tells of a source beside its header (ST-2): the depths of
//! the octree of a COPC file, and the attributes that its points have at a stage.

use lasr_core::Schema;
use lasr_io::SourceKind;
use lasr_io::copc::Query;

use super::error::ReadError;
use super::units::{OpenSource, Reader};
use super::{ReadPlan, checks, lock};

/// The nodes of one depth that hold points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Depth {
    pub(crate) points: u64,
    pub(crate) nodes: u64,
}

/// The octree of a COPC file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Depths {
    /// The distance between the points of the root node, as the file says it; half
    /// of it at each depth below.
    pub(crate) spacing: f64,
    /// From the root to the deepest node with points.
    pub(crate) all: Vec<Depth>,
}

impl Depths {
    fn of(source: &OpenSource<'_>) -> Result<Option<Self>, ReadError> {
        let Reader::Copc(file) = source.reader() else {
            return Ok(None);
        };
        let mut all: Vec<Depth> = Vec::new();
        for node in source.nodes_of(file, &Query::default())? {
            let depth = node.key().depth as usize;
            if all.len() <= depth {
                all.resize(depth + 1, Depth::default());
            }
            all[depth].points += node.point_count();
            all[depth].nodes += 1;
        }
        let spacing = file.info().spacing();
        Ok(Some(Self { spacing, all }))
    }
}

impl ReadPlan<'_> {
    /// The depths of the source at a place in the catalog, whatever the depth limit
    /// of the reader; `None` for one that is not a COPC file, or whose hierarchy
    /// cannot be used. The file is opened unless it is, and closed again when no
    /// chunk to come reads it. Not on a thread of the computation pool (EN-19).
    ///
    /// # Errors
    ///
    /// Those of [`source`](Self::source), and of the hierarchy.
    pub(crate) fn depths(&self, index: usize) -> Result<Option<Depths>, ReadError> {
        // Any other is told by its header.
        if self.catalog.sources()[index].kind() != Some(SourceKind::Copc) {
            return Ok(None);
        }
        let open = self.source(index)?;
        let depths = Depths::of(&open);
        drop(open);
        let mut slot = lock(&self.slots[index]);
        if slot.readers == 0 {
            slot.close();
        }
        depths
    }

    /// The schema that the points of a source of this one have where a stage is.
    pub(crate) fn schema_at(&self, stage: usize, source: &Schema) -> Schema {
        let mut all = checks::schemas(self.pipeline, source);
        all.swap_remove(stage)
    }
}
