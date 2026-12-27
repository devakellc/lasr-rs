//! What chunks do for each other with the units that they share.

use std::collections::BTreeSet;

use lasrust_core::{Column, PointCloud, Scaling, Schema};

use super::Beside;
use super::shared::{Claim, Part, Shared, Turn};
use crate::runner::Error;

/// A part of `n` points with X alone, beginning at a record.
fn part(first: u64, n: usize) -> Part {
    let xyz = || Column::from(vec![0i32; n]);
    let schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
    let points = PointCloud::from_columns(schema, vec![xyz(), xyz(), xyz()], vec![0; n]).unwrap();
    Part {
        first,
        points,
        found: Default::default(),
    }
}

const ROOM: u64 = 1 << 20;

fn shared(most: u64, chunks: &[usize], is_remote: bool, is_serial: bool) -> Shared {
    let shared = Shared::new(most);
    let places: BTreeSet<usize> = chunks.iter().copied().collect();
    shared.add(0, places, is_remote, is_serial);
    shared
}

/// Asks, and gives up instead of waiting.
fn ask(shared: &Shared, place: usize) -> Result<Turn<'_>, Error> {
    shared.ask(0, place, |_| true, || Err(Error::Misused("it waits")))
}

fn claim(shared: &Shared, place: usize) -> Claim<'_> {
    match ask(shared, place) {
        Ok(Turn::Claimed(claim)) => claim,
        _ => panic!("no claim for {place}"),
    }
}

/// The first records of the parts that are ready.
fn ready(shared: &Shared, place: usize) -> Vec<u64> {
    match ask(shared, place) {
        Ok(Turn::Ready(parts)) => parts.iter().map(|part| part.first).collect(),
        _ => panic!("not ready for {place}"),
    }
}

fn waits(shared: &Shared, place: usize) -> bool {
    ask(shared, place).is_err()
}

/// Gives every batch, with a part for each of the others, the last batch first.
fn decode(claim: Claim<'_>, batches: u64, points: usize) {
    for batch in (0..batches).rev() {
        claim.gives();
        for place in claim.others() {
            claim.put(place, part(batch, points));
        }
        claim.is_done();
    }
    claim.is_all();
}

#[test]
fn one_decodes_for_all() {
    let shared = shared(ROOM, &[1, 2, 5], false, false);
    let first = claim(&shared, 2);
    assert_eq!(first.others(), [1, 5]);
    // Whether before or after, since one job waits for nothing.
    assert!(waits(&shared, 1) && waits(&shared, 5));
    decode(first, 3, 10);
    shared.leave(0, 2);
    for place in [1, 5] {
        assert_eq!(ready(&shared, place), [0, 1, 2]);
        shared.leave(0, place);
    }
    assert!(shared.is_empty());
}

#[test]
fn a_piece_that_is_not_whole_goes_to_the_next() {
    for is_given in [false, true] {
        let shared = shared(ROOM, &[0, 1, 2], false, false);
        let first = claim(&shared, 0);
        first.gives();
        first.put(1, part(0, 5));
        first.is_done();
        if is_given {
            // A batch whose job failed.
            first.gives();
            first.is_all();
        }
        drop(first);
        shared.leave(0, 0);
        let second = claim(&shared, 1);
        assert_eq!(second.others(), [2]);
        decode(second, 1, 5);
        shared.leave(0, 1);
        assert_eq!(ready(&shared, 2), [0]);
        shared.leave(0, 2);
        assert!(shared.is_empty());
    }
}

/// What does not fit is taken from the last chunks, which decode again.
#[test]
fn the_first_chunks_have_the_room() {
    // Three columns and the flags: 13 bytes a point, and 1024 for each part.
    let one = 1000 * 13 + 1024;
    let shared = shared(2 * one, &[0, 1, 2, 3], false, false);
    let first = claim(&shared, 0);
    first.gives();
    for place in [3, 2, 1] {
        assert!(first.has_room(place));
        first.put(place, part(0, 1000));
    }
    assert!(!first.has_room(4) && first.has_room(1));
    // Nothing more comes to one that lost a part, also when there is room again.
    shared.leave(0, 1);
    first.put(3, part(1, 1));
    first.is_done();
    first.is_all();
    drop(first);
    shared.leave(0, 0);
    assert!(ready(&shared, 1).is_empty());
    assert_eq!(ready(&shared, 2), [0]);
    let again = claim(&shared, 3);
    assert!(again.others().is_empty());
    decode(again, 1, 1);
    for place in [1, 2, 3] {
        shared.leave(0, place);
    }
    assert!(shared.is_empty());
}

