//! The few things of FlatBuffers that a FlatGeobuf file is made of: tables,
//! vectors and strings, in the forms of the schemas `header.fbs` and
//! `feature.fbs` of version 3 of the format.
//!
//! What a table points at stands after it, so that everything is written once,
//! from the start to the end: an offset is filled in when its target is there.
//! Everything is aligned as if the buffer began with its size, at a multiple of
//! 8, as `FinishSizePrefixed` of the FlatBuffers library does it. A buffer ends at
//! a multiple of 8 too, with zeros that its size counts, so that what stands after
//! it in a file is aligned there: version 3.0.1 of the format asks for it, and its
//! JavaScript library reads doubles where they stand, which works for no others.

/// A field of a table; the ones that a table does not have are not written.
#[derive(Clone, Copy, Debug)]
pub(super) enum Slot {
    Absent,
    Byte(u8),
    Short(u16),
    Int(u32),
    Long(u64),
    /// What stands elsewhere, set with [`Buffer::point`].
    Offset,
}

impl Slot {
    fn size(self) -> usize {
        match self {
            Self::Absent => 0,
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) | Self::Offset => 4,
            Self::Long(_) => 8,
        }
    }

    /// The offset of something that can be missing.
    pub(super) fn offset_if(there: bool) -> Self {
        if there { Self::Offset } else { Self::Absent }
    }
}

/// A buffer that is being written at the end of some bytes.
pub(super) struct Buffer<'a> {
    pub(super) out: &'a mut Vec<u8>,
    start: usize,
}

impl<'a> Buffer<'a> {
    /// Starts a buffer, whose root is the table written next.
    pub(super) fn start(out: &'a mut Vec<u8>) -> Self {
        let start = out.len();
        out.extend_from_slice(&[0; 8]);
        Self { out, start }
    }

    /// Where the next byte goes, from the start of the buffer.
    pub(super) fn at(&self) -> usize {
        self.out.len() - self.start
    }

    /// Fills with zeros until `at` is `rest` more than a multiple of `of`.
    fn align(&mut self, of: usize, rest: usize) {
        let missing = (of + rest - self.at() % of) % of;
        self.out.resize(self.out.len() + missing, 0);
    }

    /// Lets the offset at `from` point at what is written next.
    pub(super) fn point(&mut self, from: usize) {
        let to = self.at() - from;
        self.put(from, u32::try_from(to).expect("a buffer below 2 GiB"));
    }

    fn put(&mut self, at: usize, value: u32) {
        self.out[self.start + at..][..4].copy_from_slice(&value.to_le_bytes());
    }

    /// Writes a table, which the offset at `from` points at. Returns where its
    /// fields stand.
    pub(super) fn table<const N: usize>(&mut self, from: usize, slots: [Slot; N]) -> [usize; N] {
        let fields = N - slots.iter().rev().take_while(|s| s.size() == 0).count();
        // Where each field stands in the table, after the offset of its vtable;
        // the table itself is 4 bytes past a multiple of 8.
        let mut places = [0; N];
        let mut size = 4;
        for (place, slot) in places.iter_mut().zip(slots) {
            let wide = slot.size();
            if wide > 0 {
                size += (wide - (size + 4) % wide) % wide;
                *place = size;
                size += wide;
            }
        }
        let vtable = 4 + 2 * fields;
        self.align(8, (12 - vtable % 8) % 8);
        for value in [vtable, size]
            .into_iter()
            .chain(places[..fields].iter().copied())
        {
            self.out.extend_from_slice(&(value as u16).to_le_bytes());
        }
        self.point(from);
        let table = self.at();
        self.out.extend_from_slice(&(vtable as u32).to_le_bytes());
        for (place, slot) in places.iter_mut().zip(slots) {
            if slot.size() > 0 {
                self.out.resize(self.start + table + *place, 0);
            }
            *place += table;
            match slot {
                Slot::Absent => {}
                Slot::Byte(value) => self.out.push(value),
                Slot::Short(value) => self.out.extend_from_slice(&value.to_le_bytes()),
                Slot::Int(value) => self.out.extend_from_slice(&value.to_le_bytes()),
                Slot::Long(value) => self.out.extend_from_slice(&value.to_le_bytes()),
                Slot::Offset => self.out.extend_from_slice(&[0; 4]),
            }
        }
        places
    }

    /// Starts a vector of `count` elements of `wide` bytes, which the offset at
    /// `from` points at. The caller writes the elements.
    pub(super) fn vector(&mut self, from: usize, count: usize, wide: usize) {
        self.align(wide.max(4), wide.saturating_sub(4));
        self.point(from);
        let count = u32::try_from(count).expect("a buffer below 2 GiB");
        self.out.extend_from_slice(&count.to_le_bytes());
    }

    /// Starts a vector of offsets, and returns where they stand.
    pub(super) fn offsets(
        &mut self,
        from: usize,
        count: usize,
    ) -> impl Iterator<Item = usize> + use<> {
        self.vector(from, count, 4);
        let first = self.at();
        self.out.resize(self.out.len() + 4 * count, 0);
        (0..count).map(move |i| first + 4 * i)
    }

    pub(super) fn reals(&mut self, from: usize, count: usize, of: impl Iterator<Item = f64>) {
        self.vector(from, count, 8);
        of.for_each(|value| self.out.extend_from_slice(&value.to_le_bytes()));
    }

    pub(super) fn text(&mut self, from: usize, text: &str) {
        self.vector(from, text.len(), 1);
        self.out.extend_from_slice(text.as_bytes());
        // Which the length does not count.
        self.out.push(0);
    }

    /// Ends the buffer: its size stands before it.
    pub(super) fn end(mut self) {
        self.align(ALIGNED, 0);
        let size = self.at() - 4;
        self.put(0, u32::try_from(size).expect("a buffer below 2 GiB"));
    }
}

/// Where the offset of the root of a buffer stands.
pub(super) const ROOT: usize = 4;
/// A buffer begins and ends at a multiple of this in the file.
pub(super) const ALIGNED: usize = 8;
