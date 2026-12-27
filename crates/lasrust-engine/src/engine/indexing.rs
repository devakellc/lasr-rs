//! Makes the indexes of a `write_lax` (ST-37), before the first chunk, so that the run
//! reads with them wherever the stage stands: a run of its own, over files instead of
//! chunks.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;
use std::time::SystemTime;

use lasrust_core::cloud::PointCloud;
use lasrust_io::LocalFile;
use lasrust_io::las::{
    Decoded, LasFile, LaxBuilder, LaxCells, LaxPart, Selected, Selection, Unit, UnitCursor,
};

use super::contract::lock;
use super::{Settings, of_output};
use crate::output::{OutputError, OutputFiles};
use crate::platform::FileId;
use crate::printable;
use crate::reads::indexes::{IndexOf, Indexes, pieces_of};
use crate::reads::{FilePiece, ReadPlan};
use crate::runner::{Chunk, Error, Runner};

/// The points of a batch of a file that is read in one go.
const BATCH: u64 = 1 << 18;

/// The bytes of a point while its piece is decoded and put in a cell: its coordinates
/// and what the decoder holds of it.
const PER_POINT: u64 = 40;

/// The bytes of an index at most, while it is made and written, for each point and in
/// all: the intervals, of which there are no more than points, in vectors that grow,
/// and the bytes of the file made of them.
const INDEX_PER_POINT: u64 = 64;
const INDEX: u64 = 160 << 20;

/// What tells that a file is the one that was looked at first.
#[derive(PartialEq)]
struct Seen {
    length: u64,
    /// With nanoseconds: of the bytes, and of anything else, a name that it was given
    /// among them; on Windows when it was made.
    times: [Option<SystemTime>; 2],
    id: Option<FileId>,
}

impl Seen {
    #[cfg(unix)]
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        // In one call, so that all is of one file.
        let found = std::fs::metadata(path).ok()?;
        let since = Duration::new(
            found.ctime().unsigned_abs(),
            u32::try_from(found.ctime_nsec()).ok()?,
        );
        Some(Self {
            length: found.len(),
            times: [
                found.modified().ok(),
                SystemTime::UNIX_EPOCH.checked_add(since),
            ],
            id: FileId::of(&found),
        })
    }

    #[cfg(not(unix))]
    fn of(path: &Path) -> Option<Self> {
        let found = std::fs::metadata(path).ok()?;
        Some(Self {
            length: found.len(),
            times: [found.modified().ok(), found.created().ok()],
            id: crate::platform::file_id(path),
        })
    }
}

/// A file that is about to be indexed.
struct Opened {
    file: Arc<LasFile>,
    pieces: Arc<[FilePiece]>,
    seen: Seen,
    /// The bytes that a piece takes.
    piece: u64,
}

/// Makes the indexes, several files at once as the memory allows. The first error ends
/// the run also when it goes on after a chunk that failed: what the user asked for of
/// the files would not be there. The files that were done keep their index.
pub(super) fn make(
    plan: &ReadPlan<'_>,
    indexes: &Indexes,
    settings: &Settings<'_>,
    memory: u64,
) -> Result<(), Error> {
    if indexes.files.is_empty() {
        return Ok(());
    }
    let mut runner = Runner::new(settings.pool, memory);
    runner.interrupted = settings.interrupted;
    let opened: Vec<Mutex<Option<Opened>>> =
        indexes.files.iter().map(|_| Mutex::default()).collect();
    let files = settings.files;
    let batches = settings.pool.threads().get() as u64 + 1;
    let outcome = runner.run_asking(
        indexes.files.len(),
        |asked| {
            let of = &indexes.files[asked.place()];
            let file = open(plan, of)?;
            let held = file.file.point_count().saturating_mul(INDEX_PER_POINT);
            let all = batches.min(file.pieces.len() as u64);
            let estimate = (file.piece.saturating_mul(all)).saturating_add(held.min(INDEX));
            *lock(&opened[asked.place()]) = Some(file);
            Ok(estimate)
        },
        &[],
        |chunk| {
            let of = &indexes.files[chunk.place()];
            let file = lock(&opened[chunk.place()]).take();
            let file = file.ok_or(Error::Misused("a file that was not opened"))?;
            index(chunk, of, &file, files, memory)
        },
    );
    // Also after an error: some were replaced, and one that a chunk or the caller holds
    // open would be read as it was.
    for of in &indexes.files {
        plan.replaced(of.source);
    }
    outcome.error.map_or(Ok(()), |failure| Err(failure.error))
}

