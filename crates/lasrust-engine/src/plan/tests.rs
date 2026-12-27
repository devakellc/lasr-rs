//! The rules of 4.4 against a slow and obvious version of them, which looks
//! at every square, source and coordinate, and hostile numbers.

use std::collections::HashSet;

use lasrust_core::{Owner, Scaling, Whose};
use lasrust_io::las::Region;

use super::boxes::TESTED;
use super::random::Random;
use super::*;

fn bounds([west, south, east, north]: Edges) -> BoundingBox {
    BoundingBox::new(west, south, east, north).unwrap()
}

fn sources(boxes: &[Edges]) -> Vec<Source> {
    let source = |(i, &b): (usize, &Edges)| Source {
        stem: format!("s{i}"),
        bounds: bounds(b),
    };
    boxes.iter().enumerate().map(source).collect()
}

fn asked(buffer: f64) -> Buffer {
    Buffer::new(buffer, []).unwrap()
}

/// A chunk as the specification describes it, all of it computed at once.
#[derive(Debug)]
struct Model {
    index: usize,
    name: String,
    /// West, south, east, north, or a disc.
    core: Result<Edges, [f64; 3]>,
    /// What decides a core point, given its source.
    rule: Rule,
    sources: Vec<usize>,
}

#[derive(Debug)]
enum Rule {
    Source(usize),
    /// West, south, east, north; the outer sides infinite.
    Square(Edges),
    Query(Query),
}

/// The chunks of a run, by looking at everything.
fn model(boxes: &[Edges], cutting: &Cutting<'_>) -> Vec<Model> {
    let buffer = cutting.buffer.width();
    let catalog = boxes.iter().copied().reduce(|a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    });
    let catalog = catalog.unwrap();
    let hits = |a: Edges| -> Vec<usize> {
        let meets = |b: &Edges| !(a[2] < b[0] || a[0] > b[2] || a[3] < b[1] || a[1] > b[3]);
        (0..boxes.len()).filter(|&i| meets(&boxes[i])).collect()
    };
    let grow = |a: Edges, by: f64| [a[0] - by, a[1] - by, a[2] + by, a[3] + by];
    let name = |a: Edges, index: usize| {
        let (x, y) = ((a[0] + a[2]) / 2.0, (a[1] + a[3]) / 2.0);
        let of = hits(grow([x, y, x, y], 1e-8));
        let of = of
            .first()
            .copied()
            .unwrap_or_else(|| hits(grow(a, buffer))[0]);
        format!("s{of}_{index}")
    };
    let clip = |a: Edges| {
        [
            a[0].max(catalog[0]),
            a[1].max(catalog[1]),
            a[2].min(catalog[2]),
            a[3].min(catalog[3]),
        ]
    };
    let mut chunks = Vec::new();
    if !cutting.queries.is_empty() {
        for (index, &query) in cutting.queries.iter().enumerate() {
            let area = match query {
                Query::Circle { x, y, radius: r } => [x - r, y - r, x + r, y + r],
                Query::Rectangle(b) => [b.xmin(), b.ymin(), b.xmax(), b.ymax()],
            };
            if hits(grow(area, buffer)).is_empty() {
                continue;
            }
            let clipped = clip(area);
            let mut core = Ok(clipped);
            if let Query::Circle { x, y, radius } = query {
                let corners = [(0, 1), (0, 3), (2, 1), (2, 3)];
                let inside = |&(i, j): &(usize, usize)| {
                    (clipped[i] - x).powi(2) + (clipped[j] - y).powi(2) < radius * radius
                };
                let empty = clipped[0] > clipped[2] || clipped[1] > clipped[3];
                if !empty && !corners.iter().all(inside) {
                    core = Err([x, y, radius]);
                }
            }
            chunks.push(Model {
                index,
                name: name(area, index),
                core,
                rule: Rule::Query(query),
                sources: hits(grow(area, cutting.buffer.reach())),
            });
        }
    } else if cutting.chunk > 0.0 {
        // DM-28, written out.
        let size = cutting.chunk;
        let lines = |low: f64, high: f64| -> Vec<f64> {
            let first = ((low - size / 2.0) / size).round();
            let last = ((high - size / 2.0) / size).round() + 1.0;
            let count = (last - first) as usize;
            (0..=count).map(|i| (first + i as f64) * size).collect()
        };
        let (x, y) = (lines(catalog[0], catalog[2]), lines(catalog[1], catalog[3]));
        for row in (0..y.len() - 1).rev() {
            for column in 0..x.len() - 1 {
                let square = [x[column], y[row], x[column + 1], y[row + 1]];
                if hits(square).is_empty() {
                    continue;
                }
                let index = chunks.len();
                let mut owned = square;
                if column == 0 {
                    owned[0] = f64::NEG_INFINITY;
                }
                if row == 0 {
                    owned[1] = f64::NEG_INFINITY;
                }
                if column == x.len() - 2 {
                    owned[2] = f64::INFINITY;
                }
                if row == y.len() - 2 {
                    owned[3] = f64::INFINITY;
                }
                chunks.push(Model {
                    index,
                    name: name(square, index),
                    core: Ok(clip(square)),
                    rule: Rule::Square(owned),
                    sources: hits(grow(square, cutting.buffer.reach())),
                });
            }
        }
    } else {
        for index in 0..boxes.len() {
            if cutting.noprocess.is_some_and(|n| n[index]) {
                continue;
            }
            let mut reads = vec![index];
            if buffer > 0.0 {
                let others = hits(grow(boxes[index], cutting.buffer.reach())).into_iter();
                reads.extend(others.filter(|&i| i != index));
            }
            chunks.push(Model {
                index,
                name: format!("s{index}"),
                core: Ok(boxes[index]),
                rule: Rule::Source(index),
                sources: reads,
            });
        }
    }
    chunks
}

/// Places of a box where a rule can change its answer: its corners, its middle,
/// and those on and beside the edges given.
fn places_of(b: Edges, edges: &[Edges]) -> Vec<[f64; 2]> {
    let along = |axis: usize| -> Vec<f64> {
        let ends = [b[axis], b[axis + 2], f64::midpoint(b[axis], b[axis + 2])];
        let lines = edges.iter().flat_map(|e| [e[axis], e[axis + 2]]);
        let lines = lines.flat_map(|v| [v, v.next_up(), v.next_down()]);
        let within = |v: &f64| b[axis] <= *v && *v <= b[axis + 2];
        ends.into_iter().chain(lines.filter(within)).collect()
    };
    let (x, y) = (along(0), along(1));
    let row = |&y: &f64| x.iter().map(move |&x| [x, y]).collect::<Vec<_>>();
    y.iter().flat_map(row).collect()
}

/// Whether the closed core region of a chunk touches a box.
fn chunk_touches(chunk: &Chunk, b: Edges) -> bool {
    let core = chunk.core().bounds();
    core.is_some_and(|core| touch(edges(&core), b))
}

impl Model {
    /// Whether some place of a box of a source is a core point.
    fn owns_in(&self, source: usize, b: Edges) -> bool {
        let line = match self.rule {
            Rule::Source(_) => b,
            Rule::Square(square) => square,
            // Its middle, where it is nearest to a box beside it.
            Rule::Query(Query::Circle { x, y, .. }) => [x, y, x, y],
            Rule::Query(Query::Rectangle(b)) => edges(&b),
        };
        let mut places = places_of(b, &[line]).into_iter();
        places.any(|at| self.place(source, at, 0.0) == Place::Core)
    }

