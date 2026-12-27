//! Every point has one owner (VF-4), whatever the kind of the sources, their
//! scales and the way the run is cut. Each chunk reads the units of the region
//! that it asks for, and nothing else.

use std::collections::BTreeMap;
use std::rc::Rc;

use lasrust_core::{BoundingBox, PointCloud};
use lasrust_engine::pipeline::Query;
use lasrust_engine::plan::{Buffer, Chunks, Cutting, Place, PlanError, Source, Split, Standing};

use super::bytes;
use super::golden;
use super::made::{Cube, KINDS, Kind, Made, las, places};

/// What tells the points of a source apart: X, Y and Z as stored, and the GPS
/// time.
type Point = ([i32; 3], u64);

fn points(cloud: &PointCloud) -> Vec<Point> {
    let times = golden::attribute_floats(cloud, "gpstime").unwrap();
    let xyz = cloud.x().iter().zip(cloud.y()).zip(cloud.z());
    xyz.zip(times)
        .map(|(((&x, &y), &z), t)| ([x, y, z], t.to_bits()))
        .collect()
}

/// The number of chunks that own each point of each source, and that keep it
/// for their buffer, by what the chunks read, which is all that they keep of the
/// source.
type Owners = Vec<BTreeMap<Point, [usize; 2]>>;

fn owners(chunks: &Chunks, sources: &[Made]) -> Owners {
    let whole: Vec<Vec<Rc<PointCloud>>> = sources.iter().map(|s| s.read(None)).collect();
    let none = |all: &Vec<Rc<PointCloud>>| {
        let points = all.iter().flat_map(|c| points(c));
        points.map(|p| (p, [0; 2])).collect()
    };
    let mut owners: Owners = whole.iter().map(none).collect();
    let mut found = Vec::new();
    for chunk in chunks.iter() {
        for source in chunk.sources() {
            let made = &sources[source.index];
            let test = chunk.test(source.index, made.scaling());
            let [x, y] = made.scaling();
            let b = chunks.sources()[source.index].bounds;
            let mut kept = [0; 2];
            for cloud in &whole[source.index] {
                test.places(cloud.x(), cloud.y(), &mut found);
                kept[0] += found.iter().filter(|p| **p != Place::Dropped).count();
            }
            for cloud in made.read(chunk.region(source.index)) {
                test.places(cloud.x(), cloud.y(), &mut found);
                if found.iter().all(|&p| p == Place::Dropped) {
                    continue;
                }
                for (point, place) in points(&cloud).into_iter().zip(&found) {
                    let of = owners[source.index].get_mut(&point).unwrap();
                    of[0] += usize::from(*place == Place::Core);
                    if *place == Place::Core && !source.core {
                        // A stray of a source read for the buffer (DM-24).
                        let ([px, py, _], _) = point;
                        let (px, py) = (x.coordinate(px), y.coordinate(py));
                        let inside =
                            b.xmin() <= px && px <= b.xmax() && b.ymin() <= py && py <= b.ymax();
                        assert!(!inside, "{} owns {px} {py}", chunk.name());
                    }
                    of[1] += usize::from(*place == Place::Buffer);
                    kept[1] += usize::from(*place != Place::Dropped);
                }
            }
            assert_eq!(kept[0], kept[1], "{:?}", chunk.region(source.index));
        }
    }
    owners
}

/// The boxes that the headers of files of the repository declare.
fn declared(files: &[&str]) -> Vec<Source> {
    let source = |file: &&str| {
        let [xmin, ymin, _, xmax, ymax, _] = las(bytes(file)).header().bounds();
        Source {
            stem: file.rsplit('/').next().unwrap().to_owned(),
            bounds: BoundingBox::new(xmin, ymin, xmax, ymax).unwrap(),
        }
    };
    files.iter().map(source).collect()
}

/// The square of the root node of a cube.
fn root(([x, y, _], half): Cube) -> BoundingBox {
    BoundingBox::new(x - half, y - half, x + half, y + half).unwrap()
}

