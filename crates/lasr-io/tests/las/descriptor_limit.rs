//! The most extra-bytes descriptors that are read of a file (D166): which are
//! read, how the points are read whose descriptors were not, and that a copy
//! loses neither. The files are made here, of LAS 1.4 and point format 6.

use std::num::NonZeroU16;
use std::sync::Arc;

use lasr_core::attribute::{Attribute, Scaling, StorageType};
use lasr_core::cloud::PointCloud;
use lasr_core::schema::Schema;
use lasr_io::las::{LasContent, LasFile, LasOptions, LasPlan, MAX_DESCRIPTORS, Selection};
use lasr_io::{Location, WarningKind};

use super::writer::{Input, LAS, LAZ, timed, write};
use super::{bytes, open_bytes};

/// The bytes of the header of LAS 1.4, and of a record of format 6.
const HEADER: usize = 375;
const FORMAT: usize = 30;
/// The bytes of a record of format 1.
const FORMAT_1: usize = 28;
/// The points of the files.
const POINTS: usize = 3;

type Descriptor = [u8; 192];

/// A descriptor of one byte, typed or opaque in turn, that no writer makes:
/// with a no-data value, a minimum, a maximum and reserved bytes.
fn descriptor(number: usize) -> Descriptor {
    let mut d = [0; 192];
    (d[0], d[1]) = (9, 9);
    (d[2], d[3]) = if number.is_multiple_of(2) {
        (1, 7)
    } else {
        (0, 1)
    };
    let name = format!("d{number}");
    d[4..4 + name.len()].copy_from_slice(name.as_bytes());
    d[36..112].fill(5);
    d[160..165].copy_from_slice(b"\xE9t\xE9 x");
    d
}

fn descriptors(count: usize) -> Vec<Descriptor> {
    (0..count).map(descriptor).collect()
}

/// The extra byte `i` of point `p`.
fn value(p: usize, i: usize) -> u8 {
    (p * 31 + i * 7 + i / 256) as u8
}

/// A record, extended or not, with a description and reserved bytes that no
/// writer makes.
fn record(extended: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xAA, 0xBB];
    out.extend(b"LASF_Spec\0\0\0\0\0\0\0");
    out.extend(4u16.to_le_bytes());
    if extended {
        out.extend((payload.len() as u64).to_le_bytes());
    } else {
        out.extend(u16::try_from(payload.len()).unwrap().to_le_bytes());
    }
    out.extend([b'e'; 32]);
    out.extend(payload);
    out
}

/// A file of points of `extra` bytes with these records before and after its
/// points.
fn file(extra: usize, ordinary: &[Vec<u8>], extended: &[Vec<u8>]) -> Vec<u8> {
    file_of(6, extra, ordinary, extended)
}

/// [`file`], of point format 1 or 6.
fn file_of(format: u8, extra: usize, ordinary: &[Vec<u8>], extended: &[Vec<u8>]) -> Vec<u8> {
    let source = bytes(&format!("synthetic/formats/las1.4_pdrf{format}.las"));
    let size = if format == 1 { FORMAT_1 } else { FORMAT };
    let from = u32::from_le_bytes(source[96..100].try_into().unwrap()) as usize;
    let mut data = source[..HEADER].to_vec();
    data.extend(ordinary.concat());
    let points = data.len();
    for p in 0..POINTS {
        data.extend(&source[from + size * p..from + size * (p + 1)]);
        data.extend((0..extra).map(|i| value(p, i)));
    }
    let end = data.len() as u64;
    data.extend(extended.concat());
    let mut set = |at: usize, value: &[u8]| data[at..at + value.len()].copy_from_slice(value);
    set(96, &(points as u32).to_le_bytes());
    set(100, &(ordinary.len() as u32).to_le_bytes());
    set(105, &((size + extra) as u16).to_le_bytes());
    set(
        235,
        &if extended.is_empty() { 0 } else { end }.to_le_bytes(),
    );
    set(243, &(extended.len() as u32).to_le_bytes());
    set(247, &(POINTS as u64).to_le_bytes());
    if format == 1 {
        set(107, &(POINTS as u32).to_le_bytes());
    }
    data
}

