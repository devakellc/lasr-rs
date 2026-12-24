//! Files made at random, cut into chunks at random, written and read again.

use std::io::Cursor;
use std::sync::Arc;

use lasr_core::attribute::{Attribute, Scaling, StorageType};
use lasr_core::cloud::{GpsTimeType, Header};
use lasr_core::{PointCloud, Schema, ValuesMut};
use lasr_io::las::{
    LasContent, LasFile, LasOptions, LasPlan, LasWriter, Piece, Selection, TimedSource,
};
use lasr_io::{Location, MemorySource};
use serde_json::json;

use super::run::{Dir, How, run};

/// Numbers that look random (SplitMix64).
pub struct Numbers(u64);

impl Numbers {
    pub fn of(seed: u32) -> Self {
        Self(u64::from(seed))
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }
}

/// A LAS file of format 1 with `n` points in a square of 100 m at `at`, and an
/// attribute `value` in its extra bytes. Its points have the point source
/// `seed`.
pub fn made(n: usize, seed: u32, at: [f64; 2]) -> Vec<u8> {
    let scale = Scaling::new(0.01, 0.0).unwrap();
    let mut schema = Schema::new(scale, scale, scale);
    for (name, storage) in [
        ("Intensity", StorageType::U16),
        ("ReturnNumber", StorageType::U8),
        ("NumberOfReturns", StorageType::U8),
        ("Classification", StorageType::U8),
        ("PointSourceID", StorageType::U16),
        ("gpstime", StorageType::F64),
        ("value", StorageType::I32),
    ] {
        let attribute = Attribute::new(name, storage, Scaling::IDENTITY, "");
        schema.push(attribute).unwrap();
    }
    let mut cloud = PointCloud::new(schema, n);
    let mut numbers = Numbers::of(seed);
    for i in 0..cloud.schema().attributes().len() {
        match cloud.values_mut(i) {
            ValuesMut::I32(v) => {
                let from = at.get(i).map_or(0, |a| (a * 100.0) as i32);
                v.fill_with(|| from + numbers.below(10_000) as i32);
            }
            ValuesMut::U16(v) if i == 3 => v.fill_with(|| numbers.next() as u16),
            ValuesMut::U16(v) => v.fill(seed as u16),
            ValuesMut::U8(v) => v.fill_with(|| 1 + numbers.below(5) as u8),
            ValuesMut::F64(v) => v.fill_with(|| numbers.below(1 << 30) as f64),
            other => panic!("{other:?}"),
        }
    }
    let header = Header {
        gps_time_type: GpsTimeType::Week,
        has_gps_times: true,
        ..Header::default()
    };
    *cloud.header_mut() = header.clone();
    let location = Location::Local("made.las".into());
    let content = LasContent {
        location: &location,
        schema: cloud.schema(),
        crs: None,
        header: &header,
        source: None,
        extended_source: false,
        single_source: true,
        timed_sources: &[TimedSource {
            location: location.clone(),
            encoding: GpsTimeType::Week,
        }],
        most_points: None,
        changed: &[],
    };
    let options = LasOptions {
        version: Some(2),
        pdrf: Some(1),
        compressed: false,
    };
    let plan = LasPlan::new(&options, &content).unwrap_or_else(|e| panic!("{e}"));
    let mut writer = LasWriter::create(&plan, Cursor::new(Vec::new())).unwrap();
    writer.write_cloud(Piece::new(0, 0), &cloud).unwrap();
    writer.finish(n as u64).unwrap().0.into_inner()
}

pub fn open(data: &[u8]) -> LasFile {
    let location = Location::Local("made.las".into());
    LasFile::open(Arc::new(MemorySource::new(location, data.to_vec()))).unwrap()
}

/// The points of a file as records of all their values, in their order. What the
/// header says of them is checked.
pub fn records(data: &[u8]) -> Vec<Vec<u8>> {
    let file = open(data);
    let all = file.select(&Selection::all());
    let cloud = file.read(0..file.point_count(), &all).unwrap();
    let mut records = vec![Vec::new(); cloud.len()];
    for column in cloud.columns() {
        let width = column.storage().size();
        for (record, value) in records.iter_mut().zip(column.as_bytes().chunks(width)) {
            record.extend(value);
        }
    }
    let scales = file.schema().coordinates();
    let bounds = file.header().bounds();
    for (axis, values) in [cloud.x(), cloud.y(), cloud.z()].into_iter().enumerate() {
        let low = values
            .iter()
            .min()
            .map_or(0.0, |&v| scales[axis].coordinate(v));
        let high = values
            .iter()
            .max()
            .map_or(0.0, |&v| scales[axis].coordinate(v));
        assert_eq!([bounds[axis], bounds[axis + 3]], [low, high]);
    }
    let by_return = file.header().legacy_points_by_return();
    assert_eq!(
        by_return.iter().map(|&n| n as usize).sum::<usize>(),
        cloud.len()
    );
    records
}