/// Splits chunks by the number of points in each cell, from the points
/// themselves.
fn split(chunks: &mut Chunks, sources: &[Made], cube: Cube, target: u64) {
    let all: Vec<Vec<(f64, f64)>> = sources
        .iter()
        .map(|s| s.read(None).iter().flat_map(|c| places(c)).collect())
        .collect();
    let estimate = |source: usize, b: &BoundingBox| -> Result<u64, PlanError> {
        let inside = |&&(x, y): &&(f64, f64)| {
            b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
        };
        Ok(all[source].iter().filter(inside).count() as u64)
    };
    let split = Split {
        target,
        max_depth: 8,
    };
    chunks
        .split(&split, |_| Some(root(cube)), estimate)
        .unwrap();
}

/// The files of two scales (D136): a point that is rounded over an edge from a
/// fine chunk into a coarse one, and one the other way, along X and along Y,
/// from every pair of kinds that has one of each kind, in both orders, with and
/// without a buffer.
#[test]
fn points_beside_an_edge_have_one_owner_in_sources_of_other_scales() {
    let rectangle = |a, b, c, d| Query::Rectangle(BoundingBox::new(a, b, c, d).unwrap());
    for along_y in [false, true] {
        let suffix = if along_y { "_y" } else { "" };
        let files = ["fine", "coarse"]
            .map(|name| format!("tests/data/synthetic/edges/scales/{name}{suffix}.las"));
        let files = [files[0].as_str(), files[1].as_str()];
        // Rectangles that touch at 1010 and 1020, or at 2010 and 2020.
        let queries: Vec<Query> = [0.0, 10.0, 20.0]
            .into_iter()
            .map(|at| match along_y {
                false => rectangle(1000.0 + at, 2000.0, 1010.0 + at, 2010.0),
                true => rectangle(1000.0, 2000.0 + at, 1010.0, 2010.0 + at),
            })
            .collect();
        // The middle planes of the octree on the first edge, then the second.
        for edge in [10.0, 20.0] {
            let cube = ([1000.0 + edge, 2000.0 + edge, 0.0], 32.0);
            for (i, kind) in KINDS.into_iter().enumerate() {
                let made = |file: &str, kind| Made::new(file, kind, cube);
                for (order, other) in [([0, 1], kind), ([1, 0], KINDS[(i + 1) % 5])] {
                    let sources = [made(files[order[0]], kind), made(files[order[1]], other)];
                    let boxes = declared(&order.map(|i| files[i]));
                    for buffer in [0.0, 1.0] {
                        let buffer = Buffer::new(buffer, []).unwrap();
                        let what = format!("{files:?} {order:?} {kind:?} {edge} {buffer:?}");
                        check(&boxes, &sources, &queries, buffer, cube, &what);
                    }
                }
            }
        }
    }
}

fn check(
    boxes: &[Source],
    sources: &[Made],
    queries: &[Query],
    buffer: Buffer,
    cube: Cube,
    what: &str,
) {
    let cut = |chunk: f64, queries: &[Query]| {
        let cutting = Cutting {
            chunk,
            queries,
            noprocess: None,
            buffer,
        };
        Chunks::new(boxes.to_vec(), &cutting).unwrap()
    };
    let one = |chunks: &Chunks, how: &str| {
        for (source, points) in owners(chunks, sources).iter().enumerate() {
            assert!(points.len() == 39 || points.len() == 16);
            for (point, [core, kept]) in points {
                assert_eq!(*core, 1, "{what}: {how}, {point:?} of {source}");
                // A corner of a cell is on the edges of three others.
                assert!(buffer.reach() > 0.0 || *kept <= 3);
            }
        }
    };
    let grid = cut(10.0, &[]);
    assert_eq!(grid.len(), 3, "{what}");
    one(&grid, "by grid");
    let by_file = cut(0.0, &[]);
    one(&by_file, "by file");
    let mut cells = by_file;
    split(&mut cells, sources, cube, 5);
    assert!(cells.len() > 4, "{what}: {}", cells.len());
    one(&cells, "in cells");
    // Of the rectangle of one source, whose points the other has none of.
    let (first, second) = (root(cube), &boxes[1].bounds);
    let all = Query::Rectangle(first);
    let mut rectangle = cut(0.0, &[all]);
    assert_eq!(rectangle.len(), 1);
    assert!(second.xmin() > first.xmin());
    split(&mut rectangle, sources, cube, 5);
    assert_eq!(rectangle.len(), 1, "of two sources");

    // Rectangles that touch: a point on the edge between two is of both.
    let touching = cut(0.0, queries);
    let mut twice = 0;
    for (source, points) in owners(&touching, sources).iter().enumerate() {
        let [x, y] = sources[source].scaling();
        for (([px, py, _], _), [core, _]) in points {
            let (px, py) = (x.coordinate(*px), y.coordinate(*py));
            // The two edges, along the axis that the queries follow.
            let along_y = queries[1] != queries[0]
                && matches!(queries[1], Query::Rectangle(b) if b.xmin() == 1000.0);
            let at = if along_y { py - 1000.0 } else { px };
            let on = at == 1010.0 || at == 1020.0;
            twice += usize::from(on);
            assert_eq!(*core, 1 + usize::from(on), "{what}: {px} {py}");
        }
    }
    assert_eq!(twice, 2, "{what}");
}