/// Records of these descriptors, `each` in one.
fn records(descriptors: &[Descriptor], each: usize) -> Vec<Vec<u8>> {
    let payloads = descriptors.chunks(each);
    payloads.map(|d| record(false, &d.concat())).collect()
}

fn open(data: Vec<u8>) -> LasFile {
    open_bytes("made.las", data).unwrap()
}

fn kinds(file: &LasFile) -> Vec<WarningKind> {
    file.warnings().into_iter().map(|w| w.kind).collect()
}

/// The extra-bytes attributes of a schema.
fn extra(schema: &Schema) -> &[Attribute] {
    let at = |a: &Attribute| a.name().starts_with('d') || a.name().starts_with("extrabytes_");
    let all = schema.attributes();
    &all[all.iter().position(at).unwrap()..]
}

/// The variable-length records of a file, their headers included.
fn header_records(data: &[u8]) -> &[u8] {
    let points = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    &data[HEADER..points]
}

/// The extra bytes of each point of a LAS file.
fn point_bytes(data: &[u8]) -> Vec<&[u8]> {
    let points = u32::from_le_bytes(data[96..100].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes(data[105..107].try_into().unwrap()));
    let records = data[points..].chunks(length).take(POINTS);
    records.map(|r| &r[FORMAT..]).collect()
}

fn not_read(count: usize, carried_as: &str) -> WarningKind {
    WarningKind::ExtraBytesNotRead {
        count: count as u64,
        carried_as: Some(carried_as.into()),
    }
}

/// The last descriptor that is read and the first that is not, in whatever
/// records they are: all are read up to the limit, and beyond it the first,
/// with one warning, and the bytes of the others are one attribute.
#[test]
fn the_first_descriptors_are_read() {
    assert_eq!(MAX_DESCRIPTORS, 5_461);
    for each in [341, 100] {
        let all = descriptors(MAX_DESCRIPTORS + 1);
        let at_most = file(
            MAX_DESCRIPTORS,
            &records(&all[..MAX_DESCRIPTORS], each),
            &[],
        );
        let read = open(at_most);
        assert_eq!(kinds(&read), []);
        assert_eq!(extra(read.schema()).len(), MAX_DESCRIPTORS);
        assert_eq!(extra(read.schema()).last().unwrap().name(), "d5460");

        let read = open(file(all.len(), &records(&all, each), &[]));
        assert_eq!(kinds(&read), [not_read(5_462, "extrabytes_5461")]);
        let told = read.warnings()[0].to_string();
        assert_eq!(
            told,
            "made.las: the file describes 5462 extra-bytes attributes, and the first 5461 are \
             read, the most that are; the others cannot be used by name: their bytes are carried \
             unread as 'extrabytes_5461', and a copy of the file keeps them and their descriptors, \
             but one merged from several files the bytes alone"
        );
        let attributes = extra(read.schema());
        assert_eq!(attributes.len(), MAX_DESCRIPTORS + 1);
        assert_eq!(attributes[MAX_DESCRIPTORS - 1].name(), "d5460");
        let bare = &attributes[MAX_DESCRIPTORS];
        assert_eq!(bare.storage(), StorageType::Bytes(NonZeroU16::MIN));
        assert_eq!(bare.descriptor(), None);
        assert_eq!(
            bare.description(),
            "Extra bytes whose descriptors were not read"
        );
    }
}

