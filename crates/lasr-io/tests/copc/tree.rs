//! COPC files written here, of an octree of these tests: a plain one that
//! keeps some points of each octant, evenly spaced in the order they come,
//! and sends the others down. The octree of `write_las` is the engine's.

use std::io::Cursor;
use std::sync::Arc;

use lasr_core::cloud::{Header, PointCloud};
use lasr_core::crs::Crs;
use lasr_io::copc::{CopcPlan, CopcWriter, EncodedNode, Octree, VoxelKey};
use lasr_io::las::{LasContent, LasFile, LasOptions, Selection, TimedSource, Written};
use lasr_io::{Error, Location, MemorySource};

pub(super) const COPC: LasOptions = LasOptions {
    version: None,
    pdrf: None,
    compressed: true,
};

/// Points, their CRS and the header of their source.
pub(super) struct Input {
    pub(super) cloud: PointCloud,
    pub(super) crs: Option<Crs>,
    pub(super) header: Header,
    /// None for points that were made.
    pub(super) file: Option<LasFile>,
}

impl Input {
    pub(super) fn of(data: Vec<u8>) -> Self {
        let source = MemorySource::new(Location::Local("in.las".into()), data);
        let file = LasFile::open(Arc::new(source)).unwrap_or_else(|e| panic!("{e}"));
        let selected = file.select(&Selection::all());
        let mut cloud = file.read(0..file.point_count(), &selected).unwrap();
        let header = file.cloud_header().unwrap();
        *cloud.header_mut() = header.clone();
        Self {
            cloud,
            crs: file.crs().unwrap(),
            header,
            file: Some(file),
        }
    }

    pub(super) fn made(cloud: PointCloud) -> Self {
        Self {
            cloud,
            crs: None,
            header: Header::default(),
            file: None,
        }
    }

    pub(super) fn plan(&self, options: &LasOptions) -> Result<CopcPlan, Error> {
        let times = self.header.gps_encoding();
        let timed: Vec<TimedSource> = times
            .map(|encoding| TimedSource {
                location: Location::Local("in.las".into()),
                encoding,
            })
            .into_iter()
            .collect();
        CopcPlan::new(
            options,
            &LasContent {
                location: &Location::Local("out.copc.laz".into()),
                schema: self.cloud.schema(),
                crs: self.crs.as_ref(),
                header: &self.header,
                source: self.file.as_ref().map(|f| Arc::clone(f.source())),
                extended_source: false,
                single_source: true,
                timed_sources: &timed,
                most_points: None,
                changed: &[],
            },
        )
    }

    /// The point records of the points.
    pub(super) fn records(&self, plan: &CopcPlan) -> Vec<u8> {
        let times = self.cloud.header().gps_encoding();
        plan.records(&self.cloud, 0..self.cloud.len(), times)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// The points as a COPC file.
    pub(super) fn copc(&self, keep: usize, depth: u32) -> Vec<u8> {
        let plan = self.plan(&COPC).unwrap_or_else(|e| panic!("{e}"));
        Tree::of(self, &plan, keep, depth).write(&plan)
    }
}

/// An octree and the records of its nodes.
pub(super) struct Tree {
    pub(super) octree: Octree,
    pub(super) nodes: Vec<(VoxelKey, Vec<u8>)>,
    pub(super) points: u64,
}

pub(super) fn key(depth: u32, x: u32, y: u32, z: u32) -> VoxelKey {
    VoxelKey { depth, x, y, z }
}

impl Tree {
    /// At most `keep` points in a node above the depth `depth`.
    pub(super) fn of(input: &Input, plan: &CopcPlan, keep: usize, depth: u32) -> Self {
        let len = usize::from(plan.las().record_length());
        let records = input.records(plan);
        let points: Vec<&[u8]> = records.chunks_exact(len).collect();
        let scaling = input.cloud.schema().coordinates();
        let of = |r: &[u8], axis: usize| {
            let at = 4 * axis;
            let stored = i32::from_le_bytes(r[at..at + 4].try_into().unwrap());
            scaling[axis].coordinate(stored)
        };
        let (mut center, mut half) = ([0.0; 3], 0.5f64);
        for (axis, center) in center.iter_mut().enumerate() {
            let values = points.iter().map(|r| of(r, axis));
            let low = values.clone().fold(f64::INFINITY, f64::min);
            let high = values.fold(f64::NEG_INFINITY, f64::max);
            if low <= high {
                *center = (low + high) / 2.0;
                half = half.max((high - low) / 2.0 + 0.5);
            }
        }
        let octree = Octree {
            center,
            halfsize: half,
            spacing: 2.0 * half / 128.0,
        };
        let mut nodes = Vec::new();
        let mut todo = vec![(VoxelKey::ROOT, points.clone())];
        while let Some((at, held)) = todo.pop() {
            if held.is_empty() {
                continue;
            }
            let step = if at.depth == depth {
                1
            } else {
                held.len().div_ceil(keep)
            };
            let mut below = vec![Vec::new(); 8];
            let mut own = Vec::new();
            let middle = octree.cube(key(at.depth + 1, 2 * at.x, 2 * at.y, 2 * at.z));
            for (i, r) in held.into_iter().enumerate() {
                if i % step == 0 {
                    own.push(r);
                } else {
                    let up = |axis| usize::from(of(r, axis) >= middle[axis + 3]);
                    below[4 * up(0) + 2 * up(1) + up(2)].push(r);
                }
            }
            // By GPS time, channel and return.
            own.sort_by(|a, b| {
                let order = |r: &[u8]| {
                    let time = f64::from_le_bytes(r[22..30].try_into().unwrap());
                    (time, r[15] >> 4 & 3, r[14] & 15)
                };
                order(a).partial_cmp(&order(b)).unwrap()
            });
            nodes.push((at, own.concat()));
            for (i, held) in below.into_iter().enumerate() {
                let i = i as u32;
                let child = key(
                    at.depth + 1,
                    2 * at.x + (i >> 2),
                    2 * at.y + (i >> 1 & 1),
                    2 * at.z + (i & 1),
                );
                todo.push((child, held));
            }
        }
        Self {
            octree,
            nodes,
            points: points.len() as u64,
        }
    }

    pub(super) fn encode(plan: &CopcPlan, key: VoxelKey, records: &[u8]) -> EncodedNode {
        let mut node = plan.node(key).unwrap();
        node.add(records).unwrap();
        node.end().unwrap()
    }

    /// The file, encoded on this thread.
    pub(super) fn write(&self, plan: &CopcPlan) -> Vec<u8> {
        let nodes = self.nodes.iter().map(|(k, r)| Self::encode(plan, *k, r));
        let (out, written) = self
            .try_write(plan, nodes)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(written.points, self.points);
        assert_eq!(written.bytes, out.len() as u64);
        out
    }

    pub(super) fn try_write(
        &self,
        plan: &CopcPlan,
        nodes: impl IntoIterator<Item = EncodedNode>,
    ) -> Result<(Vec<u8>, Written), Error> {
        let mut writer = CopcWriter::create(plan, Cursor::new(Vec::new()))?;
        for node in nodes {
            writer.write(&node)?;
        }
        let (out, written) = writer.finish(&self.octree, self.points)?;
        Ok((out.into_inner(), written))
    }
}