/// A rectangle over one octree, split: its pieces own what it does, on lines
/// that points lie on.
#[test]
fn the_pieces_of_a_rectangle_own_its_points() {
    let file = "tests/data/synthetic/edges/scales/fine.las";
    for kind in KINDS {
        for edge in [10.0, 20.0] {
            let cube = ([1000.0 + edge, 2000.0 + edge, 0.0], 32.0);
            let sources = [Made::new(file, kind, cube)];
            let area = BoundingBox::new(1003.5, 2002.0, 1025.5, 2050.0).unwrap();
            for buffer in [0.0, 2.0] {
                let cutting = Cutting {
                    queries: &[Query::Rectangle(area)],
                    buffer: Buffer::new(buffer, []).unwrap(),
                    ..Cutting::default()
                };
                let whole = Chunks::new(declared(&[file]), &cutting).unwrap();
                let mut cut = whole.clone();
                split(&mut cut, &sources, cube, 4);
                assert!(cut.len() > 5, "{}", cut.len());
                let core = |chunks: &Chunks| -> BTreeMap<Point, usize> {
                    let mut owners = owners(chunks, &sources);
                    owners
                        .remove(0)
                        .into_iter()
                        .map(|(p, n)| (p, n[0]))
                        .collect()
                };
                assert_eq!(core(&cut), core(&whole), "{kind:?} {edge}");
                assert!(core(&whole).values().sum::<usize>() > 20);
            }
        }
    }
}

/// The tiles share the edge x = 1100 in `tiles.vpc`, whose boxes decide (D190),
/// and the eastern one comes first in the
/// catalog: the squares west of the edge own none of its points, and are not to
/// take their schema from it (DM-9). By every square, a tile is `core` when the
/// square owns points of it.
#[test]
fn a_tile_beyond_the_edge_of_a_square_is_read_for_the_buffer() {
    let files = ["east", "west"].map(|n| format!("tests/data/synthetic/edges/tiles/{n}.las"));
    let mut boxes = declared(&[&files[0], &files[1]]);
    boxes[0].bounds = BoundingBox::new(1100.0, 2000.0, 1200.0, 2100.0).unwrap();
    boxes[1].bounds = BoundingBox::new(1000.0, 2000.0, 1100.0, 2100.0).unwrap();
    let cube = ([0.0; 3], 1e5);
    let sources = [0, 1].map(|i| Made::new(&files[i], Kind::Las, cube));
    for size in [10.0, 50.0, 100.0] {
        let cutting = Cutting {
            chunk: size,
            ..Cutting::default()
        };
        let chunks = Chunks::new(boxes.clone(), &cutting).unwrap();
        let (mut beside, mut on_the_edge) = (0, 0);
        for chunk in chunks.iter() {
            let core = chunk.core().bounds().unwrap();
            for source in chunk.sources() {
                let made = &sources[source.index];
                let cloud = &made.read(None)[0];
                let mut found = Vec::new();
                let test = chunk.test(source.index, made.scaling());
                test.places(cloud.x(), cloud.y(), &mut found);
                // Those of the box of the tile; others are strays (DM-24).
                let b = boxes[source.index].bounds;
                let inside = |&(x, y): &(f64, f64)| {
                    b.xmin() <= x && x <= b.xmax() && b.ymin() <= y && y <= b.ymax()
                };
                let points = places(cloud);
                let count = |place| {
                    let of_box = points.iter().zip(&found).filter(|(p, _)| inside(p));
                    of_box.filter(|(_, p)| **p == place).count()
                };
                if !source.core {
                    assert_eq!(count(Place::Core), 0, "{}", chunk.name());
                }
                if source.index == 0 && core.xmax() == 1100.0 {
                    assert!(!source.core, "{size}: {}", chunk.name());
                    beside += 1;
                    on_the_edge += count(Place::Buffer);
                }
            }
        }
        assert!(
            beside > 0 && on_the_edge > 0,
            "{size}: {beside} {on_the_edge}"
        );
    }
}