/// A descriptor that its record cuts is none: it does not count, and the first
/// of the next record is the next one.
#[test]
fn a_descriptor_that_is_cut_does_not_count() {
    let all = descriptors(MAX_DESCRIPTORS + 1);
    let mut made = records(&all[..MAX_DESCRIPTORS - 1], 341);
    let cut = made.len() as u32;
    // Half of one at the limit, and the last that is read after it.
    made.push(record(false, &all[MAX_DESCRIPTORS - 1][..96]));
    made.push(record(false, &all[MAX_DESCRIPTORS - 1]));
    let length = WarningKind::ExtraBytesLength {
        record: cut,
        length: 96,
    };
    let read = open(file(MAX_DESCRIPTORS + 1, &made, &[]));
    assert_eq!(kinds(&read), [length]);
    let names: Vec<_> = extra(read.schema()).iter().map(|a| a.name()).collect();
    assert_eq!(names[MAX_DESCRIPTORS - 1..], ["d5460", "extrabytes_5461"]);
    // Half of the first that is not read: nothing was left out.
    made.push(record(false, &all[MAX_DESCRIPTORS][..96]));
    let read = open(file(MAX_DESCRIPTORS + 1, &made, &[]));
    assert_eq!(kinds(&read).len(), 2);
    assert!(!kinds(&read).contains(&not_read(5_462, "extrabytes_5461")));
    // The whole of it is.
    made.push(record(false, &all[MAX_DESCRIPTORS]));
    let read = open(file(MAX_DESCRIPTORS + 1, &made, &[]));
    assert!(kinds(&read).contains(&not_read(5_462, "extrabytes_5461")));
}

/// Descriptors that are not read may describe bytes that the points do not
/// hold, and may have the name that their bytes would be carried under.
#[test]
fn what_the_others_describe() {
    let mut all = descriptors(MAX_DESCRIPTORS + 3);
    let read = open(file(MAX_DESCRIPTORS, &records(&all, 341), &[]));
    let none = WarningKind::ExtraBytesNotRead {
        count: 5_464,
        carried_as: None,
    };
    assert_eq!(kinds(&read), [none]);
    let told = read.warnings()[0].to_string();
    assert!(
        told.ends_with(
            "and the points hold no byte of them: a copy of the file leaves out their descriptors"
        ),
        "{told}"
    );

    let name = b"extrabytes_5461";
    all[MAX_DESCRIPTORS + 1][4..4 + name.len()].copy_from_slice(name);
    let read = open(file(all.len(), &records(&all, 341), &[]));
    assert_eq!(kinds(&read), [not_read(5_464, "extrabytes_5461_")]);
}

/// A copy has the records of the header and the points of its source to the
/// byte, wherever its descriptors are cut, and reads the same.
#[test]
fn a_copy_keeps_every_record() {
    let count = 9_000;
    for each in [341, 100] {
        let mut made = records(&descriptors(count), each);
        // Another record among them stays where it is.
        let mut other = record(false, b"other");
        other[18] = 77;
        made.insert(3, other);
        let data = file(count, &made, &[]);
        let input = Input::of(open(data.clone()), &Selection::all());
        assert_eq!(kinds(&input.file), [not_read(count, "extrabytes_5461")]);
        let (out, told) = input.write(&LAS);
        assert_eq!(told, []);
        assert!(header_records(&out) == header_records(&data), "{each}");
        assert!(point_bytes(&out) == point_bytes(&data), "{each}");
        assert_eq!(out[24..26], [1, 4]);
        let again = Input::of(open(out), &Selection::all());
        assert_eq!(kinds(&again.file), kinds(&input.file));
        assert_eq!(again.cloud.schema(), input.cloud.schema());
        assert!(again.cloud.columns() == input.cloud.columns());
    }
    // Beyond what a LAZ file may carry (D48), as before.
    let input = Input::of(
        open(file(count, &records(&descriptors(count), 341), &[])),
        &Selection::all(),
    );
    let refused = input.plan(&LAZ).unwrap_err().to_string();
    assert!(refused.contains("write a LAS file"), "{refused}");
}

