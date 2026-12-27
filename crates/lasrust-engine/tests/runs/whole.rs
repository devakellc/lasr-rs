//! The points that each chunk is to get, from the whole of its sources: each file,
//! node and tile decoded by the readers of `lasrust-io`, all of it, and one point
//! tested after the other. Nothing is passed over, shared or remembered.

use std::collections::BTreeMap;

use lasrust_core::PointCloud;
use lasrust_core::flags::BUFFERED;
use lasrust_engine::pipeline::Operation;
use lasrust_engine::plan::{Place, Standing};
use lasrust_engine::reads::{ReadPlan, Reader};
use lasrust_engine::run::Strays;
use lasrust_io::copc::Query;
use lasrust_io::ept::EptQuery;
use lasrust_io::las::Selection;

use super::engine::{Input, Row, rows};

/// The units of a source, in reading order, with a selection.
fn units(input: &Input, reader: &Reader<'_>, selection: &Selection) -> Vec<PointCloud> {
    let mut stages = input.pipeline.stages().iter();
    let depth = stages.find_map(|s| s.filter().of_reader()?.depth());
    match reader {
        Reader::Plain(plain) => {
            let file = plain.file();
            vec![
                file.read(0..file.point_count(), &file.select(selection))
                    .unwrap(),
            ]
        }
        Reader::Copc(file) => {
            let selected = file.las().select(selection);
            let region = None;
            let nodes = file.nodes(&Query { region, depth }, &selected).unwrap();
            nodes
                .iter()
                .map(|n| file.read(n, &selected).unwrap())
                .collect()
        }
        Reader::Ept(dataset) => {
            let query = EptQuery {
                region: None,
                depth,
            };
            let nodes = dataset.nodes(&input.sources, &query).unwrap();
            let mut tiles: Vec<_> = dataset.tiles(&input.sources, &nodes).unwrap().collect();
            tiles.sort_by_key(|tile| {
                let key = tile.as_ref().unwrap().node().key();
                nodes.iter().position(|n| n.key() == key)
            });
            let open = tiles
                .into_iter()
                .map(|t| t.unwrap().open().unwrap().unwrap());
            open.map(|t| t.read_whole(selection).unwrap().unwrap())
                .collect()
        }
    }
}

/// The points of each chunk.
pub fn points(input: &Input, plan: &ReadPlan<'_>) -> Vec<Vec<Row>> {
    let reader = input
        .pipeline
        .stages()
        .iter()
        .find_map(|s| match s.operation() {
            Operation::Reader(_) => s.filter().of_reader(),
            _ => None,
        });
    let reader = reader.unwrap();
    let mut all = Vec::new();
    for chunk in plan.chunks().iter() {
        let mut kept = Vec::new();
        if !plan.reads(&chunk) {
            all.push(kept);
            continue;
        }
        let schema = plan.chunk_schema(&chunk).unwrap();
        let conversions = &schema.schema.sources()[schema.before..];
        for (source, conversion) in chunk.sources().iter().zip(conversions) {
            let open = plan.source(source.index).unwrap();
            for mut cloud in units(input, open.reader(), &conversion.selection()) {
                let [x, y, _] = cloud.schema().coordinates();
                let mut places = Vec::new();
                let test = chunk.test(source.index, [x, y]);
                test.places(cloud.x(), cloud.y(), &mut places);
                for (flags, place) in cloud.flags_mut().iter_mut().zip(&places) {
                    // What is dropped too, so that nothing is asked of its values.
                    *flags |= if *place == Place::Core { 0 } else { BUFFERED };
                }
                let cloud = conversion.convert(cloud).unwrap();
                let passes = reader.evaluate(&cloud, 0);
                let rows = rows(&cloud).into_iter().enumerate();
                kept.extend(rows.filter_map(|(i, row)| {
                    (places[i] != Place::Dropped && passes.contains(i)).then_some(row)
                }));
            }
        }
        if let Some(head) = reader.head() {
            kept.truncate(head.get() as usize);
        }
        all.push(kept);
    }
    all
}

/// The points outside the declared box of each source, when every unit is read.
pub fn strays(input: &Input, plan: &ReadPlan<'_>) -> BTreeMap<usize, Strays> {
    let mut all = BTreeMap::new();
    for (index, source) in plan.chunks().sources().iter().enumerate() {
        let open = plan.source(index).unwrap();
        let mut found = Strays::default();
        for cloud in units(input, open.reader(), &Selection::all()) {
            let [x, y, _] = cloud.schema().coordinates();
            let b = source.bounds;
            let (dx, dy) = (x.scale() / 2.0, y.scale() / 2.0);
            for (&a, &c) in cloud.x().iter().zip(cloud.y()) {
                let (px, py) = (x.coordinate(a), y.coordinate(c));
                let is_inside = b.xmin() - dx <= px
                    && px <= b.xmax() + dx
                    && b.ymin() - dy <= py
                    && py <= b.ymax() + dy;
                if !is_inside {
                    found.outside += 1;
                    found.lost +=
                        u64::from(plan.chunks().standing(index, px, py) == Standing::Lost);
                }
            }
        }
        if found != Strays::default() {
            all.insert(index, found);
        }
    }
    all
}