    /// The place of a point by its coordinates.
    fn place(&self, source: usize, [x, y]: [f64; 2], reach: f64) -> Place {
        let near = |[cx, cy, r]: [f64; 3]| (cx - x).powi(2) + (cy - y).powi(2) <= r * r;
        let core = match self.rule {
            Rule::Source(own) => own == source,
            Rule::Square(s) => {
                (x >= s[0] || s[0].is_infinite())
                    && (x < s[2] || s[2].is_infinite())
                    && (y > s[1] || s[1].is_infinite())
                    && (y <= s[3] || s[3].is_infinite())
            }
            Rule::Query(Query::Circle { x, y, radius }) => near([x, y, radius]),
            Rule::Query(Query::Rectangle(b)) => {
                b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
            }
        };
        let grown = match (self.core, &self.rule) {
            (Err([x, y, r]), _) => near([x, y, r + reach]),
            // An empty core region: the disc is still what is grown.
            (Ok(c), &Rule::Query(Query::Circle { x, y, radius })) if c[0] > c[2] || c[1] > c[3] => {
                near([x, y, radius + reach])
            }
            (Ok(c), _) => {
                c[0] - reach <= x && x <= c[2] + reach && c[1] - reach <= y && y <= c[3] + reach
            }
        };
        match (core, grown) {
            (true, _) => Place::Core,
            (false, true) => Place::Buffer,
            (false, false) => Place::Dropped,
        }
    }
}

/// Points of a source in its own scale.
struct Points {
    scaling: [Scaling; 2],
    x: Vec<i32>,
    y: Vec<i32>,
}

impl Points {
    /// Points on a lattice of whole and half metres around the origin, where
    /// the edges are, and near it: beside the box and far beyond it too.
    fn some(random: &mut Random, count: usize) -> Self {
        let steps = [0.01, 0.25, 0.5, 0.1, -0.5, 0.03];
        let scaling =
            [0; 2].map(|_| Scaling::new(random.pick(&steps), random.pick(&[0.0, 7.0, -3.3])));
        let scaling = scaling.map(Result::unwrap);
        let mut axis = |s: Scaling| -> Vec<i32> {
            let one = |random: &mut Random| {
                let at = f64::from(random.below(160)) / 2.0 - 20.0;
                let beside = random.below(7) as i32 - 3;
                (((at - s.offset()) / s.scale()).round() as i32).saturating_add(beside)
            };
            (0..count).map(|_| one(random)).collect()
        };
        let (x, y) = (axis(scaling[0]), axis(scaling[1]));
        Self { scaling, x, y }
    }

    fn at(&self, i: usize) -> [f64; 2] {
        let [x, y] = self.scaling;
        [x.coordinate(self.x[i]), y.coordinate(self.y[i])]
    }

    fn places(&self, chunk: &Chunk, source: usize) -> Vec<Place> {
        let mut places = vec![Place::Core; 3];
        let test = chunk.test(source, self.scaling);
        test.places(&self.x, &self.y, &mut places);
        assert_eq!(places.len(), self.x.len());
        if test.is_all_core() {
            assert!(places.iter().all(|&p| p == Place::Core));
        }
        // Every point that is kept lies in the region that is read.
        if let Some(region) = chunk.region(source) {
            for (i, place) in places.iter().enumerate() {
                let [x, y] = self.at(i);
                assert!(*place == Place::Dropped || region.contains(x, y));
            }
        }
        places
    }
}

/// Every chunk says of each point that it reads whose it is as all chunks together have it
/// (D407, D420): the first that has it in its core region; and as the pieces of its query
/// have it (D423). Gives how many points were of nobody, later, own and earlier in the run,
/// and of how many the query says another thing.
fn agree_on_owners(chunks: &Chunks, points: &[Points]) -> [usize; 5] {
    // Some queries are stopped (D424), in runs that split none.
    if chunks.iter().all(|chunk| chunk.piece().is_none()) {
        owners_without(chunks, points, |place| place % 3 != 0);
        owners_without(chunks, points, |place| place % 2 != 0);
    }
    owners_without(chunks, points, |_| true)
}

/// The same where the chunks of some places are stopped: of these a query owns no points.
fn owners_without(
    chunks: &Chunks,
    points: &[Points],
    goes_on: impl Fn(usize) -> bool,
) -> [usize; 5] {
    let mut counts = [0; 5];
    for (source, points) in points.iter().enumerate() {
        let read = chunks.iter().filter(|c| {
            let mut sources = c.sources().iter();
            sources.any(|s| s.index == source)
        });
        let read: Vec<_> = read.collect();
        let places: Vec<_> = read.iter().map(|c| points.places(c, source)).collect();
        let owners: Vec<_> = read
            .iter()
            .map(|c| Owners::new(chunks, c, &goes_on))
            .collect();
        for i in 0..points.x.len() {
            let [x, y] = points.at(i);
            let is_core = |at: &usize| {
                let counts = read[*at].query().is_none() || goes_on(read[*at].place());
                counts && places[*at][i] == Place::Core
            };
            for (at, chunk) in read.iter().enumerate() {
                if !goes_on(chunk.place()) {
                    continue;
                }
                let found = match places[at][i] {
                    Place::Dropped => continue,
                    Place::Core => owners[at].of_core(source, x, y),
                    Place::Buffer => owners[at].whose(source, x, y),
                };
                let whose = |first: Option<usize>| match first {
                    None => Whose::Nobody,
                    Some(first) if first < at => Whose::Earlier,
                    Some(first) if first == at => Whose::Own,
                    Some(_) => Whose::Later,
                };
                let of_run = whose((0..read.len()).find(is_core));
                let pieces = |at: &usize| read[*at].index() == chunk.index();
                let of_query = match chunk.query() {
                    Some(_) => whose((0..read.len()).filter(pieces).find(is_core)),
                    None => of_run,
                };
                let what = || format!("{x} {y} of {source} in {}", chunk.name());
                assert_eq!(found, Owner::new(of_run, of_query), "{}", what());
                counts[of_run as usize] += 1;
                counts[4] += usize::from(of_query != of_run);
            }
        }
    }
    counts
}

/// Adds them up.
fn add(sums: &mut [usize; 5], more: [usize; 5]) {
    sums.iter_mut().zip(more).for_each(|(sum, n)| *sum += n);
}

/// Boxes on a lattice of whole metres: they share edges, overlap, lie apart
/// and can have no width.
fn some_boxes(random: &mut Random) -> Vec<Edges> {
    let count = 1 + random.below(6);
    let mut one = || {
        let [x, y] = [0; 2].map(|_| f64::from(random.below(40)) - 10.0);
        let [w, h] = [0; 2].map(|_| f64::from(random.pick(&[0, 1, 5, 10, 10, 20])));
        [x, y, x + w, y + h]
    };
    (0..count).map(|_| one()).collect()
}

fn some_queries(random: &mut Random) -> Vec<Query> {
    let count = 1 + random.below(5);
    let mut one = || {
        let [x, y] = [0; 2].map(|_| f64::from(random.below(60)) - 20.0);
        if random.below(2) == 0 {
            let radius = random.pick(&[0.5, 3.0, 5.0, 12.5, 40.0]);
            return Query::Circle { x, y, radius };
        }
        let [w, h] = [0; 2].map(|_| f64::from(random.pick(&[0, 1, 7, 10, 30])));
        Query::Rectangle(bounds([x, y, x + w, y + h]))
    };
    (0..count).map(|_| one()).collect()
}

