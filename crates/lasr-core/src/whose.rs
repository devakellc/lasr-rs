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

/// Whose a point is, twice: among all chunks of the run, for what the run has once (D420);
/// and among the pieces of the query of the chunk, as if there were no other query, for
/// what each query has for itself (D423). Without queries the two are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Owner(u8);

impl Owner {
    /// What it takes for each point, for the estimate of a chunk (EN-13).
    pub const BYTES: usize = size_of::<Self>();

    const ALL: [Whose; 4] = [Whose::Nobody, Whose::Later, Whose::Own, Whose::Earlier];

    /// Whose it is in the run, and in the query alone.
    pub const fn new(of_run: Whose, of_query: Whose) -> Self {
        Self(of_run as u8 | (of_query as u8) << 2)
    }

    /// The same in both, as without queries.
    pub const fn of_both(whose: Whose) -> Self {
        Self::new(whose, whose)
    }

    /// Whose it is among all chunks of the run.
    pub const fn of_run(self) -> Whose {
        Self::ALL[(self.0 & 3) as usize]
    }

    /// Whose it is among the pieces of the query.
    pub const fn of_query(self) -> Whose {
        Self::ALL[(self.0 >> 2 & 3) as usize]
    }

    /// Whose a place is that has two points: the greater of each.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self::new(
            self.of_run().max(other.of_run()),
            self.of_query().max(other.of_query()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_keeps_both() {
        for of_run in Owner::ALL {
            for of_query in Owner::ALL {
                let owner = Owner::new(of_run, of_query);
                assert_eq!((owner.of_run(), owner.of_query()), (of_run, of_query));
                for whose in Owner::ALL {
                    let both = owner.or(Owner::of_both(whose));
                    assert_eq!(both, Owner::new(of_run.max(whose), of_query.max(whose)));
                }
            }
        }
    }
}
