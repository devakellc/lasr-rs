//! The file where the pieces of an ordered output wait when the memory for
//! them is full (EN-30, EN-37).

use std::collections::BTreeMap;
use std::io;

use super::error::Error;
use crate::output::ScratchFile;

/// A file for the pieces that wait.
#[derive(Debug)]
pub struct Spill {
    file: ScratchFile,
    most: u64,
}

impl Spill {
    /// Pieces wait in at most `most` bytes of `file`, which
    /// [`OutputFiles::scratch`](crate::output::OutputFiles::scratch) makes for
    /// the output. It is made before anything is read, so that a directory that
    /// cannot be used is an error then (EN-10), and not in a run that happens to
    /// need it.
    pub fn new(file: ScratchFile, most: u64) -> Self {
        Self { file, most }
    }

    pub(super) fn write(&self, place: &Extent, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all_at(bytes, place.start)
    }

    pub(super) fn read(&self, place: &Extent) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; place.length];
        let read = self.file.read_exact_at(&mut bytes, place.start);
        read.map_err(Error::Spill)?;
        Ok(bytes)
    }

    pub(super) fn most(&self) -> u64 {
        self.most
    }
}

/// The place of a piece in the file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Extent {
    start: u64,
    length: usize,
}

impl Extent {
    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    pub(crate) fn length(&self) -> usize {
        self.length
    }
}

/// What of the file is in use. A place that was given back is used again, so
/// that the file does not grow to the size of the output.
#[derive(Debug, Default)]
pub(crate) struct Space {
    /// The places given back below `end`, their starts and lengths: none
    /// touches another or the end.
    free: BTreeMap<u64, u64>,
    end: u64,
}

impl Space {
    /// The first place of `length` bytes that is free, in a file of at most
    /// `most`.
    pub(crate) fn take(&mut self, length: usize, most: u64) -> Option<Extent> {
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

    pub(crate) fn give_back(&mut self, extent: &Extent) {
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
        let spill = directory.spill(1 << 20);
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
        let error = spill.read(&beyond).unwrap_err();
        assert!(matches!(error, Error::Spill(_)) && error.concerns_run());
        // By its real path, which can start in another way than the one given.
        let text = error.to_string();
        let name = directory.0.file_name().unwrap().to_str().unwrap();
        assert!(text.contains("a scratch file in '"), "{text}");
        assert!(text.contains(&format!("{name}'")), "{text}");
        drop(spill);
        assert_eq!(directory.names(), [""; 0]);
    }
}
