//! What a source learns of its object when it makes no request: its read joined
//! one on its way, or was served from what is kept (IO-11). It is what an
//! answer of its own would have said.

use super::*;
use crate::{ByteSources, Catalog};

/// As many bytes as the catalog asks for first (IO-33).
const HEAD: Range<u64> = 0..65536;

/// A new source of `url`, as [`ByteSources::open`] makes one, or of an object
/// of S3 of that name, whose requests are not signed here.
fn new_source(rig: &Rig, path: &str, of_s3: bool) -> Arc<dyn ByteSource> {
    let url = Url::parse(&rig.server.url(path)).unwrap();
    let mut object = Object::new(url.clone());
    object.name.of_s3 = of_s3;
    Arc::new(ScheduledObject {
        scheduler: Arc::clone(&rig.scheduler),
        location: Location::Http(url),
        object: Arc::new(object),
    })
}

fn is_redirected(source: &Arc<dyn ByteSource>) -> bool {
    scheduled(source).unwrap().1.was_redirected()
}

/// Reads `asked` of `path` as metadata by a source of its own, its request held
/// by the server; what the reads that come join until the batch is dropped. The
/// first request to `/go` lets the answer go.
fn hold(rig: &Rig, path: &str, asked: Asked, of_s3: bool) -> Batch {
    rig.server.put("/go", "go");
    rig.server.faults("/go", [Fault::Hold(2)]);
    let before = rig.server.seen().len();
    let batch = Batch::new([BatchRead {
        source: new_source(rig, path, of_s3),
        asked,
        kind: ReadKind::Metadata,
    }]);
    wait_for("the request", || rig.server.seen().len() == before + 1);
    batch
}

fn let_go(rig: &Rig) {
    let go = within(&rig.read_all(&["/go".to_string()]));
    assert!(go.iter().all(Result::is_ok));
}

/// The length and the redirect, by a range and by the whole object, for a URL
/// and for an object of S3, whether the read joined a request or was served
/// from what is kept.
#[test]
fn a_source_learns_from_the_request_of_another() {
    for of_s3 in [false, true] {
        for asked in [Asked::Range(0..100), Asked::Whole { most: 1000 }] {
            let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
            rig.server.put("/there", pattern(500, 0));
            let to = rig.server.url("/there");
            rig.server.faults("/a", [Fault::Redirect(302, to)]);
            rig.server.faults("/there", [Fault::Hold(2)]);
            rig.server.put("/go", "go");
            rig.server.faults("/go", [Fault::Hold(2)]);
            let read = |source: &Arc<dyn ByteSource>| {
                Batch::new([BatchRead {
                    source: Arc::clone(source),
                    asked: asked.clone(),
                    kind: ReadKind::Metadata,
                }])
            };
            let [first, joined, late] = [(); 3].map(|()| new_source(&rig, "/a", of_s3));
            let batch = read(&first);
            wait_for("the request", || rig.server.seen().len() == 2);
            let other = read(&joined);
            assert_eq!(rig.scheduler.metadata_waiting(), 2);
            assert_eq!(joined.length(), None);
            let_go(&rig);
            for batch in [batch, other] {
                assert!(within(&background(move || batch.map(|(_, r)| r).next())).is_some());
            }
            let kept = read(&late);
            assert!(within(&background(move || kept.map(|(_, r)| r).next())).is_some());
            for source in [&first, &joined, &late] {
                assert_eq!(source.length(), Some(500));
                assert!(is_redirected(source));
            }
            assert_eq!(rig.server.seen().len(), 3, "one request, its redirect, /go");
        }
    }
}

/// What a catalog says of a file, or why there is none.
fn catalog(sources: &ByteSources, location: &Location) -> String {
    match Catalog::build_with_records(std::slice::from_ref(location), sources) {
        Ok(catalog) => format!("{:?} {:?}", catalog.sources(), catalog.warnings()),
        Err(error) => error.to_string(),
    }
}

