//! Which chunk owns the points of the buffer of a chunk (ST-33, D407).

use std::cmp::Ordering;
use std::ops::ControlFlow;

use lasr_core::Whose;

use super::boxes::{edges, grown, touch};
use super::owner::Cell;
use super::{Chunk, Chunks, Cut, boxes_of, chunk};

/// Says of the points of the buffer of a chunk which chunk owns them, by the source that
/// gave them and the coordinates that it gave, as [`Chunk::test`] does for its own: every
/// chunk that reads a point finds the same.
#[derive(Debug)]
pub(crate) struct Owners<'c> {
    chunks: &'c Chunks,
    index: u32,
    /// Its number among the pieces of a chunk that was split, or 0.
    number: u32,
    /// The other pieces whose points can lie in its buffer.
    pieces: Vec<(u32, Cell)>,
}

impl<'c> Owners<'c> {
    pub(crate) fn new(chunks: &'c Chunks, of: &Chunk) -> Self {
        let index = of.index() as u32;
        let number = of.piece().map_or(0, |piece| piece.number as u32);
        let mut pieces = Vec::new();
        if of.piece().is_some() {
            let kept = grown(of.cell.without_end(), chunks.buffer.reach());
            // The pieces of a chunk follow one another, in the order of their numbers.
            let (before, after) = chunks.entries.split_at(of.place());
            let all = before.iter().rev().take_while(|e| e.index == index);
            let all = all.chain(after.iter().take_while(|e| e.index == index));
            let all = all.filter_map(|entry| chunks.pieces.get(entry.piece? as usize));
            let near = all.filter(|p| p.number != number && touch(p.cell.without_end(), kept));
            pieces.extend(near.map(|piece| (piece.number, piece.cell)));
        }
        Self {
            chunks,
            index,
            number,
            pieces,
        }
    }

    /// Whose a point of the buffer is that this source gave with these coordinates. Of
    /// several queries that hold it, the first.
    pub(crate) fn whose(&self, source: usize, x: f64, y: f64) -> Whose {
        let chunks = self.chunks;
        let of = |index: u32| match index.cmp(&self.index) {
            Ordering::Less => Whose::Earlier,
            Ordering::Equal => self.of_pieces(x, y),
            Ordering::Greater => Whose::Later,
        };
        match &chunks.cut {
            Cut::File { noprocess } => match noprocess {
                Some(noprocess) if noprocess[source] => Whose::Nobody,
                _ => of(source as u32),
            },
            Cut::Grid { lattice, squares } => {
                let bounds = edges(&chunks.sources[source].bounds);
                let reach = chunks.buffer.reach();
                let square = lattice.find(squares, x, y).filter(|&square| {
                    let cell = lattice.cell_of(squares[square]);
                    touch(grown(cell.without_end(), reach), bounds)
                });
                square.map_or(Whose::Nobody, |square| of(square as u32))
            }
            Cut::Query { queries, boxes } => {
                let bounds = edges(&chunks.sources[source].bounds);
                let mut found = Whose::Nobody;
                let _ = boxes_of(queries, boxes).each([x, y, x, y], |index| {
                    let query = &queries[index as usize];
                    if chunk::shape_of(query).contains(x, y) && chunks.query_reads(query, bounds) {
                        found = found.max(of(index));
                    }
                    match found {
                        Whose::Earlier => ControlFlow::Break(()),
                        _ => ControlFlow::Continue(()),
                    }
                });
                found
            }
        }
    }

    /// Whose a point is that lies in this chunk before it was split.
    fn of_pieces(&self, x: f64, y: f64) -> Whose {
        let owns = |cell: &Cell| cell.owns_of([x, y, x, y]);
        let found = self.pieces.iter().find(|(_, cell)| owns(cell));
        match found {
            Some(&(number, _)) if number < self.number => Whose::Earlier,
            Some(_) => Whose::Later,
            None => Whose::Nobody,
        }
    }
}
