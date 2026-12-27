//! What the chunks of a run decode for each other, where a mistake loses points,
//! gives them twice, or leaves a chunk waiting: batches, indexes, attributes, and
//! chunks that end early. A run that does not end is interrupted, and fails.

use lasrust_engine::run::RunSettings;
use lasrust_engine::runner::OrderedSink;
use serde_json::json;

use super::behave::strips_file;
use super::engine::{Input, Push, Written, keep, pipeline, pool, rows, within};
use super::made::{Kind, directory, index, las, laz_in_chunks, write_in_chunks};
use super::random::{CUBE, las_of, stages, without_table};
use super::whole;

/// The rows as bytes, as [`Push`] gives them.
fn text(expected: &[Vec<super::engine::Row>]) -> Vec<u8> {
    let values = expected.iter().flatten().flatten();
    values.flat_map(|v| v.to_le_bytes()).collect()
}

/// Files that are read in several batches, with an index or without, give every
/// point once, in order, however short the batches are and whatever room there is
/// for the points that wait. Also to an ordered output with hardly any room on a
/// pool of one thread, where the chunk that decodes for others waits for its turn.
#[test]
fn a_piece_in_several_batches_gives_every_point_once() {
    let directory = directory();
    let data = strips_file(600);
    let mut points = 0;
    for (name, has_index) in [("las", false), ("las", true), ("laz", false), ("laz", true)] {
        let path = directory.0.join(format!("{has_index}.{name}"));
        let bytes = match name {
            "las" => data.clone(),
            _ => without_table(laz_in_chunks(&data, 100)),
        };
        std::fs::write(&path, bytes).unwrap();
        if has_index {
            let index = index(&las(data.clone()), ([1000.0, 2000.0, 0.0], 32.0));
            std::fs::write(path.with_extension("lax"), index).unwrap();
        }
        let files = [path.to_str().unwrap().to_owned()];
        let queries = json!({"xmin": [990.0, 991.0, 1012.0], "ymin": vec![1990.0; 3],
            "xmax": [993.0, 1008.0, 1019.0], "ymax": [2020.0, 2004.0, 2020.0],
            "filter": ["-keep_every_nth 3"]});
        for (catalog, reader) in [
            (json!({}), queries),
            (json!({"chunk": 10.0, "buffer": 1.0}), json!({})),
        ] {
            let input = Input::of(pipeline(&files, &catalog, &reader, &stages(true, false)));
            let expected = whole::points(&input, &input.plan());
            points += expected.iter().map(Vec::len).sum::<usize>();
            let expected = text(&expected);
            // Points in a batch, and room for those that wait.
            for (batch, room, threads) in [(1, 1 << 20, 1), (7, 1 << 20, 8), (50, 9000, 1)] {
                let settings = RunSettings {
                    cursor_points: batch,
                    record_bytes: 28 * batch,
                    shared_bytes: room,
                    ..RunSettings::default()
                };
                let mut written = Written::default();
                let sink = OrderedSink::new(&mut written, 1000, None);
                let plan = input.plan();
                let run = within(&plan, &pool(threads), settings, &[&sink], &Push(&sink));
                drop(sink);
                let what = format!("{name} {has_index} {catalog} {batch} {threads}");
                assert!(run.outcome.failed.is_empty(), "{what}");
                assert!(written.0 == expected, "{what}");
            }
        }
    }
    assert!(points > 1000, "{points}");
}

/// Appends an attribute of extra bytes, a 32-bit float, to a LAS file of 28 bytes a
/// point.
fn with_float(data: &[u8], name: &str) -> Vec<u8> {
    let mut vlr = vec![0u8; 54 + 192];
    vlr[2..11].copy_from_slice(b"LASF_Spec");
    vlr[18..20].copy_from_slice(&4u16.to_le_bytes());
    vlr[20..22].copy_from_slice(&192u16.to_le_bytes());
    vlr[54 + 2] = 9;
    vlr[54 + 4..][..name.len()].copy_from_slice(name.as_bytes());
    let mut out = data[..227].to_vec();
    out[96..100].copy_from_slice(&(227 + vlr.len() as u32).to_le_bytes());
    out[100..104].copy_from_slice(&1u32.to_le_bytes());
    out[105..107].copy_from_slice(&32u16.to_le_bytes());
    out.extend(vlr);
    for (i, record) in data[227..].chunks(28).enumerate() {
        out.extend(record);
        out.extend((i as f32 + 0.5).to_le_bytes());
    }
    out
}