/// Files, whole and cut short, that a catalog reads while their first bytes
/// are on their way for a source that goes meanwhile, or when they are kept:
/// it says the same as of a file that nobody asked for before (IO-44). The
/// file that is longer than what is asked for first can be served from what is
/// kept.
#[test]
fn a_catalog_says_the_same_of_a_file_whose_header_it_joined() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/");
    let (mut refused, mut told) = (Vec::new(), Vec::new());
    for (name, cut) in [
        ("data/synthetic/formats/las1.2_pdrf0.las", 100),
        ("data/synthetic/pdrf6/dataset.las", 1000),
        ("data/synthetic/pdrf6/dataset.laz", 1000),
        ("data/synthetic/pdrf6/dataset.copc.laz", 100),
        ("golden/copc/made/pages.copc.laz", 100),
    ] {
        let bytes = std::fs::read(format!("{root}{name}")).unwrap();
        for bytes in [&bytes[..], &bytes[..bytes.len() - cut]] {
            let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
            let extension = name.split_once('.').unwrap().1;
            let path = format!("/a.{extension}");
            rig.server.put(&path, bytes);
            let sources = Arc::new(ByteSources::with_scheduler(Arc::clone(&rig.scheduler)));
            let location = Location::parse(&rig.server.url(&path)).unwrap();
            let build = |sources: &Arc<ByteSources>| {
                let (sources, location) = (Arc::clone(sources), location.clone());
                background(move || catalog(&sources, &location))
            };
            let alone = within(&build(&sources));
            let requests = rig.server.seen().len();
            if alone.starts_with("cannot read") {
                refused.push(name);
            }
            if alone.contains("LazCutShort") {
                told.push((name, bytes.len()));
            }

            rig.server.faults(&path, [Fault::Hold(2)]);
            let first = hold(&rig, &path, Asked::Range(HEAD), false);
            let before = rig.server.seen().len();
            let joined = build(&sources);
            wait_for("the catalog to join", || {
                rig.scheduler.metadata_waiting() == 2
            });
            drop(first);
            assert_eq!(rig.scheduler.metadata_waiting(), 1);
            assert_eq!(rig.server.seen().len(), before);
            let_go(&rig);
            assert_eq!(within(&joined), alone, "{name}, {} bytes", bytes.len());
            // One of its requests is that of the other, and one is /go.
            assert_eq!(rig.server.seen().len(), before + requests);

            let first = new_source(&rig, &path, false);
            let kept = background(move || first.read_metadata(HEAD).map(|b| b.len() as u64));
            let kept = within(&kept).unwrap();
            let before = rig.server.seen().len();
            assert_eq!(within(&build(&sources)), alone, "{name}, kept");
            let saved = usize::from(kept == HEAD.end);
            assert_eq!(rig.server.seen().len(), before + requests - saved);
        }
    }
    // All but the LAZ file, which gets a warning (D178).
    assert_eq!(refused.len(), 4, "{refused:?}");
    let laz = "data/synthetic/pdrf6/dataset.laz";
    let cut = std::fs::metadata(format!("{root}{laz}")).unwrap().len() as usize - 1000;
    assert_eq!(told, [(laz, cut)]);
}

/// A source that knows the length of its object asks for itself: it does not
/// join the request of one that does not know it, nor take what is kept of an
/// object of another length, and what arrives takes the place of that (IO-1).
#[test]
fn an_object_that_changed_is_asked_for_again() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(500, 0));
    let old = new_source(&rig, "/a", false);
    assert_eq!(old.read_metadata(0..10).unwrap(), pattern(10, 0));
    rig.server.put("/a", pattern(600, 1));
    let new = new_source(&rig, "/a", false);
    new.read(590..600).unwrap();
    assert_eq!(new.read_metadata(0..10).unwrap(), pattern(10, 1));
    // The next takes what is kept now; the old one is told.
    let next = new_source(&rig, "/a", false);
    assert_eq!(next.read_metadata(0..10).unwrap(), pattern(10, 1));
    assert_eq!(next.length(), Some(600));
    assert_eq!(rig.server.seen().len(), 3);
    let error = old.read_metadata(0..10).unwrap_err().to_string();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(rig.server.seen().len(), 4);

    // One in flight, asked for by a source that knows no length.
    rig.server.faults("/a", [Fault::Hold(2)]);
    let _unknown = hold(&rig, "/a", Asked::Range(20..30), false);
    let read = within(&background(move || new.read_metadata(20..30)));
    assert_eq!(read.unwrap(), pattern(600, 1)[20..30]);
    let_go(&rig);
}