/// Every kind of cut over random boxes against the model: the chunks, their
/// order, names, regions and sources, the place of points inside and outside
/// the boxes, and whether a point has an owner.
#[test]
fn random_runs_follow_the_rules_written_out() {
    let mut random = Random::new(3);
    let (mut lost, mut owned_outside, mut empty, mut discs, mut shared) = (0, 0, 0, 0, 0);
    let (mut touching, mut whose) = (0, [0; 5]);
    for _ in 0..700 {
        let boxes = some_boxes(&mut random);
        let kind = random.below(3);
        let queries = some_queries(&mut random);
        let noprocess: Vec<bool> = boxes.iter().map(|_| random.below(4) == 0).collect();
        let width = random.pick(&[0.0, 0.0, 1.0, 2.5, 10.0]);
        let need = Need {
            distance: random.pick(&[0.0, 1.0]),
            cell: 1.0,
        };
        let cutting = Cutting {
            chunk: if kind == 1 {
                random.pick(&[3.0, 5.0, 10.0, 7.3, 0.7, 100.0])
            } else {
                0.0
            },
            queries: if kind == 2 { &queries } else { &[] },
            noprocess: (random.below(2) == 0).then_some(&noprocess[..]),
            buffer: Buffer::new(width, [need]).unwrap(),
        };
        let reach = cutting.buffer.reach();
        let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
        let model = model(&boxes, &cutting);
        let what = || format!("{boxes:?} {cutting:?}");
        assert_eq!(chunks.len(), model.len(), "{}", what());
        for (place, (chunk, expected)) in chunks.iter().zip(&model).enumerate() {
            assert_eq!(chunk.place(), place);
            assert_eq!(chunk.index(), expected.index, "{}", what());
            assert_eq!(chunk.name(), expected.name, "{}", what());
            let reads: Vec<usize> = chunk.sources().iter().map(|s| s.index).collect();
            assert_eq!(reads, expected.sources, "{}", what());
            // Not for chunks of 0.7 m, of which there are thousands.
            if chunks.len() < 200 {
                for s in chunk.sources() {
                    let b = boxes[s.index];
                    let owns = expected.owns_in(s.index, b);
                    assert_eq!(s.core, owns, "{s:?} of {} {}", chunk.name(), what());
                    touching += usize::from(kind == 1 && !owns && chunk_touches(&chunk, b));
                }
            }
            match (chunk.core(), expected.core) {
                (Core::Rectangle(b), Ok(e)) => assert_eq!(edges(&b), e, "{}", what()),
                (Core::Disc { x, y, radius }, Err(e)) => {
                    assert_eq!([x, y, radius], e);
                    discs += 1;
                }
                (Core::Empty, Ok(e)) => {
                    assert!(e[0] > e[2] || e[1] > e[3]);
                    assert!(chunk.sources().iter().all(|s| !s.core));
                    empty += 1;
                }
                (core, e) => panic!("{core:?} {e:?} {}", what()),
            }
        }
        if kind == 2 {
            assert_eq!(chunks.missed().len(), queries.len() - chunks.len());
        }
        if chunks.len() < 200 {
            let some = boxes.iter().map(|_| Points::some(&mut random, 20));
            add(
                &mut whose,
                agree_on_owners(&chunks, &some.collect::<Vec<_>>()),
            );
        }
        // Points of each source, wherever they are, in all chunks that read it.
        for (source, b) in boxes.iter().enumerate() {
            let points = Points::some(&mut random, 40);
            let mut owners = vec![0; points.x.len()];
            for (chunk, expected) in chunks.iter().zip(&model) {
                let reads = expected.sources.contains(&source);
                for (i, place) in points.places(&chunk, source).into_iter().enumerate() {
                    let at = points.at(i);
                    assert_eq!(
                        place,
                        expected.place(source, at, reach),
                        "{at:?} of {source} in {} {}",
                        chunk.name(),
                        what()
                    );
                    owners[i] += usize::from(reads && place == Place::Core);
                }
            }
            for (i, &owners) in owners.iter().enumerate() {
                let [x, y] = points.at(i);
                let declared = b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3];
                let standing = chunks.standing(source, x, y);
                match kind {
                    // By file and by grid, one owner for each point inside.
                    0 if cutting.noprocess.is_some_and(|n| n[source]) => {
                        assert_eq!((owners, standing), (0, Standing::NotAsked));
                    }
                    0 => assert_eq!((owners, standing), (1, Standing::Owned)),
                    1 => {
                        assert!(owners <= 1, "{x} {y} {}", what());
                        assert_eq!(standing == Standing::Owned, owners == 1);
                        assert_ne!(standing, Standing::NotAsked);
                    }
                    _ => {
                        // A query that made no chunk asks for its points too.
                        let mut shapes = queries.iter().map(chunk::shape_of);
                        let asked = shapes.any(|shape| shape.contains(x, y));
                        let expected = match (owners, asked) {
                            (0, false) => Standing::NotAsked,
                            (0, true) => Standing::Lost,
                            _ => Standing::Owned,
                        };
                        assert_eq!(standing, expected, "{x} {y} {}", what());
                        shared += usize::from(owners > 1);
                    }
                }
                if declared {
                    assert_ne!(standing, Standing::Lost, "{x} {y} of {source} {}", what());
                } else {
                    lost += usize::from(standing == Standing::Lost);
                    owned_outside += usize::from(standing == Standing::Owned);
                }
            }
        }
    }
    // The cases are there.
    for (count, what) in [
        (lost, "lost"),
        (owned_outside, "owned outside their box"),
        (empty, "empty core regions"),
        (discs, "discs"),
        (shared, "points of several queries"),
        (touching, "sources on an edge of the next square"),
    ] {
        assert!(count > 30, "{count} {what}");
    }
    assert!(whose.iter().all(|&count| count > 100), "{whose:?}");
}

