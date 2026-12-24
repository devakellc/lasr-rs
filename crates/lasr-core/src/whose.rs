//! Which chunk owns a point, as the chunk that has it sees it (ST-33, D407).

/// Which chunk owns a point. The file that gave the point and the coordinates that it gave
/// say it, and the place of a point in the chunk does not: the boxes of files overlap, and
/// a matrix moves points. A cloud holds one for each point
/// ([`owners`](crate::PointCloud::owners)) in runs with a stage that asks for it.
///
/// Of several points at one place, as files can share them, the greatest says whose the
/// place is: that of the first chunk that owns one of them, which every chunk that reads
/// them finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Whose {
    /// None: its file is only read for the buffer of others (DM-25), or no query asks for
    /// it.
    Nobody,
    /// A chunk after this one, and none before it.
    Later,
    /// This chunk: a core point.
    Own,
    /// A chunk before this one.
    Earlier,
}

impl Whose {
    /// What it takes for each point, for the estimate of a chunk (EN-13).
    pub const BYTES: usize = size_of::<Self>();
}