fn open(plan: &ReadPlan<'_>, of: &IndexOf) -> Result<Opened, Error> {
    let location = plan.catalog().sources()[of.source].location();
    let lasrust_io::Location::Local(path) = location else {
        return Err(Error::Misused("a remote file is indexed"));
    };
    // Before it is opened: a change in between is found at the end.
    let seen = Seen::of(&path.on_disk()).ok_or_else(|| changed(of))?;
    let file = plan.catalog().open(of.source, plan.sources());
    let file = Arc::new(file.map_err(Error::Io)?);
    let pieces = pieces_of(&file).map_err(Error::Io)?;
    let cost = |piece: &FilePiece| {
        let (records, bytes) = (piece.records(), piece.bytes());
        if piece.is_sequential() {
            return BATCH * (PER_POINT + u64::from(file.record_length()));
        }
        let points = records.end.saturating_sub(records.start);
        let bytes = bytes.end.saturating_sub(bytes.start);
        points.saturating_mul(PER_POINT).saturating_add(bytes)
    };
    let piece = pieces.iter().map(cost).max().unwrap_or(0);
    Ok(Opened {
        file,
        pieces,
        seen,
        piece,
    })
}

/// What a file that is not what it was gives.
fn changed(of: &IndexOf) -> Error {
    of_output(OutputError::File {
        doing: "index",
        name: printable(of.output.name()).into_owned(),
        error: std::io::Error::other("the file changed while its points were read"),
    })
}

/// Makes the index of one file and writes it.
fn index(
    chunk: &Chunk<'_>,
    of: &IndexOf,
    opened: &Opened,
    files: &OutputFiles,
    memory: u64,
) -> Result<(), Error> {
    let file = &opened.file;
    let refused = |reason: String| {
        Error::Run(format!("{} cannot be indexed: {reason}", file.location()).into())
    };
    let [xmin, ymin, _, xmax, ymax, _] = file.header().bounds();
    let builder = LaxBuilder::new([xmin, ymin, xmax, ymax]);
    let mut builder = builder.map_err(|fault| refused(fault.to_string()))?;
    let plane = file.select_plane();
    let selected = plane.unwrap_or_else(|| file.select(&Selection::of(<[&str; 0]>::default())));
    let selected = Arc::new(selected);
    match &opened.pieces[..] {
        [piece] if piece.is_sequential() => {
            in_one_go(chunk, file, piece, &selected, &mut builder)?;
        }
        pieces => {
            let most = memory.saturating_sub(INDEX) / opened.piece.max(1);
            let mut left = pieces.iter();
            // Taken up by `part` on the pool, while `add` changes what comes of it.
            let cells = builder.cells();
            chunk.in_order_within(
                usize::try_from(most).unwrap_or(usize::MAX),
                || {
                    let Some(piece) = left.next() else {
                        return Ok(None);
                    };
                    let bytes = file.source().read(piece.bytes()).map_err(Error::Io)?;
                    Ok(Some((piece, bytes)))
                },
                |_, (piece, bytes)| {
                    let points = if file.is_compressed() {
                        let units = piece.units(file).map_err(Error::Io)?;
                        file.decode_units(units, &bytes, &selected)
                    } else {
                        let unit = Unit::chunk(piece.records(), piece.bytes());
                        file.decode(&unit, &bytes, &selected)
                    };
                    let points = points.map_err(Error::Io)?;
                    Ok(part(file, &cells, piece.records().start, &points))
                },
                |_, part| {
                    builder
                        .add(part)
                        .map_err(|fault| refused(fault.to_string()))
                },
            )?;
        }
    }
    let bytes = chunk.compute(|| builder.finish())?;
    let bytes = bytes.map_err(|fault| refused(fault.to_string()))?;
    write(chunk, of, opened, files, &bytes)
}