/// Tiles that share an edge, points on lines of 1 and 7 m, negative
/// coordinates, an empty corner and points outside their box: by grid and in
/// cells, each has one owner, but those that `standing` says are lost.
#[test]
fn the_edge_fixtures_are_partitions() {
    let edges = |names: &[&str]| -> Vec<String> {
        let path = |n: &&str| format!("tests/data/synthetic/edges/{n}.las");
        names.iter().map(path).collect()
    };
    let sets = [
        edges(&["tiles/west", "tiles/east"]),
        edges(&["cell_lines"]),
        edges(&["negative"]),
        edges(&["l_shape/se", "l_shape/ne", "l_shape/nw"]),
        edges(&[
            "l_shape_negative/se",
            "l_shape_negative/ne",
            "l_shape_negative/nw",
        ]),
        edges(&["strays/near", "strays/far"]),
        vec!["tests/data/synthetic/defects/header_bounds_stale.las".to_owned()],
    ];
    let mut lost = 0;
    for files in &sets {
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let boxes = declared(&files);
        let cube = {
            let b = Chunks::new(boxes.clone(), &Cutting::default())
                .unwrap()
                .bounds();
            let half = (b.xmax() - b.xmin()).max(b.ymax() - b.ymin());
            // On whole metres, where the points are.
            let centre = [(b.xmin() + 5.0).round(), (b.ymin() + 5.0).round(), 0.0];
            (centre, half.ceil() * 2.0)
        };
        for kind in [Kind::Las, Kind::LazWithLax] {
            let made = |f: &&str| match kind {
                // The writer makes the box of a header anew; an index is made
                // for a file whose box holds its points.
                Kind::LazWithLax => Made::new(f, kind, ([0.0; 3], 1e5)),
                _ => Made::new(f, kind, cube),
            };
            if kind == Kind::LazWithLax && files[0].contains("defects") {
                continue;
            }
            let sources: Vec<Made> = files.iter().map(made).collect();
            for (chunk, buffer) in [(10.0, 0.0), (7.0, 1.0), (1.0, 0.0), (0.0, 0.0), (0.0, 2.0)] {
                let cutting = Cutting {
                    chunk,
                    buffer: Buffer::new(buffer, []).unwrap(),
                    ..Cutting::default()
                };
                // Chunks of 1 m for `cell_lines`, whose points lie on such
                // lines, and `negative`: 20,000 of the tiles show no more. Read
                // through an index, for the smaller of the two.
                let small = files[0].contains("negative.las");
                let lines = files[0].contains("cell_lines") && kind == Kind::Las;
                if chunk == 1.0 && !small && !lines {
                    continue;
                }
                let mut chunks = Chunks::new(boxes.clone(), &cutting).unwrap();
                if chunk == 0.0 {
                    let before = chunks.len();
                    split(&mut chunks, &sources, cube, 9);
                    assert!(chunks.len() > before);
                }
                for (source, points) in owners(&chunks, &sources).iter().enumerate() {
                    let [x, y] = sources[source].scaling();
                    for (([px, py, _], _), [core, _]) in points {
                        let (px, py) = (x.coordinate(*px), y.coordinate(*py));
                        let expected = match chunks.standing(source, px, py) {
                            Standing::Owned => 1,
                            _ => 0,
                        };
                        assert_eq!(*core, expected, "{files:?} {kind:?} {chunk}: {px} {py}");
                        let b = boxes[source].bounds;
                        let inside =
                            b.xmin() <= px && px <= b.xmax() && b.ymin() <= py && py <= b.ymax();
                        assert!(*core == 1 || !inside && chunk > 0.0);
                        lost += 1 - core;
                    }
                }
            }
        }
    }
    assert!(lost > 4, "{lost}");
}