/// The pieces of chunks split along an octree, by an estimate from the points
/// themselves: they own what the whole chunk owns, each point once, wherever
/// it is; they keep the buffer; their numbers go from north to south and from
/// west to east; none is above the target but at the depth limit.
#[test]
fn random_splits_own_what_the_whole_did() {
    let mut random = Random::new(4);
    let (mut cut, mut deepest, mut unsplit) = (0, 0, 0);
    let mut whose = [0; 5];
    for round in 0..2400 {
        let mut boxes = some_boxes(&mut random);
        let queries = some_queries(&mut random);
        let by_query = round % 2 == 0;
        if by_query {
            boxes.truncate(1 + round % 4 / 2);
        }
        let cutting = Cutting {
            queries: if by_query { &queries } else { &[] },
            buffer: asked(random.pick(&[0.0, 1.0, 6.0])),
            ..Cutting::default()
        };
        let reach = cutting.buffer.reach();
        let points: Vec<Points> = boxes
            .iter()
            .map(|_| Points::some(&mut random, 120))
            .collect();
        let whole = Chunks::new(sources(&boxes), &cutting).unwrap();
        let mut chunks = whole.clone();
        let split = Split {
            target: u64::from(random.below(5)),
            max_depth: random.pick(&[0, 1, 3, 6]),
        };
        let count = |source: usize, b: &BoundingBox| -> u64 {
            let p = &points[source];
            let inside = |i: &usize| {
                let [x, y] = p.at(*i);
                b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
            };
            (0..p.x.len()).filter(inside).count() as u64
        };
        // Cubes that hold the box with room to spare, exactly, and not at all,
        // as beside a stale header.
        let side = random.pick(&[64.0, 50.0, 13.7]);
        let root = bounds([-20.0, -20.0, -20.0 + side, -20.0 + side]);
        chunks
            .split::<PlanError>(&split, |s| (s != 3).then_some(root), |s, b| Ok(count(s, b)))
            .unwrap();
        let mut at = 0;
        for chunk in whole.iter() {
            let mut pieces = Vec::new();
            while let Some(piece) = chunks.get(at)
                && piece.index() == chunk.index()
            {
                assert_eq!(piece.place(), at);
                pieces.push(piece);
                at += 1;
            }
            if let [only] = &pieces[..] {
                assert!(only.piece().is_none());
                assert_eq!(only.name(), chunk.name());
                unsplit += 1;
            } else {
                assert!(matches!(chunk.query(), None | Some(Query::Rectangle(_))));
                cut += 1;
                let source = chunk.sources().iter().find(|s| s.core).unwrap().index;
                let mut before: Option<[f64; 2]> = None;
                let mut area = 0.0;
                for (number, piece) in pieces.iter().enumerate() {
                    assert_eq!(piece.name(), format!("{}_{number}", chunk.name()));
                    assert_eq!(piece.query(), chunk.query());
                    let of = piece.piece().unwrap();
                    assert_eq!(of.number, number);
                    assert_eq!(Core::Rectangle(of.whole), chunk.core());
                    let core = piece.core().bounds().unwrap();
                    let corner = [-core.ymax(), core.xmin()];
                    assert!(before.is_none_or(|b| b < corner), "{before:?} {corner:?}");
                    before = Some(corner);
                    area += piece.core().area();
                    // The sources it owns points of, by the rule of a point: in
                    // the query, and half-open on the edges inside the whole.
                    let (own, all) = (edges(&core), edges(&of.whole));
                    for s in piece.sources() {
                        let mut places = places_of(boxes[s.index], &[own, all]).into_iter();
                        let owns = places.any(|[x, y]| {
                            let held = match piece.query() {
                                Some(q) => chunk::shape_of(&q).contains(x, y),
                                None => s.index == source,
                            };
                            held && (x >= own[0] || own[0] == all[0])
                                && (x < own[2] || own[2] == all[2])
                                && (y > own[1] || own[1] == all[1])
                                && (y <= own[3] || own[3] == all[3])
                        });
                        assert_eq!(s.core, owns, "{s:?} of {}", piece.name());
                    }
                    // By file, it reads no neighbour that it does not reach.
                    if !by_query {
                        let near = grown(edges(&core), reach);
                        for s in piece.sources().iter().filter(|s| !s.core) {
                            assert!(touch(near, boxes[s.index]));
                        }
                    }
                    // What lies outside the octree is in no cell of it, and in
                    // no deeper one.
                    let inside = edges(&of.whole);
                    let inside = (0..2).all(|i| inside[i] >= -20.0 && inside[i + 2] <= side - 20.0);
                    if inside && count(source, &core) > split.target {
                        let narrow = (core.xmax() - core.xmin()).min(core.ymax() - core.ymin());
                        assert!(narrow <= side / f64::from(split.max_depth).exp2() + 1e-9);
                        deepest += 1;
                    }
                }
                assert!((area - chunk.core().area()).abs() < 1e-6);
            }
            for s in chunk.sources() {
                let points = &points[s.index];
                let of_whole = points.places(&chunk, s.index);
                let mut owners = vec![0; of_whole.len()];
                let mut kept = vec![0; of_whole.len()];
                for piece in &pieces {
                    let core = edges(&piece.core().bounds().unwrap_or(whole.bounds()));
                    let reads = piece.sources().iter().any(|r| r.index == s.index);
                    for (i, place) in points.places(piece, s.index).into_iter().enumerate() {
                        let [x, y] = points.at(i);
                        owners[i] += usize::from(reads && place == Place::Core);
                        kept[i] += usize::from(reads && place != Place::Dropped);
                        if pieces.len() > 1 && place != Place::Core {
                            let near = touch(grown(core, reach), [x, y, x, y]);
                            assert_eq!(place == Place::Buffer, near);
                        }
                        // A piece that does not list a neighbour needs none of
                        // the points in its declared box.
                        if !reads && touch(boxes[s.index], [x, y, x, y]) {
                            assert_eq!(place, Place::Dropped);
                        }
                    }
                }
                for (i, place) in of_whole.iter().enumerate() {
                    assert_eq!(owners[i], usize::from(*place == Place::Core));
                    let declared = {
                        let [x, y] = points.at(i);
                        touch(boxes[s.index], [x, y, x, y])
                    };
                    assert!(*place == Place::Dropped || kept[i] > 0 || !declared);
                }
            }
        }
        assert_eq!(at, chunks.len());
        // The buffer reaches past the next piece, and the one after it.
        if round % 4 < 2 && chunks.len() < 60 {
            add(&mut whose, agree_on_owners(&chunks, &points));
        }
        // What a seed is drawn from tells every two chunks apart (EN-41).
        let ids = chunks
            .iter()
            .map(|c| (c.index(), c.piece().map_or(0, |p| p.number)));
        assert_eq!(ids.collect::<HashSet<_>>().len(), chunks.len());
        // Split twice, nothing changes.
        let names = |c: &Chunks| c.iter().map(|c| c.name().to_owned()).collect::<Vec<_>>();
        let mut again = chunks.clone();
        again
            .split::<PlanError>(&split, |s| (s != 3).then_some(root), |s, b| Ok(count(s, b)))
            .unwrap();
        assert_eq!(names(&again), names(&chunks));
    }
    assert!(
        cut > 300 && deepest > 50 && unsplit > 300,
        "{cut} {deepest} {unsplit}"
    );
    assert!(whose.iter().all(|&count| count > 100), "{whose:?}");
}

/// D452: the pieces of a file that is run alone are those of a run over that file, with a
/// buffer of its points and of no other file; one that is not cut has none.
#[test]
fn the_pieces_of_a_file_alone_are_those_of_a_run_over_it() {
    let boxes = [
        [0.0, 0.0, 30.0, 20.0],
        [25.0, 5.0, 60.0, 33.0],
        [60.0, 5.0, 61.0, 6.0],
    ];
    let split = Split {
        target: 1,
        max_depth: 3,
    };
    let root = bounds([-1.0, -1.0, 63.0, 63.0]);
    let count = |b: &BoundingBox| Ok(u64::from(b.xmax() - b.xmin() > 5.0) * 2);
    let cut = |of: Chunks| {
        let mut chunks = of;
        let result = chunks.split::<PlanError>(&split, |_| Some(root), |_, b| count(b));
        result.unwrap();
        chunks
    };
    // Wider than a piece, so that the points of others than the next ones are in it.
    let buffer = asked(11.0);
    let of_run = Chunks::new(sources(&boxes), &Cutting::default()).unwrap();
    let all = cut(of_run.with_buffer_of_pieces(buffer));
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 2];
    let places = |chunk: &Chunk, source: usize| {
        let steps = || (-2..64).map(|at| at * 100);
        let points = steps().flat_map(|x| steps().map(move |y| (x, y)));
        let (x, y): (Vec<i32>, Vec<i32>) = points.unzip();
        let mut places = Vec::new();
        chunk.test(source, scaling).places(&x, &y, &mut places);
        places
    };
    let mut at = 0;
    for (source, b) in boxes.iter().enumerate() {
        let cutting = Cutting {
            buffer,
            ..Cutting::default()
        };
        let alone = cut(Chunks::new(sources(&[*b]), &cutting).unwrap());
        assert_eq!(alone.len() > 1, source < 2);
        for other in alone.iter() {
            let chunk = all.get(at).unwrap();
            at += 1;
            assert_eq!(chunk.index(), source);
            assert_eq!((chunk.core(), chunk.piece()), (other.core(), other.piece()));
            let own = [ChunkSource {
                index: source,
                core: true,
            }];
            assert_eq!(chunk.sources(), own);
            assert_eq!(edges(&all.bounds_of(&chunk)), *b);
            let width = all.buffer_of(&chunk).width();
            if source == 2 {
                assert_eq!(width, 0.0);
                continue;
            }
            assert_eq!(width, 11.0);
            assert_eq!(chunk.kept(), other.kept());
            assert_eq!(chunk.region(source), other.region(0));
            let found = places(&chunk, source);
            assert!(found.contains(&Place::Buffer));
            assert!(found == places(&other, 0));
            // Whose each point of the buffer is, which counts for triangles.
            let owners = Owners::new(&all, &chunk, |_| true);
            let of_other = Owners::new(&alone, &other, |_| true);
            for (at, _) in found
                .iter()
                .enumerate()
                .filter(|(_, p)| **p == Place::Buffer)
            {
                let [x, y] = [at / 66, at % 66].map(|at| at as f64 - 2.0);
                let whose = owners.whose(source, x, y);
                assert_eq!(whose, of_other.whose(0, x, y), "{x} {y}");
            }
        }
    }
    assert_eq!(at, all.len());
}