/// Two files beside each other, from X = 1000 and from the X given on, 9.9 m each, of
/// which the second has an attribute more and declares this west end.
fn unlike(second: f64, west: f64) -> (Vec<String>, super::made::Directory) {
    let directory = directory();
    let of = |x: f64, west: f64| {
        let at = |i: u32| [x + 0.05 + f64::from(i) * 0.05, 2000.5 + f64::from(i % 9)];
        let points: Vec<_> = (0..198).map(at).collect();
        let east = (x + 9.95).max(west + 1.0);
        let declared = [west, 2000.0, east, 2009.9];
        las_of(&points, [0.01; 2], [1000.0, 2000.0], declared)
    };
    let files = [
        ("a.las", of(1000.0, 1000.0)),
        ("b.las", with_float(&of(second, west), "b")),
    ];
    let path = |(name, bytes): (&str, Vec<u8>)| {
        let path = directory.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    (files.map(path).into(), directory)
}

/// The first chunk reads the second file for its buffer, without the attribute that
/// its own does not have: another whose own file has it cannot take these points.
#[test]
fn chunks_of_other_attributes_do_not_decode_for_each_other() {
    let (files, _directory) = unlike(1010.0, 1010.0);
    for streams in [true, false] {
        let catalog = json!({"chunk": 10.0, "buffer": 2.0});
        let of = pipeline(&files, &catalog, &json!({}), &stages(streams, false));
        let input = Input::of(of);
        let plan = input.plan();
        let schema = |place| {
            let chunk = plan.chunks().get(place).unwrap();
            plan.chunk_schema(&chunk).unwrap().schema.schema().clone()
        };
        assert_ne!(schema(0).attributes().len(), schema(1).attributes().len());
        let expected = whole::points(&input, &plan);
        for threads in [1, 8] {
            let run = keep(&input.plan(), &pool(threads), RunSettings::default());
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            let results = run.outcome.results.into_iter().map(Option::unwrap);
            for (chunk, expected) in results.zip(&expected) {
                let found: Vec<_> = chunk.iter().flat_map(|(_, c)| rows(c)).collect();
                assert!(
                    !found.is_empty() && found == *expected,
                    "{threads} {streams}"
                );
            }
        }
    }
}

/// Points that a chunk owns of a file whose box says that it lies beside, read for
/// the buffer alone, lose the attribute that the others do not have. They are told,
/// and those of the buffer are not among them.
#[test]
fn points_that_lose_an_attribute_are_told() {
    // From X = 1005.05 on, and it says from 1011 on.
    let (files, _directory) = unlike(1005.0, 1011.0);
    let of_first = (0..198).filter(|i| 1005.05 + f64::from(*i) * 0.05 < 1010.0 - 1e-9);
    let of_first = of_first.count() as u64;
    let catalog = json!({"chunk": 10.0, "buffer": 2.0});
    let input = Input::of(pipeline(&files, &catalog, &json!({}), &stages(true, false)));
    for threads in [1, 8] {
        let run = keep(&input.plan(), &pool(threads), RunSettings::default());
        assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
        let stripped: Vec<_> = run.strays.iter().map(|(s, n)| (*s, n.stripped)).collect();
        assert_eq!(stripped, [(1, of_first)], "{threads}");
    }
}

/// An index that leaves out some points gives a chunk no other points when another
/// decodes for it: what is lost does not depend on who decodes (EN-40).
#[test]
fn what_an_index_leaves_out_does_not_depend_on_who_decodes() {
    let directory = directory();
    let data = strips_file(3000);
    let mut elsewhere = data.clone();
    // The last hundred points of the second query, and those behind them up to the
    // end of their cells, at X = 1008: the index puts them into a far corner that no
    // chunk asks for. A gap between others would be read with them.
    let (from, to) = (1500usize, 1800);
    let last = data.len() - 28;
    for record in from..to {
        elsewhere.copy_within(last..last + 8, 227 + 28 * record);
    }
    let index = index(&las(elsewhere), ([1000.0, 2000.0, 0.0], 32.0));
    let queries = json!({"xmin": [991.0, 1000.0], "ymin": vec![1990.0; 2],
        "xmax": [996.0, 1006.0], "ymax": vec![2020.0; 2]});
    for (name, bytes) in [
        ("table", laz_in_chunks(&data, 5000)),
        ("none", without_table(laz_in_chunks(&data, 5000))),
    ] {
        let path = directory.0.join(format!("{name}.laz"));
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(path.with_extension("lax"), &index).unwrap();
        let files = [path.to_str().unwrap().to_owned()];
        let of = pipeline(&files, &json!({}), &queries, &stages(true, false));
        let input = Input::of(of);
        let all: Vec<_> = whole::points(&input, &input.plan());
        let all: Vec<_> = all.iter().map(Vec::len).collect();
        for (shared_bytes, threads) in [(0, 1), (1 << 20, 1), (1 << 20, 8)] {
            let settings = RunSettings {
                shared_bytes,
                ..RunSettings::default()
            };
            let run = keep(&input.plan(), &pool(threads), settings);
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            let results = run.outcome.results.iter().flatten();
            let found = results.map(|c| c.iter().map(|(_, c)| c.len()).sum::<usize>());
            let found: Vec<_> = found.collect();
            assert_eq!(
                found,
                [all[0], all[1] - 100],
                "{name} {shared_bytes} {threads}"
            );
        }
    }
}

/// The points outside a box, of a file that every chunk decodes whole, count once,
/// and those beyond it by less than half a step do not (DM-24).
#[test]
fn strays_of_a_unit_are_counted_once() {
    let directory = directory();
    let at = |x: f64| (0..200).map(move |i| [x + f64::from(i) * 0.05, 1995.0 + f64::from(i % 7)]);
    // The last forty points of the first lie outside; the box of the second is 0.4
    // steps too small.
    let declared = [
        [990.0, 1995.0, 997.99, 2001.0],
        [1000.004, 1995.004, 1009.946, 2000.996],
    ];
    for (kind, has_table) in [(Kind::Las, true), (Kind::Laz, true), (Kind::Laz, false)] {
        let mut paths = Vec::new();
        for (x, declared) in [990.0, 1000.0].into_iter().zip(declared) {
            let points: Vec<_> = at(x).collect();
            let data = las_of(&points, [0.01; 2], [1000.0, 2000.0], declared);
            let name = format!("{kind:?}{has_table}{x}");
            let path = write_in_chunks(&directory, &name, &data, kind, CUBE, Some(300));
            if !has_table {
                std::fs::write(&path, without_table(std::fs::read(&path).unwrap())).unwrap();
            }
            paths.push(path.to_str().unwrap().to_owned());
        }
        let catalog = json!({"buffer": 5.0});
        let input = Input::of(pipeline(&paths, &catalog, &json!({}), &stages(true, false)));
        for (threads, shared_bytes) in [(1, 0), (8, 0), (1, 1 << 20), (8, 1 << 20)] {
            let settings = RunSettings {
                cursor_points: 30,
                shared_bytes,
                ..RunSettings::default()
            };
            let run = keep(&input.plan(), &pool(threads), settings);
            assert!(run.outcome.error.is_none(), "{:?}", run.outcome.error);
            // Without room, each was decoded by both.
            let is_twice = run.decoded.points >= 600;
            assert!(shared_bytes > 0 || is_twice, "{:?}", run.decoded);
            let outside: Vec<_> = run.strays.iter().map(|(s, n)| (*s, n.outside)).collect();
            assert_eq!(
                outside,
                [(0, 40)],
                "{kind:?} {has_table} {threads} {shared_bytes}"
            );
        }
    }
}

/// A chunk that fails before it asks for its units, the first of those that need
/// them, leaves nobody waiting for it.
#[cfg(feature = "remote")]
#[test]
fn a_chunk_that_ends_early_leaves_nobody_waiting() {
    use lasrust_core::PointCloud;
    use lasrust_engine::run::{RunningChunk, Stages};
    use lasrust_engine::runner::Error;

    /// The first chunks fail as they begin.
    struct Fails;

    impl Stages for Fails {
        type State = usize;
        type Part = usize;
        type Output = usize;

        fn begin(&self, chunk: &RunningChunk<'_>) -> Result<usize, Error> {
            if chunk.plan().place() < 2 {
                return Err(Error::Stage("no begin".into()));
            }
            Ok(0)
        }

        fn points(&self, _: &RunningChunk<'_>, _: u64, points: PointCloud) -> Result<usize, Error> {
            Ok(points.len())
        }

        fn take(&self, _: &RunningChunk<'_>, all: &mut usize, part: usize) -> Result<(), Error> {
            *all += part;
            Ok(())
        }

        fn end(&self, _: &RunningChunk<'_>, all: usize) -> Result<usize, Error> {
            Ok(all)
        }
    }

    let server = super::server::Server::start();
    let queries = json!({"xmin": vec![990.0; 5], "ymin": vec![1990.0; 5],
        "xmax": vec![1020.0; 5], "ymax": vec![2020.0; 5]});
    let data = strips_file(600);
    let laz = laz_in_chunks(&data, 200);
    for (name, bytes) in [
        ("/a.las", data),
        ("/b.laz", laz.clone()),
        ("/c.laz", without_table(laz)),
    ] {
        server.put(name, bytes);
        let files = [server.url(name)];
        let input = Input::of(pipeline(&files, &json!({}), &queries, &stages(true, false)));
        for threads in [1, 4] {
            let settings = RunSettings::default();
            let run = within(&input.plan(), &pool(threads), settings, &[], &Fails);
            let expected = [None, None, Some(600), Some(600), Some(600)];
            assert_eq!(run.outcome.results, expected, "{name}");
        }
    }
}