/// Of an attribute that a stage wrote, a copy says no minimum, maximum and
/// no-data value any more; it keeps those of the others.
#[test]
fn a_copy_forgets_the_range_of_changed_values() {
    let count = 6_000;
    for in_extended in [false, true] {
        let mut all = descriptors(count);
        // One without bytes, which makes no attribute.
        let mut none = descriptor(count);
        none[2] = 0;
        none[3] = 0;
        all.insert(1, none);
        let data = if in_extended {
            // The first alone are read of a record that is too long.
            file(
                count,
                &[],
                &[
                    record(true, all[..100].concat().as_slice()),
                    record(true, all[100..].concat().as_slice()),
                ],
            )
        } else {
            file(count, &records(&all, 341), &[])
        };
        let input = Input::of(open(data.clone()), &Selection::all());
        let names = [2, 5_000].map(|at| {
            extra(input.cloud.schema())
                .get(at)
                .map(|a| a.name().to_owned())
        });
        let names: Vec<String> = names.into_iter().flatten().collect();
        let content = |changed| {
            LasPlan::new(
                &LAS,
                &LasContent {
                    location: &Location::Local("out.las".into()),
                    schema: input.cloud.schema(),
                    crs: None,
                    header: &input.header,
                    source: Some(Arc::clone(input.file.source())),
                    extended_source: true,
                    single_source: true,
                    timed_sources: &timed(&input.file),
                    most_points: None,
                    changed,
                },
            )
            .unwrap()
        };
        let same = write(&content(&[]), &input.cloud);
        let other = write(&content(&names), &input.cloud);
        assert_eq!(same.len(), other.len());
        let differ: Vec<usize> = (0..same.len()).filter(|&i| same[i] != other[i]).collect();
        // The options and the 72 bytes of each.
        assert_eq!(differ.len(), 73 * names.len(), "{in_extended}");
        for own in differ.chunks(73) {
            assert_eq!(other[own[0]], same[own[0]] & !7);
            assert_eq!(own[1] - own[0], 37);
            assert!(own[1..].iter().all(|&i| other[i] == 0));
            let name = String::from_utf8_lossy(&other[own[0] + 1..own[0] + 33]);
            assert!(
                names.iter().any(|n| name.trim_end_matches('\0') == n),
                "{name}"
            );
        }
    }
}

/// The points of `input` with these attributes in the place of its extra
/// bytes, every value 0.
fn changed(input: &Input, attributes: Vec<Attribute>) -> Input {
    let old = input.cloud.schema();
    let [x, y, z] = old.coordinates();
    let mut schema = Schema::new(x, y, z);
    let canonical = old.attributes().len() - extra(old).len();
    for a in old.attributes()[3..canonical].iter().chain(&attributes) {
        schema.push(a.clone()).unwrap();
    }
    for f in old.flags() {
        schema.add_flag(f).unwrap();
    }
    Input {
        cloud: PointCloud::new(schema, POINTS),
        crs: None,
        header: input.header.clone(),
        file: open(file_of(
            input.file.header().point_format().id(),
            0,
            &[],
            &[],
        )),
    }
}

/// The descriptors of a file, one after the other.
fn held(data: Vec<u8>) -> Vec<Descriptor> {
    let file = open(data);
    let own = file.records().iter().filter(|r| r.is("LASF_Spec", 4));
    own.flat_map(|r| r.payload.bytes().unwrap().as_chunks::<192>().0)
        .copied()
        .collect()
}

/// When a stage removes or adds attributes, the descriptors that were not read
/// follow those that are written, as their bytes follow: they describe the
/// same bytes still. Without those bytes they are left out.
#[test]
fn stages_that_change_the_attributes_of_such_a_file() {
    let count = 6_000;
    let all = descriptors(count);
    let input = Input::of(
        open(file(count, &records(&all, 341), &[])),
        &Selection::all(),
    );
    let own = extra(input.cloud.schema()).to_vec();
    let rest = &all[MAX_DESCRIPTORS..];

    // The first removed: one more descriptor is read of what is written.
    let less = changed(&input, own[1..].to_vec());
    let (out, told) = less.write(&LAS);
    assert_eq!(told, []);
    let written = held(out.clone());
    assert_eq!(written.len(), count - 1);
    assert!(written[MAX_DESCRIPTORS - 1..] == *rest);
    assert_eq!(kinds(&open(out)), [not_read(count - 1, "extrabytes_5461")]);

    // One added, which the bytes without name come after. It is the first that
    // no reader of this limit finds, and the plan says so.
    let added = Attribute::new("new", StorageType::U8, Scaling::IDENTITY, "");
    let more = changed(&input, [&own[..], &[added]].concat());
    let (out, told) = more.write(&LAS);
    assert_eq!(told, [not_read(count + 1, "extrabytes_5461")]);
    let written = held(out);
    assert_eq!(written.len(), count + 1);
    assert_eq!(written[MAX_DESCRIPTORS][4..7], *b"new");
    assert!(written[MAX_DESCRIPTORS + 1..] == *rest);

    // The bytes removed, and their descriptors with them.
    let (out, told) = changed(&input, own[..MAX_DESCRIPTORS].to_vec()).write(&LAS);
    assert_eq!(told, []);
    assert_eq!(held(out).len(), MAX_DESCRIPTORS);

    // One added under a name that was not read is refused, and says why.
    let hidden = Attribute::new("d5990", StorageType::U8, Scaling::IDENTITY, "");
    let refused = changed(&input, [&own[1..], &[hidden]].concat());
    let refused = refused.plan(&LAS).unwrap_err().to_string();
    assert!(
        refused.contains("'d5990'") && refused.contains("after the first 5461"),
        "{refused}"
    );
}