/// EN-12: the order of the cells and their names, those of a file whose box
/// does not fill its octree.
#[test]
fn cells_are_numbered_from_the_north_west() {
    let mut chunks = Chunks::new(
        sources(&[[10.0, 10.0, 100.0, 60.0], [200.0, 0.0, 210.0, 10.0]]),
        &Cutting::default(),
    )
    .unwrap();
    let split = Split {
        target: 100,
        max_depth: 2,
    };
    let root = bounds([0.0, 0.0, 128.0, 128.0]);
    // The eastern cell holds the target and no more; the line y = 64 passes above the box.
    let estimate = |_, b: &BoundingBox| Ok(if b.xmin() >= 64.0 { 100 } else { 500 });
    chunks
        .split::<PlanError>(&split, |s| (s == 0).then_some(root), estimate)
        .unwrap();
    let found: Vec<_> = chunks
        .iter()
        .map(|c| {
            (
                c.name().to_owned(),
                c.index(),
                edges(&c.core().bounds().unwrap()),
            )
        })
        .collect();
    let expected = [
        ("s0_0", 0, [10.0, 32.0, 32.0, 60.0]),
        ("s0_1", 0, [32.0, 32.0, 64.0, 60.0]),
        ("s0_2", 0, [64.0, 10.0, 100.0, 60.0]),
        ("s0_3", 0, [10.0, 10.0, 32.0, 32.0]),
        ("s0_4", 0, [32.0, 10.0, 64.0, 32.0]),
        ("s1", 1, [200.0, 0.0, 210.0, 10.0]),
    ];
    assert_eq!(found, expected.map(|(n, i, e)| (n.to_owned(), i, e)));
}

/// What is split and what is not, and an estimate that fails.
#[test]
fn only_files_and_rectangles_of_one_octree_are_split() {
    let boxes = [[0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 20.0, 10.0]];
    let root = bounds([0.0, 0.0, 32.0, 32.0]);
    let split = Split {
        target: 1,
        max_depth: 3,
    };
    let rectangle = |e| Query::Rectangle(bounds(e));
    let queries = [
        Query::Circle {
            x: 5.0,
            y: 5.0,
            radius: 30.0,
        },
        rectangle([1.0, 1.0, 9.0, 9.0]),
        // Of two sources.
        rectangle([1.0, 1.0, 12.0, 9.0]),
    ];
    let cut = |cutting: &Cutting<'_>| {
        let mut chunks = Chunks::new(sources(&boxes), cutting).unwrap();
        let result = chunks.split::<PlanError>(&split, |s| (s == 0).then_some(root), |_, _| Ok(2));
        result.unwrap();
        chunks.iter().map(|c| c.index()).collect::<Vec<_>>()
    };
    let by_query = cut(&Cutting {
        queries: &queries,
        ..Cutting::default()
    });
    assert_eq!(by_query.iter().filter(|&&i| i == 0).count(), 1);
    assert!(by_query.iter().filter(|&&i| i == 1).count() > 1);
    assert_eq!(by_query.iter().filter(|&&i| i == 2).count(), 1);
    let by_file = cut(&Cutting::default());
    assert!(by_file.iter().filter(|&&i| i == 0).count() > 1);
    assert_eq!(by_file.iter().filter(|&&i| i == 1).count(), 1);
    let by_grid = cut(&Cutting {
        chunk: 20.0,
        ..Cutting::default()
    });
    let whole = Chunks::new(
        sources(&boxes),
        &Cutting {
            chunk: 20.0,
            ..Cutting::default()
        },
    );
    assert_eq!(by_grid.len(), whole.unwrap().len());

    let mut chunks = Chunks::new(sources(&boxes), &Cutting::default()).unwrap();
    let failed = chunks.split(&split, |_| Some(root), |_, _| Err(PlanError::NoSource));
    assert_eq!(failed, Err(PlanError::NoSource));
    assert_eq!(chunks.len(), 2);
}

/// EN-15: a point exactly at the end of the need of a stage, which `f64` puts
/// beyond it at a resolution of 0.2.
#[test]
fn the_tolerance_keeps_a_point_at_the_end_of_the_need() {
    let boxes = [[0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 20.0, 10.0]];
    let scaling = [Scaling::new(0.01, 0.0).unwrap(); 2];
    let place = |buffer: Buffer| {
        let cutting = Cutting {
            buffer,
            ..Cutting::default()
        };
        let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
        // 10.2, one cell of 0.2 beyond the west file.
        let mut places = Vec::new();
        let test = chunks.get(0).unwrap().test(1, scaling);
        test.places(&[1020], &[500], &mut places);
        places[0]
    };
    // The case is there: the point is beyond the need in `f64`.
    assert!(scaling[0].coordinate(1020) > 10.0 + 0.2);
    let need = |distance| Need {
        distance,
        cell: 0.2,
    };
    assert_eq!(place(asked(0.2)), Place::Dropped);
    let buffer = Buffer::new(0.0, [need(0.2)]).unwrap();
    assert_eq!(place(buffer), Place::Buffer);

    // It makes no chunk of a query that only it brings to a source.
    let need = Need {
        distance: 1.0,
        cell: 1000.0,
    };
    let buffer = Buffer::new(0.0, [need]).unwrap();
    assert!(buffer.reach() > 1.001);
    for (west, count) in [(21.0, 1), (21.001, 0)] {
        let query = [Query::Rectangle(bounds([west, 0.0, 25.0, 5.0]))];
        let cutting = Cutting {
            queries: &query,
            buffer,
            ..Cutting::default()
        };
        let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
        assert_eq!((chunks.len(), chunks.missed().len()), (count, 1 - count));
        let owned = chunks.standing(1, 22.0, 1.0) == Standing::Owned;
        assert_eq!(owned, count == 1);
    }
}

/// The sources of a chunk are those that its core region touches when grown by
/// the reach of the buffer, its tolerance included (EN-15).
#[test]
fn the_tolerance_counts_in_the_sources_of_a_chunk() {
    let need = Need {
        distance: 1.0,
        cell: 1000.0,
    };
    let buffer = Buffer::new(0.0, [need]).unwrap();
    let rectangle = Query::Rectangle(bounds([0.5, 0.5, 10.0, 9.5]));
    let disc = Query::Circle {
        x: 5.0,
        y: 5.0,
        radius: 5.0,
    };
    let cuts: [(f64, &[Query]); 4] = [(0.0, &[]), (10.0, &[]), (0.0, &[rectangle]), (0.0, &[disc])];
    // The core regions end at 10, or at 9.5 with the file.
    for (at, (chunk, queries)) in cuts.into_iter().enumerate() {
        let edge = if at == 0 { 9.5 } else { 10.0 };
        for (beyond, count) in [(1.001, 2), (1.003, 1)] {
            let west = edge + beyond;
            let boxes = [[0.5, 0.5, 9.5, 9.5], [west, 0.5, 19.0, 9.5]];
            let cutting = Cutting {
                chunk,
                queries,
                buffer,
                noprocess: None,
            };
            let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
            let sources = chunks.get(0).unwrap().sources().len();
            assert_eq!(sources, count, "{at} {beyond}");
        }
    }
}