/// The points of a source, sorted.
fn sorted(mut records: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    records.sort_unstable();
    records
}

/// Every point of the sources is written once, whatever the chunks, and the bytes
/// of the files follow from neither the threads nor the batches (EN-40).
#[test]
fn every_point_once_and_the_same_bytes() {
    let mut numbers = Numbers::of(7);
    for round in 0..4 {
        let dir = Dir::new();
        let count = if round == 1 {
            1
        } else {
            1 + numbers.below(3) as u32
        };
        let mut files = Vec::new();
        let mut points = Vec::new();
        for i in 0..count {
            let n = 1 + numbers.below(1_500) as usize + if round == 1 { 51_000 } else { 0 };
            // They overlap.
            let at = [f64::from(i) * 60.0, 0.0];
            let data = made(n, i, at);
            points.extend(records(&data));
            files.push(dir.text(&format!("in{i}.las")));
            std::fs::write(&files[i as usize], data).unwrap();
        }
        let points = sorted(points);
        let chunk = [0, 0, 37, 64][round];
        // More points than a run in LAS alone: LAZ takes long in a debug build, and
        // is written from files of millions of points in `corpus`.
        let extension = if round == 1 { "las" } else { "laz" };
        let buffer = numbers.below(2) * 10;
        for output in ["all", "part_{XMIN}_{YMIN}_*"] {
            let mut first: Option<Vec<(String, Vec<u8>)>> = None;
            for (threads, batch) in [
                (1, Some(1_000_000)),
                (2, Some(1_009)),
                (8, Some(60_001)),
                (1, None),
                (8, None),
            ] {
                let out = Dir::new();
                let document = json!({"pipeline": [
                    {"algoname": "build_catalog", "files": files, "chunk": chunk,
                        "buffer": buffer},
                    {"algoname": "reader"},
                    {"algoname": "write_las", "output": out.text(&format!("{output}.{extension}"))},
                ]});
                let how = How {
                    threads,
                    batch,
                    // Most pieces go to the spill file.
                    waiting: 1 << 16,
                    ..How::default()
                };
                let done = run(&document, how).unwrap();
                assert_eq!((&done.error, done.failed.len()), (&None, 0));
                let written: Vec<(String, Vec<u8>)> = (out.names().into_iter())
                    .map(|name| (name.clone(), out.read(&name)))
                    .collect();
                match &first {
                    Some(first) => assert!(*first == written, "round {round}, {threads}"),
                    None => {
                        let all = written.iter().flat_map(|(_, data)| records(data));
                        assert!(sorted(all.collect()) == points, "round {round}");
                        assert_eq!(done.points, [points.len() as u64]);
                        first = Some(written);
                    }
                }
            }
        }
    }
}

/// With `keep_buffer` a file holds the buffer points too (IO-53); a filter of the
/// stage holds for both.
#[test]
fn buffer_points_are_written_when_asked() {
    let dir = Dir::new();
    let mut all = Vec::new();
    for i in 0..2 {
        let data = made(3_000, i, [f64::from(i) * 100.0, 0.0]);
        all.push(open(&data));
        std::fs::write(dir.0.join(format!("{i}.las")), data).unwrap();
    }
    let x = |file: &LasFile| {
        let cloud = file.read(0..file.point_count(), &file.select(&Selection::all()));
        cloud.unwrap().x().to_vec()
    };
    // Within 10 m of the box of the other file.
    let near = [0, 1].map(|i| {
        let own = x(&all[i]);
        own.iter().min().unwrap() - 1_000..=own.iter().max().unwrap() + 1_000
    });
    for (filter, low) in [(vec![], i32::MIN), (vec!["X > 95"], 9_500)] {
        let out = Dir::new();
        let document = json!({"pipeline": [
            {"algoname": "build_catalog", "files": [dir.text("0.las"), dir.text("1.las")],
                "buffer": 10},
            {"algoname": "reader"},
            {"algoname": "write_las", "output": out.text("*.las"), "keep_buffer": true,
                "filter": filter},
        ]});
        run(&document, How::default()).unwrap();
        for i in 0..2 {
            let mut expected = x(&all[i]);
            expected.extend(x(&all[1 - i]).into_iter().filter(|x| near[i].contains(x)));
            expected.retain(|&x| x > low);
            let found = x(&open(&out.read(&format!("{i}.las"))));
            assert_eq!(found, expected, "{i} {filter:?}");
        }
    }
}
