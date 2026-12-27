//! The result of a `summarise` (ST-3) from its parts: the counts of batches or
//! chunks, which are exact integers and add up in any order, the area and the
//! metrics of each chunk that counts, and the CRS.
//!
//! What one cloud gives is in `lasrust-algo` ([`Counts`], [`MetricSet`]); the
//! engine says which chunks count (D192) and hands their parts over in the
//! order of the chunks.

use std::collections::BTreeMap;

use lasrust_algo::{Bins, Counts, Mask, Sample, StageFilter, Unread, core_points};
use lasrust_core::{Crs, PointCloud, Schema};

use crate::pipeline::{MetricSet, Metrics, Operation, Stage};
use crate::result::Summary;

/// A `summarise`, with its parameters.
#[derive(Clone, Copy, Debug)]
pub struct Summarise<'a> {
    filter: Option<&'a StageFilter>,
    bins: Bins,
    metrics: &'a Metrics,
}

/// What one chunk that counts gives to a `summarise`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkSummary {
    /// The counts of its points.
    pub counts: Counts,
    /// The area of its core region (DM-19), where the stage is (D324).
    pub area: f64,
    /// A value for each metric, in the order of the stage.
    pub metrics: Vec<Option<f32>>,
}

impl ChunkSummary {
    /// The memory that it holds beside itself, in bytes, and rather more than less.
    pub fn held(&self) -> usize {
        // A node of the tree has places for 11 entries of 16 bytes, and 5 at least.
        const ENTRY: usize = 48;
        let counts = &self.counts;
        let maps = [
            &counts.per_return,
            &counts.per_class,
            &counts.z,
            &counts.intensity,
        ];
        let entries: usize = maps.iter().map(|map| map.len()).sum();
        entries * ENTRY + self.metrics.capacity() * size_of::<Option<f32>>()
    }
}

/// The chunks of a run that count, added up in their order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Total {
    counts: Counts,
    area: f64,
    /// The metrics of each chunk, when the stage has some.
    rows: Vec<Vec<Option<f32>>>,
}

impl Total {
    /// Adds the next chunk that counts.
    pub fn add(&mut self, chunk: ChunkSummary) {
        self.counts.add(&chunk.counts);
        self.area += chunk.area;
        if !chunk.metrics.is_empty() {
            self.rows.push(chunk.metrics);
        }
    }
}

impl<'a> Summarise<'a> {
    /// That of a stage; `None` for another stage.
    pub fn of(stage: &'a Stage) -> Option<Self> {
        let Operation::Summarise {
            zwbin,
            iwbin,
            metrics,
        } = stage.operation()
        else {
            return None;
        };
        Some(Self {
            filter: stage.filter().of_stage(),
            bins: Bins {
                z: *zwbin,
                intensity: *iwbin,
            },
            metrics,
        })
    }

    /// The attributes that read as 0 on points of this schema, to warn of
    /// (DM-6): of its filter, its counts and its metrics.
    pub fn unread(&self, schema: &Schema) -> Vec<Unread> {
        let mut unread = self.filter.map_or_else(Vec::new, |f| f.unread(schema));
        unread.extend(Counts::unread(schema));
        unread.extend(self.metrics.set().unread(schema));
        unread
    }

    /// The points that count: those of the core region that the filter of the
    /// stage matches.
    fn points(&self, cloud: &PointCloud) -> Mask {
        let mut mask = core_points(cloud);
        if let Some(filter) = self.filter.filter(|filter| !filter.is_empty()) {
            mask.and(&filter.evaluate(cloud));
        }
        mask
    }

    /// The counts of a batch, for a `summarise` that streams: one without
    /// metrics (8.1). [`Counts::add`] adds up those of a chunk.
    pub fn batch(&self, cloud: &PointCloud) -> Counts {
        Counts::of(cloud, &self.points(cloud), self.bins)
    }

    /// The part of a chunk whose points are in memory. `sample` lends its
    /// memory to the metrics.
    pub fn chunk(&self, cloud: &PointCloud, area: f64, sample: &mut Sample) -> ChunkSummary {
        let points = self.points(cloud);
        ChunkSummary {
            counts: Counts::of(cloud, &points, self.bins),
            area,
            metrics: self.set().evaluate(cloud, &points, sample),
        }
    }