/// DM-18: a file that ends within 10⁻⁸ of the centre gives the name, before an
/// earlier one that does not come near it.
#[test]
fn a_file_beside_the_centre_names_the_chunk() {
    let query = [Query::Rectangle(bounds([0.0, 0.0, 10.0, 10.0]))];
    for (short, name) in [(5e-9, "s1_0"), (2e-8, "s0_0")] {
        let boxes = [[0.0, 0.0, 1.0, 1.0], [2.0, 0.0, 5.0 - short, 10.0]];
        let cutting = Cutting {
            queries: &query,
            ..Cutting::default()
        };
        let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
        assert_eq!(chunks.get(0).unwrap().name(), name);
    }
}

/// A source in the corner of the square around a disc is read, and is none that
/// the chunk owns points of; one that the disc touches is.
#[test]
fn a_disc_owns_no_points_in_the_corners_of_its_square() {
    let query = [Query::Circle {
        x: 0.0,
        y: 0.0,
        radius: 10.0,
    }];
    let boxes = [
        [9.0, 9.0, 20.0, 20.0],
        [6.0, 8.0, 20.0, 20.0],
        [-5.0, -5.0, 5.0, 5.0],
    ];
    let cutting = Cutting {
        queries: &query,
        ..Cutting::default()
    };
    let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
    let core: Vec<bool> = chunks
        .get(0)
        .unwrap()
        .sources()
        .iter()
        .map(|s| s.core)
        .collect();
    assert_eq!(core, [false, true, true]);
}

/// Points that the test of a disc accepts and that lie outside the square
/// around it as `f64` computes it: their source is read, even when it ends at
/// the point, the region holds them, and no two answers differ. The case of the
/// review first, then random ones like it, on each side.
#[test]
fn a_point_on_the_rim_of_a_disc_is_read_and_owned() {
    let mut random = Random::new(6);
    let mut outside = 0;
    for round in 0..12_000 {
        let steps = random.pick(&[10.0, 100.0]);
        let mut number = |most: u32| f64::from(random.below(most));
        let (x, y, radius) = match round {
            0 => (6.3, -74.7, 20.0),
            _ => (
                number(2000) / 10.0 - 100.0,
                number(2000) / 10.0 - 100.0,
                (1.0 + number(300)) / 10.0,
            ),
        };
        let steps = if round == 0 { 10.0 } else { steps };
        let scaling = [Scaling::new(1.0 / steps, 0.0).unwrap(); 2];
        let side = if round == 0 {
            0
        } else {
            random.below(4) as usize
        };
        let (dx, dy) = [(-radius, 0.0), (0.0, -radius), (radius, 0.0), (0.0, radius)][side];
        let stored = [x + dx, y + dy].map(|v| (v * steps).round() as i32);
        let at = [0, 1].map(|axis| scaling[axis].coordinate(stored[axis]));
        // The declared box ends at the point, on the side of the disc.
        let mut b = [at[0] - 9.0, at[1] - 9.0, at[0] + 9.0, at[1] + 9.0];
        b[(side + 2) % 4] = at[side % 2];
        // Another file within the disc, or none: the query then meets a source
        // only at the point.
        let inner = [x, y, x + radius / 4.0, y + radius / 4.0];
        let boxes = match round % 3 {
            0 => vec![b, inner],
            1 => vec![b],
            // The disc covers the catalog, and the point is a stray.
            _ => vec![inner],
        };
        let query = [Query::Circle { x, y, radius }];
        let holds = chunk::shape_of(&query[0]).contains(at[0], at[1]);
        if !holds {
            continue;
        }
        let square = [x - radius, y - radius, x + radius, y + radius];
        outside += u32::from(!touch(square, b));
        let cutting = Cutting {
            queries: &query,
            buffer: asked(random.pick(&[0.0, 0.0, 0.3])),
            ..Cutting::default()
        };
        let chunks = Chunks::new(sources(&boxes), &cutting).unwrap();
        let what = format!("{query:?} {at:?} {side}");
        assert_eq!(chunks.standing(0, at[0], at[1]), Standing::Owned, "{what}");
        let chunk = chunks.get(0).expect(&what);
        assert!(chunk.name().starts_with('s'), "{what}");
        assert!(
            chunk.sources().iter().any(|s| s.index == 0 && s.core),
            "{what}"
        );
        let mut places = Vec::new();
        let test = chunk.test(0, scaling);
        test.places(&[stored[0]], &[stored[1]], &mut places);
        assert_eq!(places, [Place::Core], "{what}");
        let region = chunk.region(0).unwrap();
        assert!(region.contains(at[0], at[1]), "{what} {region:?}");
        let box_to_read = box_to_read(&region).unwrap();
        assert!(touch(edges(&box_to_read), [at[0], at[1], at[0], at[1]]));
    }
    assert!(outside > 50, "{outside}");
}

/// The box for the names of outputs and for `outside_bbox`: that of the core
/// region, and the query's own when the core region is empty.
/// D403: a point goes to the first query that owns it, among those that made a chunk,
/// whether few or many of them meet that of the chunk.
#[test]
fn a_query_knows_the_earlier_ones_that_it_meets() {
    let of = |queries: &[Query], buffer: f64| {
        let cutting = Cutting {
            queries,
            buffer: asked(buffer),
            ..Cutting::default()
        };
        Chunks::new(sources(&[[0.0, 0.0, 10.0, 10.0]]), &cutting).unwrap()
    };
    let rectangle = |b: Edges| Query::Rectangle(bounds(b));
    // The first is beside the box of the source. The last meets the second in a line.
    let queries = [
        rectangle([11.0, 0.0, 14.0, 10.0]),
        rectangle([0.0, 0.0, 2.0, 10.0]),
        rectangle([5.0, 0.0, 14.0, 10.0]),
        rectangle([2.0, 0.0, 4.0, 10.0]),
    ];
    let chunks = of(&queries, 0.0);
    let earlier: Vec<Earlier> = chunks
        .iter()
        .map(|chunk| chunks.earlier(&chunk, |_| true))
        .collect();
    let empty: Vec<bool> = earlier.iter().map(Earlier::is_empty).collect();
    assert_eq!(empty, [true, true, false]);
    assert!(earlier[2].own(2.0, 5.0) && !earlier[2].own(2.01, 5.0));
    // The second, whose chunk is the first, is stopped.
    let third = chunks.iter().find(|chunk| chunk.index() == 3).unwrap();
    assert!(chunks.earlier(&third, |place| place != 0).is_empty());
    // With a buffer the first reads too, and owns what the header does not tell of.
    let chunks = of(&queries, 2.0);
    let third = chunks.iter().find(|chunk| chunk.index() == 2).unwrap();
    assert!(chunks.earlier(&third, |_| true).own(12.0, 5.0));
    // Many: a circle in each square, and one query over all.
    let circle = |i: u32| Query::Circle {
        x: f64::from(i % 5) * 2.0 + 1.0,
        y: f64::from(i / 5) * 2.0 + 1.0,
        radius: 1.0,
    };
    let mut queries: Vec<Query> = (0..25).map(circle).collect();
    queries.push(rectangle([0.0, 0.0, 10.0, 10.0]));
    queries.push(circle(0));
    let chunks = of(&queries, 0.0);
    let chunk = chunks.iter().find(|chunk| chunk.index() == 25).unwrap();
    let earlier = chunks.earlier(&chunk, |_| true);
    for at in 0..1600 {
        let [x, y] = [at % 40, at / 40].map(|v| f64::from(v) * 0.25);
        let holds = |i| {
            let [a, b] = [f64::from(i % 5), f64::from(i / 5)].map(|v| v * 2.0 + 1.0);
            (x - a).powi(2) + (y - b).powi(2) <= 1.0
        };
        assert_eq!(earlier.own(x, y), (0..25).any(holds), "{x} {y}");
    }
}