/// An extended record of descriptors that is too long to be read is copied
/// too, and what follows it is not taken for its own: its descriptors would
/// name the wrong bytes.
#[test]
fn an_extended_record_that_was_not_read() {
    let all = descriptors(MAX_DESCRIPTORS + 1);
    let not_listed = |index: u32, count: usize| WarningKind::RecordNotRead {
        index,
        length: 192 * count as u64,
    };
    // Alone, and between two that are read.
    let long = record(true, &all.concat());
    let small = |i: usize| record(true, &all[i]);
    for (extended, index, names) in [
        (vec![long.clone()], 0, vec!["extrabytes_0"]),
        (
            vec![small(0), long, small(1)],
            1,
            vec!["d0", "extrabytes_1"],
        ),
    ] {
        let data = file(40, &[], &extended);
        let input = Input::of(open(data.clone()), &Selection::all());
        assert_eq!(kinds(&input.file), [not_listed(index, all.len())]);
        let found: Vec<_> = extra(input.cloud.schema())
            .iter()
            .map(|a| a.name())
            .collect();
        assert_eq!(found, names);
        let (out, told) = input.write(&LAS);
        assert_eq!(told, []);
        assert!(out[HEADER..] == data[HEADER..], "{names:?}");

        // With another attribute they would describe the wrong bytes.
        let added = Attribute::new("new", StorageType::U8, Scaling::IDENTITY, "");
        let own = extra(input.cloud.schema()).to_vec();
        let (out, told) = changed(&input, [&own[..], &[added]].concat()).write(&LAS);
        assert_eq!(
            told,
            [WarningKind::ExtraBytesNotWritten {
                merged: false,
                names: vec![],
                count: 0,
                record: true
            }]
        );
        assert_eq!(open(out).header().number_of_evlrs(), 0);
    }
}

/// Descriptors that were not read make a file LAS 1.4 also when they are the
/// only ones written, in the point formats of older versions, and are told of
/// in an older version (D64).
#[test]
fn unread_descriptors_alone_need_las_1_4() {
    let all = descriptors(5_500);
    let source = file_of(1, all.len(), &records(&all, 341), &[]);
    let input = Input::of(open(source), &Selection::all());
    let own = extra(input.cloud.schema());
    let rest = changed(&input, own[MAX_DESCRIPTORS..].to_vec());
    let (out, told) = rest.write(&LAS);
    assert_eq!(told, []);
    assert_eq!((out[24], out[25], out[104]), (1, 4, 1));
    assert!(held(out) == all[MAX_DESCRIPTORS..]);

    let old = LasOptions {
        version: Some(2),
        ..LAS
    };
    let (out, told) = rest.write(&old);
    assert_eq!(told, [WarningKind::ExtraBytesInOldVersion { version: 2 }]);
    assert_eq!(out[25], 2);
}