    /// The part of a chunk of which only these counts are known: one that
    /// streamed, or that has no point left where the stage is (EN-46).
    pub fn counted(&self, counts: Counts, area: f64) -> ChunkSummary {
        ChunkSummary {
            counts,
            area,
            metrics: self.set().without_points(),
        }
    }

    fn set(&self) -> &'a MetricSet {
        self.metrics.set()
    }

    /// Whether it has metrics, for which it needs the points of a chunk at once.
    pub fn has_metrics(&self) -> bool {
        !self.metrics.is_empty()
    }

    /// The result, from the parts of the chunks that count, in the order of the
    /// chunks (EN-31), and the CRS where the stage is in the pipeline.
    pub fn finish(
        &self,
        chunks: impl IntoIterator<Item = ChunkSummary>,
        crs: Option<&Crs>,
    ) -> Summary {
        let mut total = Total::default();
        chunks.into_iter().for_each(|chunk| total.add(chunk));
        self.total(total, crs)
    }

    /// The result, from the sum of the chunks.
    pub fn total(&self, total: Total, crs: Option<&Crs>) -> Summary {
        let Total { counts, area, rows } = total;
        let mut metrics = BTreeMap::new();
        for (i, name) in self.metrics.names().iter().enumerate() {
            // One that is given twice has one array (D115).
            metrics
                .entry(name.clone())
                .or_insert_with(|| rows.iter().map(|row| row[i]).collect());
        }
        let (wkt, epsg) = reported_crs(crs);
        Summary {
            npoints: counts.npoints,
            nsingle: counts.nsingle,
            nwithheld: counts.nwithheld,
            nsynthetic: counts.nsynthetic,
            npoints_per_return: counts.per_return,
            npoints_per_class: counts.per_class,
            z_histogram: counts.z,
            i_histogram: counts.intensity,
            wkt,
            epsg,
            area,
            metrics,
        }
    }
}