#[test]
fn the_frame_of_an_empty_core_is_the_box_of_the_query() {
    let queries = [
        Query::Circle {
            x: 13.0,
            y: 5.0,
            radius: 2.0,
        },
        Query::Rectangle(bounds([11.0, -5.0, 14.0, 5.0])),
        Query::Rectangle(bounds([5.0, 5.0, 14.0, 25.0])),
    ];
    let cutting = Cutting {
        queries: &queries,
        buffer: asked(2.0),
        ..Cutting::default()
    };
    let chunks = Chunks::new(sources(&[[0.0, 0.0, 10.0, 10.0]]), &cutting).unwrap();
    let found: Vec<_> = chunks
        .iter()
        .map(|c| (c.core() == Core::Empty, edges(&c.frame())))
        .collect();
    let expected = [
        (true, [11.0, 3.0, 15.0, 7.0]),
        (true, [11.0, -5.0, 14.0, 5.0]),
        (false, [5.0, 5.0, 10.0, 10.0]),
    ];
    assert_eq!(found, expected);
}

#[test]
fn stems_are_those_of_lasr() {
    for (text, expected) in [
        ("/data/tile.las", "tile"),
        ("tile.copc.laz", "tile"),
        ("tile.v2.laz", "tile.v2"),
        (".copc.laz", ".copc"),
        ("/data/set/ept.json", "ept"),
        ("https://host/a/tile.copc.laz?sig=a/b.c", "tile"),
        ("https://host/ept.json", "ept"),
        ("https://host/a%20b.laz", "a%20b"),
        ("s3://bucket/key/of/tile.laz", "tile"),
    ] {
        let location = Location::parse(text).unwrap();
        assert_eq!(stem(&location), expected, "{text}");
    }
}

#[test]
fn errors_say_what_is_wrong() {
    let one = [[0.0, 0.0, 10.0, 10.0]];
    let query = [Query::Rectangle(bounds([0.0, 0.0, 1.0, 1.0]))];
    let error = |boxes: &[Edges], cutting: Cutting<'_>| {
        let result = Chunks::new(sources(boxes), &cutting);
        result.unwrap_err().to_string()
    };
    assert_eq!(error(&[], Cutting::default()), "the catalog has no source");
    let noprocess = Cutting {
        noprocess: Some(&[]),
        ..Cutting::default()
    };
    assert_eq!(
        error(&one, noprocess),
        "`noprocess` must have one value for each source of the catalog: it has 0, and there \
         are 1 sources"
    );
    let both = Cutting {
        chunk: 1.0,
        queries: &query,
        ..Cutting::default()
    };
    assert!(error(&one, both).starts_with("`chunk` cannot be combined with"));
    for chunk in [-1.0, f64::NAN, f64::INFINITY] {
        let cutting = Cutting {
            chunk,
            ..Cutting::default()
        };
        assert!(error(&one, cutting).starts_with("`chunk` makes no chunks: "));
    }
    for (x, radius) in [(f64::NAN, 1.0), (0.0, 0.0), (0.0, f64::INFINITY)] {
        let queries = [query[0], Query::Circle { x, y: 0.0, radius }];
        let cutting = Cutting {
            queries: &queries,
            ..Cutting::default()
        };
        assert!(error(&one, cutting).starts_with("query 2 of the reader is no circle"));
    }
    let far = [Query::Circle {
        x: 50.0,
        y: 5.0,
        radius: 2.0,
    }];
    let cutting = Cutting {
        queries: &far,
        ..Cutting::default()
    };
    let chunks = Chunks::new(sources(&one), &cutting).unwrap();
    assert!(chunks.is_empty());
    assert_eq!(
        chunks.missed()[0].to_string(),
        "query 1 of the reader, the circle of radius 2 around (50, 5), meets no source: it \
         makes no chunk"
    );
}

/// Numbers made to cost (EN-42): each ends in an error or in chunks, within a
/// bound of time that a loop over the squares, or over each pair of query and
/// source, would pass by far.
#[test]
fn hostile_numbers_end_soon() {
    // Steps are counted and not time, which would let slow code pass.
    let steps = || TESTED.with(std::cell::Cell::get);
    let at_most = |before: u64, most: u64, what: &str| {
        let took = steps() - before;
        assert!(took <= most, "{what}: {took} boxes tested");
    };
    let mut begin = steps();
    let huge = [f64::MIN, f64::MIN, f64::MAX, f64::MAX];
    let grid = |boxes: &[Edges], chunk: f64| {
        let cutting = Cutting {
            chunk,
            ..Cutting::default()
        };
        Chunks::new(sources(boxes), &cutting)
    };
    let refused = |boxes: &[Edges], chunk| grid(boxes, chunk).unwrap_err();
    assert!(matches!(
        refused(&[[0.0, 0.0, 1e4, 1e4]], 1e-9),
        PlanError::Grid(_)
    ));
    assert!(matches!(refused(&[huge], 1.0), PlanError::Grid(_)));
    assert!(matches!(refused(&[huge], f64::MAX), PlanError::Grid(_)));
    // Lattices of 10¹⁹ squares, which the numbers of rows and columns allow.
    let wide = [0.0, 0.0, 4e9, 4e9];
    assert_eq!(refused(&[wide], 1.0), PlanError::TooMany);
    at_most(begin, 4 * MAX_CHUNKS as u64, "squares");
    // Two sources far apart, which few of the squares touch.
    begin = steps();
    let apart = [
        [0.5, 0.5, 0.6, 0.6],
        [4e9 - 0.5, 4e9 - 0.5, 4e9 - 0.4, 4e9 - 0.4],
    ];
    let chunks = grid(&apart, 1.0).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks.standing(0, 2e9, 2e9), Standing::Lost);
    at_most(begin, 2000, "few squares");
    // Coordinates so large that lines fall on each other.
    for (low, size) in [(1e17, 10.0), (-1e300, 1e285), (1e15, 0.3)] {
        let high = low + 50.0 * size;
        if let Ok(chunks) = grid(&[[low, low, high, high]], size) {
            for v in [
                low,
                high,
                low.next_up(),
                high.next_down(),
                low / 2.0 + high / 2.0,
            ] {
                assert_eq!(chunks.standing(0, v, v), Standing::Owned);
            }
        }
    }
    // 100,000 queries over ten thousand sources that all overlap, half of
    // which meet none.
    let many: Vec<Edges> = (0..10_000)
        .map(|i| [0.0, 0.0, 1000.0, 1000.0 + f64::from(i)])
        .collect();
    let mut random = Random::new(5);
    let queries: Vec<Query> = (0..100_000)
        .map(|i| Query::Circle {
            x: f64::from(random.below(1000)) + if i % 2 == 0 { 0.0 } else { 1e6 },
            y: f64::from(random.below(1000)),
            radius: 1.0,
        })
        .collect();
    let cutting = Cutting {
        queries: &queries,
        ..Cutting::default()
    };
    begin = steps();
    let chunks = Chunks::new(sources(&many), &cutting).unwrap();
    assert_eq!((chunks.len(), chunks.missed().len()), (50_000, 50_000));
    at_most(begin, 20 * 100_000, "queries");
    assert_eq!(chunks.get(49_999).unwrap().sources().len(), 10_000);
    begin = steps();
    for _ in 0..100 {
        chunks.standing(0, 5.0, 5.0);
    }
    at_most(begin, 100 * 200, "standing");
    // Rectangles that each own points of all those sources: whether one may be
    // split is known at the second (EN-12).
    let queries = vec![Query::Rectangle(bounds([0.0, 0.0, 900.0, 900.0])); 5000];
    let cutting = Cutting {
        queries: &queries,
        ..Cutting::default()
    };
    let mut chunks = Chunks::new(sources(&many), &cutting).unwrap();
    begin = steps();
    let asked_for = |_| -> Option<BoundingBox> { panic!("no single source") };
    let split = Split::default();
    let result: Result<(), PlanError> = chunks.split(&split, asked_for, |_, _| Ok(u64::MAX));
    assert_eq!((result, chunks.len()), (Ok(()), 5000));
    at_most(begin, 5000 * 50, "split");
    // A query and a buffer beyond every number.
    let all = [Query::Circle {
        x: 0.0,
        y: 0.0,
        radius: f64::MAX,
    }];
    let cutting = Cutting {
        queries: &all,
        buffer: asked(f64::MAX),
        ..Cutting::default()
    };
    let chunks = Chunks::new(sources(&[[0.0, 0.0, 1.0, 1.0]]), &cutting).unwrap();
    let chunk = chunks.get(0).unwrap();
    assert!(matches!(chunk.core(), Core::Rectangle(_)));
    assert!(matches!(chunk.region(0), Some(Region::Rectangle(b)) if b.xmax() == f64::MAX));
    // An estimate that is always above the target, and an octree that is a
    // point or beyond every number.
    let mut chunks = grid(&[[0.0, 0.0, 1.0, 1.0]], 0.0).unwrap();
    for (root, depth, fails) in [
        ([0.0, 0.0, 1.0, 1.0], u32::MAX, true),
        ([0.5, 0.5, 0.5, 0.5], u32::MAX, true),
        (huge, u32::MAX, false),
    ] {
        let split = Split {
            target: 0,
            max_depth: depth,
        };
        let result = chunks.split(&split, |_| Some(bounds(root)), |_, _| Ok(u64::MAX));
        assert_eq!(result == Err(PlanError::TooMany), fails, "{root:?}");
        assert_eq!(chunks.len(), 1);
    }
}