/// A chunk whose own points do not fit, or that was refused, has none that wait: it
/// would get them twice from the next that decodes for it.
#[test]
fn a_chunk_gets_no_part_twice() {
    let shared = shared(1000 * 13 + 1024, &[0, 1, 2, 3], false, false);
    let first = claim(&shared, 0);
    first.gives();
    first.put(2, part(0, 900));
    first.put(2, part(1, 900));
    first.refuse(1);
    first.refuse(3);
    first.put(3, part(2, 1));
    first.is_done();
    first.is_all();
    drop(first);
    shared.leave(0, 0);
    let second = claim(&shared, 1);
    assert_eq!(second.others(), [2, 3]);
    decode(second, 1, 1);
    for place in [2, 3] {
        assert_eq!(ready(&shared, place), [0]);
        shared.leave(0, place);
    }
    shared.leave(0, 1);
    assert!(shared.is_empty());
}

#[test]
fn a_chunk_that_is_refused_or_reads_other_attributes_decodes_itself() {
    let shared = shared(ROOM, &[0, 1, 2], false, false);
    let turn = shared.ask(0, 0, |other| other != 2, || Ok(()));
    let Ok(Turn::Claimed(first)) = turn else {
        panic!("no claim")
    };
    assert_eq!(first.others(), [1]);
    first.refuse(1);
    decode(first, 1, 1);
    shared.leave(0, 0);
    let second = claim(&shared, 1);
    // One that ends is decoded for no more.
    shared.leave(0, 2);
    assert!(second.others().is_empty());
    decode(second, 1, 1);
    shared.leave(0, 1);
    assert!(shared.is_empty());
}

/// No chunk waits for a later one that may itself wait: for the network until the
/// bytes are here, or, with a piece of many jobs, for its turn in an output.
#[test]
fn no_chunk_waits_for_a_later_one_that_may_wait() {
    for case in 0..8 {
        let [is_remote, is_serial, has_bytes] = [1, 2, 4].map(|bit| case & bit != 0);
        let shared = shared(ROOM, &[0, 1, 2, 3], is_remote, is_serial);
        // The bytes are asked for in the place of the first. When it ends, before it
        // asked, nobody waits for it any more.
        assert!(!is_remote || waits(&shared, 2));
        shared.leave(0, 0);
        let later = claim(&shared, 2);
        if has_bytes {
            later.has_bytes();
        }
        assert!(waits(&shared, 3));
        let first = ask(&shared, 1);
        if is_serial || (is_remote && !has_bytes) {
            assert!(matches!(first, Ok(Turn::Alone)), "{case}");
        } else {
            assert!(first.is_err(), "{case}");
        }
        decode(later, 2, 1);
        assert_eq!(ready(&shared, 3), [0, 1]);
    }
}

/// An error of the plan ends a run that keeps going, and one of a chunk does not
/// (EN-44).
#[test]
fn an_error_of_the_plan_is_of_the_run() {
    use crate::reads::ReadError;

    let of_run = super::error_of(ReadError::DepthLimit("a file".into()));
    assert!(matches!(of_run, Error::Run(_)), "{of_run:?}");
    let of_chunk = super::error_of(ReadError::TooManyPoints {
        chunk: "a chunk".into(),
        points: 1e12,
    });
    assert!(matches!(of_chunk, Error::Stage(_)), "{of_chunk:?}");
}

/// EN-24: what the stages take for the points of a chunk grows with them, up to a most.
#[test]
fn what_stages_take_beside_a_chunk() {
    let beside = Beside {
        chunk: 5,
        point: 3,
        at_most: 20,
    };
    assert_eq!([0, 2, 7, u64::MAX].map(|n| beside.of(n)), [5, 11, 25, 25]);
    assert_eq!(beside.most(), 25);
}
