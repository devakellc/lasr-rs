//! The file where the pieces of an ordered output wait when the memory for
//! them is full (EN-30, EN-37).

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::error::Error;

/// A file for the pieces that wait, without a name: on Unix it is removed from
/// its directory as soon as it is open, on Windows the system removes it when
/// it is closed. Nothing is left of it, however the program ends.
#[derive(Debug)]
pub struct Spill {
    file: File,
    directory: PathBuf,
    most: u64,
}

impl Spill {
    /// Makes the file in `directory`, that of the output or the one that the
    /// user gives (EN-37), for at most `most` bytes. It is made before anything
    /// is read, so that a directory that cannot be used is an error then
    /// (EN-10), and not in a run that happens to need it.
    ///
    /// # Errors
    ///
    /// The file cannot be made.
    pub fn create(directory: &Path, most: u64) -> Result<Self, Error> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let failed = |error| Error::Spill {
            directory: directory.to_path_buf(),
            error,
        };
        loop {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let name = format!(".lasr-spill-{}-{number}.tmp", std::process::id());
            match open(&directory.join(name)) {
                // Of a process that had the same number and was killed between
                // the two calls, or of another machine that shares the disk.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failed(error)),
                Ok(file) => {
                    return Ok(Self {
                        file,
                        directory: directory.to_path_buf(),
                        most,
                    });
                }
            }
        }
    }

    /// A file that every write fails to, as one on a full disk.
    #[cfg(test)]
    pub(super) fn unwritable(directory: &Path) -> Self {
        let path = directory.join("unwritable");
        std::fs::write(&path, "").unwrap();
        Self {
            file: File::open(path).unwrap(),
            directory: directory.to_path_buf(),
            most: u64::MAX,
        }
    }

    pub(super) fn write(&self, place: &Extent, bytes: &[u8]) -> io::Result<()> {
        write_all_at(&self.file, bytes, place.start)
    }

    pub(super) fn read(&self, place: &Extent) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; place.length];
        read_exact_at(&self.file, &mut bytes, place.start).map_err(|error| Error::Spill {
            directory: self.directory.clone(),
            error,
        })?;
        Ok(bytes)
    }

    pub(super) fn most(&self) -> u64 {
        self.most
    }
}

#[cfg(unix)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    std::fs::remove_file(path)?;
    Ok(file)
}

#[cfg(windows)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_FLAG_DELETE_ON_CLOSE` and `FILE_ATTRIBUTE_TEMPORARY`.
    const FLAGS: u32 = 0x0400_0000 | 0x0000_0100;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FLAGS)
        .open(path)
}

#[cfg(unix)]
fn write_all_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, at)
}

#[cfg(unix)]
fn read_exact_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, at)
}

// On Windows these move the position of the handle, which nothing uses: every
// call says where it starts.
#[cfg(windows)]
fn write_all_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match std::os::windows::fs::FileExt::seek_write(file, bytes, at) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => (bytes, at) = (&bytes[n..], at + n as u64),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, bytes, at) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => (bytes, at) = (&mut bytes[n..], at + n as u64),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The place of a piece in the file.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Extent {
    start: u64,
    length: usize,
}

/// What of the file is in use. A place that was given back is used again, so
/// that the file does not grow to the size of the output.
#[derive(Debug, Default)]
pub(super) struct Space {
    /// The places given back below `end`, their starts and lengths: none
    /// touches another or the end.
    free: BTreeMap<u64, u64>,
    end: u64,
}

impl Space {
    /// The first place of `length` bytes that is free, in a file of at most
    /// `most`.
    pub(super) fn take(&mut self, length: usize, most: u64) -> Option<Extent> {
        let wanted = length as u64;
        let found = self.free.iter().find(|&(_, &held)| held >= wanted);
        let start = if let Some((&start, &held)) = found {
            self.free.remove(&start);
            if held > wanted {
                self.free.insert(start + wanted, held - wanted);
            }
            start
        } else {
            let start = self.end;
            self.end = start.checked_add(wanted).filter(|&end| end <= most)?;
            start
        };
        Some(Extent { start, length })
    }