/// Runs clipped to an area, in chunks by its boxes, by squares and by pieces: a point of
/// the area has one owner, however the boxes touch, and each chunk keeps what lies in its
/// region and no farther than the buffer from the area.
#[test]
fn random_areas_follow_the_rules_written_out() {
    let mut random = Random::new(7);
    let mut seen = [0; 6];
    for _ in 0..500 {
        let mut boxes = some_boxes(&mut random);
        if random.below(4) == 0 {
            boxes.push([-20.0, -20.0, 60.0, 60.0]);
        }
        // Corners on whole numbers, as most points are, so that many lie on the sides.
        let polygons: Vec<String> = (0..1 + random.below(4))
            .map(|_| {
                let mut at = || (random.below(60) as i32 - 20, random.below(60) as i32 - 20);
                let (a, b, c) = (at(), at(), at());
                format!(
                    "(({} {},{} {},{} {},{} {}))",
                    a.0, a.1, b.0, b.1, c.0, c.1, a.0, a.1
                )
            })
            .collect();
        let wkt = format!("MULTIPOLYGON ({})", polygons.join(","));
        // Three places in a line are a polygon too, of which nothing is inside.
        let Ok(area) = Area::from_wkt(&wkt) else {
            continue;
        };
        let area = Arc::new(area);
        let mut queries: Vec<Query> = (area.boxes().iter().copied())
            .map(Query::Rectangle)
            .collect();
        let is_whole = random.below(3) > 0;
        if !is_whole {
            // Those of the user, which overlap.
            queries = some_queries(&mut random);
            queries.retain(|query| matches!(query, Query::Rectangle(_)));
        }
        if queries.is_empty() {
            continue;
        }
        let cutting = Cutting {
            chunk: random.pick(&[0.0, 0.0, 5.0, 7.3, 100.0]),
            queries: &queries,
            buffer: Buffer::new(random.pick(&[0.0, 1.0, 4.5]), []).unwrap(),
            ..Cutting::default()
        };
        let what = || format!("{boxes:?} {wkt} {cutting:?}");
        let Ok(mut chunks) = Chunks::within(sources(&boxes), &cutting, Some(&area)) else {
            panic!("{}", what());
        };
        let whole = chunks.len();
        if random.below(2) == 0 {
            let split = Split {
                target: 1,
                max_depth: 4,
            };
            let root = |_: usize| Some(bounds([-32.0, -32.0, 96.0, 96.0]));
            let many = |_: usize, _: &BoundingBox| Ok::<_, PlanError>(9);
            chunks.split(&split, root, many).unwrap();
        }
        seen[4] += usize::from(chunks.len() > whole);
        let reach = cutting.buffer.reach();
        for (source, b) in boxes.iter().enumerate() {
            let points = Points::some(&mut random, 40);
            let mut owners = vec![0; points.x.len()];
            for chunk in chunks.iter() {
                if !chunk.sources().iter().any(|s| s.index == source) {
                    continue;
                }
                for (i, place) in points.places(&chunk, source).into_iter().enumerate() {
                    let [x, y] = points.at(i);
                    let is_near = area.is_near(x, y, reach);
                    let read = chunk.region(source).is_none_or(|r| r.contains(x, y));
                    if place == Place::Dropped {
                        // A piece is cut from the plane and not from the region.
                        let kept = chunk.kept().is_some_and(|kept| kept.contains(x, y));
                        assert!(!(is_near && kept), "{x} {y} {}", what());
                        continue;
                    }
                    assert!(is_near && read, "{x} {y} {}", what());
                    assert!(chunk.may_have([x, y, x, y]), "{x} {y} {}", what());
                    seen[usize::from(place == Place::Core)] += 1;
                    owners[i] += usize::from(place == Place::Core);
                }
            }
            for (i, &owners) in owners.iter().enumerate() {
                let [x, y] = points.at(i);
                let shapes = queries.iter().map(chunk::shape_of);
                let of = shapes.filter(|shape| shape.contains(x, y)).count();
                let asked = of > 0 && area.contains(x, y);
                let standing = chunks.standing(source, x, y);
                assert!(
                    owners <= usize::from(asked),
                    "{owners} of {x} {y} {}",
                    what()
                );
                assert_eq!(
                    standing == Standing::Owned,
                    owners == 1,
                    "{x} {y} {}",
                    what()
                );
                assert_eq!(standing == Standing::NotAsked, !asked, "{x} {y} {}", what());
                let declared = b[0] <= x && x <= b[2] && b[1] <= y && y <= b[3];
                assert!(
                    !(declared && standing == Standing::Lost),
                    "{x} {y} {}",
                    what()
                );
                seen[2] += usize::from(asked && of > 1);
                seen[3] += usize::from(of > 0 && !asked);
            }
        }
        // What the chunks have of the area adds up to it, where the catalog holds it. Where
        // polygons overlap nothing is inside.
        let is_inside = boxes.iter().any(|b| {
            let of = edges(&area.bounds());
            b[0] <= of[0] && b[1] <= of[1] && of[2] <= b[2] && of[3] <= b[3]
        });
        if is_inside && is_whole && polygons.len() == 1 {
            let sum: f64 = chunks.iter().map(|chunk| chunk.area()).sum();
            let all = area.within([-1e3, -1e3, 1e3, 1e3]);
            assert!((sum - all).abs() < 1e-6, "{sum} of {all} {}", what());
            seen[5] += 1;
        }
    }
    assert!(seen.iter().all(|&count| count > 10), "{seen:?}");
}