/// The points of a file that is one unit, batch after batch.
fn in_one_go(
    chunk: &Chunk<'_>,
    file: &Arc<LasFile>,
    piece: &FilePiece,
    selected: &Arc<Selected>,
    builder: &mut LaxBuilder,
) -> Result<(), Error> {
    let own = Unit::chunk(piece.records(), piece.bytes());
    let unit = piece.units(file).map_err(Error::Io)?.first();
    let cursor = UnitCursor::new(
        Arc::clone(file),
        unit.unwrap_or(&own),
        Arc::clone(selected),
        BATCH,
    );
    let mut cursor = cursor.map_err(Error::Io)?;
    let cells = builder.cells();
    let mut first = 0;
    loop {
        let next = chunk.compute(|| -> Result<_, lasrust_io::Error> {
            Ok(match cursor.decode()? {
                Decoded::Batch(batch) => {
                    let points = batch.points.len() as u64;
                    Some(Some((part(file, &cells, first, &batch.points), points)))
                }
                Decoded::NeedsBytes => Some(None),
                Decoded::End => None,
            })
        })?;
        match next.map_err(Error::Io)? {
            None => return Ok(()),
            Some(None) => cursor.fetch().map_err(Error::Io)?,
            Some(Some((part, points))) => {
                first += points;
                let added = builder.add(part);
                added.map_err(|_| Error::Misused("the parts of an index in another order"))?;
            }
        }
    }
}

/// The cells of some points in the order of the file.
fn part(file: &LasFile, cells: &LaxCells, first: u64, points: &PointCloud) -> LaxPart {
    let [x, y, _] = file.schema().coordinates();
    let at = points.x().iter().zip(points.y());
    cells.part(
        first,
        at.map(|(&px, &py)| (x.coordinate(px), y.coordinate(py))),
    )
}

/// Writes the index beside its file, or a copy of the file that holds it, and puts it in
/// its place once all is on the disk and the file is still the one that was read.
fn write(
    chunk: &Chunk<'_>,
    of: &IndexOf,
    opened: &Opened,
    files: &OutputFiles,
    index: &[u8],
) -> Result<(), Error> {
    let failed = |error| {
        of_output(OutputError::File {
            doing: "write",
            name: printable(of.output.name()).into_owned(),
            error,
        })
    };
    let file = &opened.file;
    let mut out = files.create(&of.output).map_err(of_output)?;
    if of.is_embedded {
        let place = file.lax_place().map_err(Error::Io)?;
        file.write_with_lax(&place, index, &mut out, || chunk.check(), failed)?;
    } else {
        out.write_all(index).map_err(failed)?;
    }
    out.flush().map_err(failed)?;
    out.close().map_err(of_output)?;
    if of.is_embedded {
        // The only file of the user that a run replaces: it is read as any other first.
        let made = LocalFile::open(out.path()).map_err(Error::Io)?;
        let made = LasFile::open(Arc::new(made)).map_err(Error::Io)?;
        let holds = match made.embedded_lax().map_err(Error::Io)? {
            Some(at) => made.source().read(at).map_err(Error::Io)? == index,
            None => false,
        };
        if !holds || made.point_count() != file.point_count() {
            return Err(Error::Misused("a file does not hold the index put into it"));
        }
    }
    chunk.check()?;
    let lasrust_io::Location::Local(path) = file.location() else {
        return Err(Error::Misused("a remote file is indexed"));
    };
    let is_same = || Seen::of(&path.on_disk()).as_ref() == Some(&opened.seen);
    if !out.commit_if(is_same).map_err(of_output)? {
        return Err(changed(of));
    }
    Ok(())
}