    pub(super) fn give_back(&mut self, extent: &Extent) {
        let (mut start, mut length) = (extent.start, extent.length as u64);
        if length == 0 {
            return;
        }
        if let Some((&before, &held)) = self.free.range(..start).next_back()
            && before + held == start
        {
            self.free.remove(&before);
            (start, length) = (before, held + length);
        }
        if let Some(held) = self.free.remove(&(start + length)) {
            length += held;
        }
        if start + length == self.end {
            self.end = start;
        } else {
            self.free.insert(start, length);
        }
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.end == 0 && self.free.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::seed;

    #[test]
    fn a_place_given_back_is_used_again() {
        let mut space = Space::default();
        let a = space.take(10, 40).unwrap();
        let b = space.take(10, 40).unwrap();
        let c = space.take(20, 40).unwrap();
        assert_eq!((a.start, b.start, c.start), (0, 10, 20));
        assert_eq!(space.take(1, 40), None);
        assert_eq!(space.take(0, 40).unwrap().length, 0);
        space.give_back(&b);
        assert_eq!(space.take(11, 40), None);
        space.give_back(&a);
        assert_eq!(space.take(15, 40).unwrap().start, 0);
        assert_eq!(space.take(5, 40).unwrap().start, 15);
        assert_eq!(space.take(usize::MAX, u64::MAX), None);
    }

    /// Against a list of the bytes in use.
    #[test]
    fn places_never_overlap() {
        for run in 0..200 {
            let mut draws = (0..).map(|i| seed(run, 0, 0, i));
            let mut draw = |below: u64| draws.next().unwrap() % below;
            let mut space = Space::default();
            let mut used = [false; 64];
            let mut held: Vec<Extent> = Vec::new();
            for _ in 0..200 {
                if held.is_empty() || draw(5) < 3 {
                    let length = draw(12) as usize;
                    let Some(extent) = space.take(length, 64) else {
                        // No run of free bytes was long enough.
                        assert!(used.windows(length).all(|w| w.contains(&true)));
                        continue;
                    };
                    let place = extent.start as usize..extent.start as usize + length;
                    assert!(used[place.clone()].iter().all(|used| !used));
                    used[place].fill(true);
                    held.push(extent);
                } else {
                    let extent = held.swap_remove(draw(held.len() as u64) as usize);
                    let start = extent.start as usize;
                    used[start..start + extent.length].fill(false);
                    space.give_back(&extent);
                }
            }
            held.iter().for_each(|extent| space.give_back(extent));
            assert!(space.is_empty());
        }
    }

    #[test]
    fn the_file_holds_the_pieces_and_leaves_nothing() {
        let directory = crate::runner::tests::Directory::new("spill");
        let spill = Spill::create(&directory.0, 1 << 20).unwrap();
        if cfg!(unix) {
            assert_eq!(directory.names(), [""; 0]);
        }
        let mut space = Space::default();
        let pieces: Vec<Vec<u8>> = (1..5u8).map(|i| vec![i; 1000 * usize::from(i)]).collect();
        let places: Vec<Extent> = pieces
            .iter()
            .map(|piece| space.take(piece.len(), spill.most()).unwrap())
            .collect();
        for i in [2, 0, 3, 1] {
            spill.write(&places[i], &pieces[i]).unwrap();
        }
        for (place, piece) in places.iter().zip(&pieces) {
            assert_eq!(&spill.read(place).unwrap(), piece);
        }
        let beyond = Extent {
            start: 1 << 19,
            length: 1,
        };
        assert!(matches!(spill.read(&beyond), Err(Error::Spill { .. })));
        drop(spill);
        assert_eq!(directory.names(), [""; 0]);
        let missing = Spill::create(&directory.0.join("missing"), 1).unwrap_err();
        assert!(missing.to_string().contains("missing"), "{missing}");
        assert!(missing.concerns_run());
    }
}