/// A whole object whose answer did not say how long it is serves no range: the
/// answer to the range says it.
#[test]
fn a_whole_object_of_unknown_length_serves_no_range() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(500, 0));
    rig.server.faults("/a", [Fault::Unframed(None)]);
    let whole = new_source(&rig, "/a", false);
    assert_eq!(whole.read_all_metadata(1000).unwrap(), pattern(500, 0));
    assert_eq!(whole.length(), None);
    for _ in 0..2 {
        let range = new_source(&rig, "/a", false);
        assert_eq!(range.read_metadata(0..10).unwrap(), pattern(10, 0));
        assert_eq!(range.length(), Some(500));
    }
    assert_eq!(rig.server.seen().len(), 2, "what the range brought is kept");
}

/// A read that joined a request, whose source learned the length by another
/// read while it waited: an answer of another length is an error for it, as one
/// to a request of its own is, and right for the source that knew none (IO-1).
#[test]
fn a_length_learned_while_waiting_is_checked() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(500, 0));
    rig.server.faults("/a", [Fault::Hold(2)]);
    rig.server.put("/go", "go");
    rig.server.faults("/go", [Fault::Hold(2)]);
    let [first, other] = [(); 2].map(|()| new_source(&rig, "/a", false));
    let read = |source: &Arc<dyn ByteSource>| {
        let source = Arc::clone(source);
        Batch::new([BatchRead::range(source, 100..110, ReadKind::Metadata)])
    };
    let asked = read(&first);
    wait_for("the request", || rig.server.seen().len() == 1);
    let joined = read(&other);
    assert_eq!(rig.scheduler.metadata_waiting(), 2);
    assert_eq!(other.read_metadata(0..10).unwrap(), pattern(10, 0));
    assert_eq!(other.length(), Some(500));

    rig.server.put("/a", pattern(600, 1));
    let_go(&rig);
    let [asked, joined] = [asked, joined]
        .map(|batch| within(&background(move || batch.map(|(_, r)| r).next())).unwrap());
    assert_eq!(asked.unwrap(), pattern(600, 1)[100..110]);
    assert_eq!(first.length(), Some(600));
    let error = joined.unwrap_err().to_string();
    let changed = "it was 500 bytes long and is now 600";
    assert!(error.contains(changed), "{error}");
}

/// A whole object whose answer did not say its length, here one cut short,
/// stays beside a range that says it, and gives way to a whole one that does.
#[test]
fn a_whole_object_of_unknown_length_gives_way() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(500, 0));
    rig.server.faults("/a", [Fault::Unframed(Some(100))]);
    let whole = |source: &Arc<dyn ByteSource>| source.read_all_metadata(1000).unwrap();
    let new = || new_source(&rig, "/a", false);
    assert_eq!(whole(&new()), pattern(500, 0)[..100]);
    let knows = new();
    assert_eq!(knows.read_metadata(0..10).unwrap(), pattern(10, 0));
    assert_eq!(knows.length(), Some(500));
    // Nothing tells a source that knows no length.
    assert_eq!(whole(&new()).len(), 100);
    assert_eq!(rig.server.seen().len(), 2);

    for source in [&knows, &knows, &new()] {
        assert_eq!(whole(source), pattern(500, 0));
        assert_eq!(rig.server.seen().len(), 3);
    }
}

/// What is kept of an object of another length is passed over before it is
/// found longer than the read takes: the source's own request answers.
#[test]
fn another_length_is_seen_before_one_too_long() {
    let rig = Rig::new(SchedulerSettings::default(), Jitter::fixed([1.0]));
    rig.server.put("/a", pattern(500, 0));
    let old = new_source(&rig, "/a", false);
    assert_eq!(old.read_metadata(0..10).unwrap(), pattern(10, 0));
    rig.server.put("/a", pattern(600, 1));
    let new = new_source(&rig, "/a", false);
    assert_eq!(new.read_all_metadata(1000).unwrap(), pattern(600, 1));
    // Kept now, and too long for this read of a source that knows no length.
    let short = new_source(&rig, "/a", false).read_all_metadata(550);
    assert!(short.is_err());
    assert_eq!(rig.server.seen().len(), 2);
    // The old object is there again.
    rig.server.put("/a", pattern(500, 0));
    assert_eq!(old.read_all_metadata(550).unwrap(), pattern(500, 0));
    assert_eq!(rig.server.seen().len(), 3);
}
