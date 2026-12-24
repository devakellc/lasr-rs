//! Which chunk owns the points of the buffer of a chunk (ST-33, D407).

use std::cmp::Ordering;
use std::ops::ControlFlow;

use lasr_core::{Owner, Whose};

use super::boxes::{Edges, edges, grown, touch};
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
    /// Whether an earlier query can hold points of this one.
    overlaps: bool,
    /// The chunks of queries near this one that own no points (D424): those of a query, or
    /// the pieces of it that these cells tell.
    without: Vec<(u32, Option<Cell>)>,
}

impl<'c> Owners<'c> {
    /// Those of the chunks, by their places, of which `counts` says that they get to what
    /// asks: a query that is stopped before it owns no points (D424).
    pub(crate) fn new(chunks: &'c Chunks, of: &Chunk, counts: impl Fn(usize) -> bool) -> Self {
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
        let overlaps = match &chunks.cut {
            Cut::Query { queries, boxes } => {
                let around = chunk::reach_of(&queries[of.index()], 0.0);
                boxes_of(queries, boxes).any(around, |other| other < index)
            }
            _ => false,
        };
        let mut without = Vec::new();
        if let Cut::Query { queries, boxes } = &chunks.cut {
            let around = chunk::reach_of(&queries[of.index()], chunks.buffer.reach());
            let _ = boxes_of(queries, boxes).each(around, |query| {
                let first = chunks.entries.partition_point(|entry| entry.index < query);
                let all = chunks.entries.iter().enumerate().skip(first);
                let all = all.take_while(|(_, entry)| entry.index == query);
                let stopped = all.filter(|&(place, _)| place != of.place() && !counts(place));
                without.extend(stopped.map(|(_, entry)| {
                    let piece = entry
                        .piece
                        .and_then(|piece| chunks.pieces.get(piece as usize));
                    (query, piece.map(|piece| piece.cell))
                }));
                ControlFlow::Continue(())
            });
        }
        Self {
            chunks,
            index,
            number,
            pieces,
            overlaps,
            without,
        }
    }

    /// Whether a query owns a point at this place of a source of this box, and is not
    /// stopped where the point is.
    fn query_owns(&self, query: u32, at: [f64; 2], bounds: Edges) -> bool {
        let [x, y] = at;
        let is_without = |&(of, cell): &(u32, Option<Cell>)| {
            of == query && cell.is_none_or(|cell| cell.owns_of([x, y, x, y]))
        };
        self.chunks.query_holds(query, at, bounds) && !self.without.iter().any(is_without)
    }

    /// Whose a core point of the chunk is: in the run of an earlier query, if one holds it.
    pub(crate) fn of_core(&self, source: usize, x: f64, y: f64) -> Owner {
        match &self.chunks.cut {
            Cut::Query { queries, boxes } if self.overlaps => {
                let bounds = edges(&self.chunks.sources[source].bounds);
                let is_earlier = boxes_of(queries, boxes).any([x, y, x, y], |index| {
                    index < self.index && self.query_owns(index, [x, y], bounds)
                });
                let of_run = match is_earlier {
                    true => Whose::Earlier,
                    false => Whose::Own,
                };
                Owner::new(of_run, Whose::Own)
            }
            _ => Owner::of_both(Whose::Own),
        }
    }

    /// Whose a point of the buffer is that this source gave with these coordinates. Of
    /// several queries that hold it, the first; and without the others, of the pieces of
    /// this one.
    pub(crate) fn whose(&self, source: usize, x: f64, y: f64) -> Owner {
        let chunks = self.chunks;
        let of = |index: u32| match index.cmp(&self.index) {
            Ordering::Less => Whose::Earlier,
            Ordering::Equal => self.of_pieces(x, y),
            Ordering::Greater => Whose::Later,
        };
        match &chunks.cut {
            Cut::File { noprocess } => match noprocess {
                Some(noprocess) if noprocess[source] => Owner::of_both(Whose::Nobody),
                _ => Owner::of_both(of(source as u32)),
            },
            Cut::Grid { lattice, squares } => {
                let bounds = edges(&chunks.sources[source].bounds);
                let reach = chunks.buffer.reach();
                let square = lattice.find(squares, x, y).filter(|&square| {
                    let cell = lattice.cell_of(squares[square]);
                    touch(grown(cell.without_end(), reach), bounds)
                });
                Owner::of_both(square.map_or(Whose::Nobody, |square| of(square as u32)))
            }
            Cut::Query { queries, boxes } => {
                let bounds = edges(&chunks.sources[source].bounds);
                let mut found = Whose::Nobody;
                let _ = boxes_of(queries, boxes).each([x, y, x, y], |index| {
                    if self.query_owns(index, [x, y], bounds) {
                        found = found.max(of(index));
                    }
                    match found {
                        Whose::Earlier => ControlFlow::Break(()),
                        _ => ControlFlow::Continue(()),
                    }
                });
                let is_split = !self.pieces.is_empty();
                let of_query = match is_split && self.query_owns(self.index, [x, y], bounds) {
                    true => self.of_pieces(x, y),
                    false => Whose::Nobody,
                };
                Owner::new(found, of_query)
            }
        }
    }

    /// Whether other chunks can own points of that of a query: the other pieces of the
    /// query, and in what the run has once those of other queries that overlap it.
    pub(crate) fn is_shared(chunks: &Chunks, chunk: &Chunk, is_of_run: bool) -> bool {
        let Cut::Query { queries, boxes } = &chunks.cut else {
            return false;
        };
        let around = chunk::reach_of(&queries[chunk.index()], 0.0);
        let other = |other: u32| other as usize != chunk.index();
        chunk.piece().is_some() || is_of_run && boxes_of(queries, boxes).any(around, other)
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