/// The `wkt` and the `epsg` of ST-3. Bytes of a WKT that are not UTF-8, which
/// JSON cannot hold, are replaced.
fn reported_crs(crs: Option<&Crs>) -> (String, u32) {
    let wkt = crs.and_then(Crs::wkt).unwrap_or_default();
    let code = crs.and_then(|crs| crs.info().code);
    (
        String::from_utf8_lossy(wkt).into_owned(),
        code.unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use lasrust_core::flags::{BUFFERED, REMOVED};
    use lasrust_core::{Scaling, attribute::canonical};

    use super::*;
    use crate::pipeline::stages;

    /// Points at these heights, each the only return of its pulse.
    fn cloud(z: &[i32]) -> PointCloud {
        let schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        let mut cloud = PointCloud::new(schema, z.len());
        for attribute in [canonical::RETURN_NUMBER, canonical::NUMBER_OF_RETURNS] {
            cloud.add_attribute(attribute).unwrap();
            let last = cloud.columns().len() - 1;
            let lasrust_core::ValuesMut::U8(values) = cloud.values_mut(last) else {
                unreachable!()
            };
            values.fill(1);
        }
        let lasrust_core::ValuesMut::I32(values) = cloud.values_mut(2) else {
            unreachable!()
        };
        values.copy_from_slice(z);
        cloud
    }

    fn stage(metrics: &[&str], filter: &[&str]) -> Stage {
        stages::summarise(2.0, 50.0, metrics, filter).unwrap()
    }

    #[test]
    fn a_summary_says_what_its_histograms_hold() {
        let cloud = cloud(&(0..10_000).collect::<Vec<_>>());
        let of = |width| {
            let stage = stages::summarise(width, 50.0, &[], &[]).unwrap();
            let stage = Summarise::of(&stage).unwrap();
            stage.counted(stage.batch(&cloud), 1.0).held()
        };
        assert!(of(1e6) < 1 << 10);
        assert!(of(1.0) > 10_000 * 16);
    }

    #[test]
    fn another_stage_has_no_summary() {
        assert!(Summarise::of(&stages::info().unwrap()).is_none());
    }

    /// DM-6: what the filter, the counts and the metrics each read as 0.
    #[test]
    fn what_is_not_there_is_warned_of() {
        let stage = stage(&["u_max", "z_max"], &["PointSourceID > 0"]);
        let summarise = Summarise::of(&stage).unwrap();
        let mut unread: Vec<String> = summarise
            .unread(cloud(&[1]).schema())
            .into_iter()
            .map(|unread| unread.attribute)
            .collect();
        unread.sort_unstable();
        let expected = [
            "Classification",
            "Intensity",
            "PointSourceID",
            "Synthetic",
            "UserData",
            "Withheld",
        ];
        assert_eq!(unread, expected);
    }

    #[test]
    fn metrics_are_in_the_order_of_the_chunks_and_counts_in_any() {
        // One name twice is one array (D115).
        let stage = stage(&["z_max", "count", "z_max"], &["Z < 100"]);
        let summarise = Summarise::of(&stage).unwrap();
        let mut sample = Sample::new();
        let mut first = cloud(&[1, 5, 7, 9, 200]);
        first.flags_mut()[2] |= BUFFERED;
        first.flags_mut()[3] |= REMOVED;
        let mut parts = vec![
            summarise.chunk(&first, 10.0, &mut sample),
            // No point that counts, and none at all.
            summarise.chunk(&cloud(&[300]), 20.0, &mut sample),
            summarise.counted(Counts::default(), 30.0),
            summarise.chunk(&cloud(&[-3]), 40.0, &mut sample),
        ];
        let summary = summarise.finish(parts.clone(), None);
        assert_eq!((summary.npoints, summary.nsingle), (3, 3));
        assert_eq!(summary.area, 100.0);
        assert_eq!(summary.z_histogram.values().sum::<u64>(), 3);
        assert_eq!(summary.metrics.len(), 2);
        assert_eq!(
            summary.metrics["z_max"],
            [Some(5.0), None, None, Some(-3.0)]
        );
        assert_eq!(
            summary.metrics["count"],
            [Some(2.0), Some(0.0), Some(0.0), Some(1.0)]
        );
        parts.reverse();
        let other = summarise.finish(parts, None);
        assert_eq!(other.z_histogram, summary.z_histogram);
        assert_eq!(other.metrics["z_max"], [Some(-3.0), None, None, Some(5.0)]);
    }

    #[test]
    fn batches_add_up_to_the_chunk() {
        let stage = stage(&[], &["Z > 0"]);
        let summarise = Summarise::of(&stage).unwrap();
        let mut counts = summarise.batch(&cloud(&[1, -2, 3]));
        counts.add(&summarise.batch(&cloud(&[])));
        counts.add(&summarise.batch(&cloud(&[4, 200])));
        let whole = summarise.chunk(&cloud(&[1, -2, 3, 4, 200]), 1.0, &mut Sample::new());
        assert_eq!(summarise.counted(counts, 1.0), whole);
    }

    /// V148: the keys are there without a chunk that counts.
    #[test]
    fn no_chunk_leaves_the_names_of_the_metrics() {
        let stage = stage(&["z_mean"], &[]);
        let summary = Summarise::of(&stage).unwrap().finish([], None);
        assert_eq!((summary.npoints, summary.area), (0, 0.0));
        assert!(summary.metrics["z_mean"].is_empty());
    }

    #[test]
    fn the_crs_is_reported_by_its_code_and_its_text() {
        assert_eq!(reported_crs(None), (String::new(), 0));
        let by_code = Crs::from_codes(Some(26917), None);
        let (wkt, epsg) = reported_crs(Some(&by_code));
        assert!(wkt.starts_with("PROJCS"));
        assert_eq!(epsg, 26917);
        // V30: a horizontal and a vertical code have no WKT.
        let two = Crs::from_codes(Some(26917), Some(5703));
        assert_eq!(reported_crs(Some(&two)).0, "");
        // The code given with a WKT is the one reported (DM-37).
        let given = Crs::given(Some(32617), Some(&wkt)).unwrap().unwrap();
        assert_eq!(reported_crs(Some(&given.crs)), (wkt, 32617));
        let not_utf8 = Crs::from_wkt(&b"caf\xe9"[..]);
        assert_eq!(reported_crs(Some(&not_utf8)).0, "caf\u{fffd}");
    }
}