/// Files merged into one, of which the first has descriptors that were not
/// read: those are left out, since the others may differ in them, as here,
/// where nothing that was read tells the files apart; every byte stays, each
/// file's own (D174).
#[test]
fn merged_files_keep_the_bytes_and_drop_the_names() {
    let all = descriptors(MAX_DESCRIPTORS + 60);
    let mut swapped = all.clone();
    swapped.swap(5_490, 5_504);
    let count = all.len();
    let ordinary = |d: &[Descriptor]| file(count, &records(d, 341), &[]);
    let extended = |d: &[Descriptor]| file(count, &[], &[record(true, &d.concat())]);
    let names: Vec<String> = (MAX_DESCRIPTORS..)
        .take(8)
        .map(|i| format!("d{i}"))
        .collect();
    let lost = |count: u64, record: bool| WarningKind::ExtraBytesNotWritten {
        merged: true,
        names: if count > 0 { names.clone() } else { vec![] },
        count,
        record,
    };
    for (first, second, told, kept) in [
        (
            ordinary(&all),
            ordinary(&swapped),
            vec![lost(60, false)],
            5_461,
        ),
        // Of one of the two only: the other has no descriptor there.
        (
            ordinary(&all),
            ordinary(&all[..MAX_DESCRIPTORS]),
            vec![lost(60, false)],
            5_461,
        ),
        // The first: there is nothing to leave out.
        (
            ordinary(&all[..MAX_DESCRIPTORS]),
            ordinary(&all),
            vec![],
            5_461,
        ),
        (extended(&all), extended(&swapped), vec![lost(0, true)], 0),
    ] {
        let sources = [first, second].map(|data| {
            let points: Vec<Vec<u8>> = point_bytes(&data).iter().map(|b| b.to_vec()).collect();
            (Input::of(open(data), &Selection::all()), points)
        });
        let (one, two) = (&sources[0].0, &sources[1].0);
        let names = |i: &Input| -> Vec<_> {
            let of = |a: &Attribute| (a.name().to_owned(), a.storage(), a.scaling());
            i.cloud.schema().attributes().iter().map(of).collect()
        };
        assert_eq!(names(one), names(two));
        let plan = LasPlan::new(
            &LAS,
            &LasContent {
                location: &Location::Local("out.las".into()),
                schema: one.cloud.schema(),
                crs: None,
                header: &one.header,
                source: Some(Arc::clone(one.file.source())),
                extended_source: true,
                single_source: false,
                timed_sources: &timed(&one.file),
                most_points: None,
                changed: &[],
            },
        )
        .unwrap();
        let kinds: Vec<_> = plan.warnings().iter().map(|w| w.kind.clone()).collect();
        assert_eq!(kinds, told);
        for (input, points) in &sources {
            // In the schema of the first (DM-9), whose descriptions alone may
            // be others.
            let mut cloud = PointCloud::from_columns(
                one.cloud.schema().clone(),
                input.cloud.columns().to_vec(),
                input.cloud.flags().to_vec(),
            )
            .unwrap();
            *cloud.header_mut() = input.header.clone();
            let out = write(&plan, &cloud);
            assert!(point_bytes(&out) == *points);
            assert_eq!(held(out.clone()).len(), kept);
            let read = open(out);
            assert_eq!(read.header().number_of_evlrs(), 0);
            let last = extra(read.schema()).last().unwrap();
            assert_eq!(last.name(), format!("extrabytes_{kept}"));
            assert_eq!(last.storage().size(), count - kept);
        }
    }
    let told = |kind| lasr_io::Warning {
        location: Location::Local("out.las".into()),
        kind,
    };
    let told = |kind| told(kind).to_string();
    assert_eq!(
        told(lost(60, false)),
        "out.las: extra-bytes attributes lose their names: 60 of its first source ('d5461', \
         'd5462', 'd5463', 'd5464', 'd5465', 'd5466', 'd5467', 'd5468', ...). Their values are \
         kept as bytes without a descriptor, since its points come from several sources, which \
         may differ in attributes whose descriptors were not read"
    );
    assert!(told(lost(0, true)).contains("those of an extended record of its first source"));
}
