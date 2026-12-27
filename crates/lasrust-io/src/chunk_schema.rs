//! The schema of a chunk of several sources, or of a merged file, and the
//! conversion of the points of each source into it (DM-9, DM-14, IO-27).
//!
//! [`ChunkSchema::new`] takes the schemas of the sources, which the catalog has
//! from their headers, and reads nothing. The first source decides which
//! attributes the points have and how they are stored; for every other source
//! it finds how each column gets there ([`Carry`]), or the error that names the
//! source and the attribute, before a point is read. A run makes those of all
//! its chunks, and that of each merged file, before it writes anything (D179),
//! and gives their warnings once ([`ChunkWarnings`]).
//!
//! [`SourceConversion::convert`] then converts the points of a source, a batch
//! or a whole cloud, in whole columns (DM-11). They are read in the scale and
//! offset of the source and converted after the engine has decided which of
//! them the chunk owns (DM-16, D136), and marked those of the buffer.
//!
//! # Which attribute is which
//!
//! A built-in attribute (DM-2) is the one of the same name. An extra-bytes
//! attribute is that of the same name in its own file, the first of a name with
//! the first (D125, D127); one without a name, and the bytes that no descriptor
//! covers, are those at the same place among the extra bytes.
//!
//! # Sources that only fill the buffer
//!
//! The buffer points of a chunk are not written, but with `keep_buffer`
//! (IO-53). A source of which a chunk takes only such points is therefore held
//! to the rules only for the attributes that a stage uses there; another that
//! does not fit reads as 0, with a warning, and does not stop the run, since
//! nothing looks at it. Nor does such a source decide the schema (D193).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lasrust_core::attribute::{Attribute, EXTRA_BYTES_DESCRIPTOR, Scaling, StorageType, canonical};
use lasrust_core::cloud::{Parts, PointCloud};
use lasrust_core::column::{Column, Element, Values};
use lasrust_core::flags::{BUFFERED, ENGINE, Flag};
use lasrust_core::schema::Schema;

use crate::error::Error;
use crate::las::Selection;
use crate::las::coordinates::Conversion;
use crate::las::extra_bytes::GENERATED;
use crate::las::format::RESERVED_NAMES;
use crate::location::Location;
use crate::warning::{Warning, WarningKind};

/// The most attributes that a run tells of as dropped, one warning each; the
/// others are counted. A header can list thousands.
pub const MAX_DROPPED_TOLD: usize = 100;

/// A source of a chunk, or of a merged file.
#[derive(Clone, Copy, Debug)]
pub struct ChunkSource<'a> {
    /// Where it is, for messages.
    pub location: &'a Location,
    /// Its schema, whole, as its header gives it.
    pub schema: &'a Arc<Schema>,
    /// Whether the chunk takes only buffer points of it, by the boxes known
    /// before reading.
    pub only_buffer: bool,
}

/// How an attribute of the chunk gets its values from a source. A column is
/// given by its index in what is read of the source
/// ([`SourceConversion::selection`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carry {
    /// `X`, `Y` or `Z`: as the [`Conversion`] of its axis says (DM-14).
    Coordinate(usize),
    /// The column, as it is.
    Same(usize),
    /// The same numbers in a type that holds every number of the source's
    /// (D184).
    Widened(usize),
    /// A built-in attribute that the source stores otherwise: each value
    /// rounded to the nearest, halves away from zero. One that does not fit is
    /// an error when it is met.
    Rounded(usize),
    /// Opaque bytes, followed by zeros.
    Padded(usize),
    /// 0: the source has no such attribute, or one that does not fit and that
    /// nothing uses.
    Zeros,
}

/// The schema of a chunk of several sources, or of a merged file, and how the
/// points of each source are converted into it.
#[derive(Clone, Debug)]
pub struct ChunkSchema {
    schema: Arc<Schema>,
    first: usize,
    sources: Vec<SourceConversion>,
}

impl ChunkSchema {
    /// The schema of the points of `sources`, given in catalog order, the own
    /// source of a by-file chunk before the others; for a merged file, those of
    /// chunk 0 first (IO-27).
    ///
    /// It is that of the first source that does more than fill the buffer, or of
    /// the first when all of them only do that, cut to the attributes that
    /// `selection` names, which a run reads (EN-11). An attribute that is not
    /// read is not checked either. `used_in_buffer` names those whose values of
    /// buffer points something uses: the filter and the flags of the reader, which
    /// are tested on buffer points too, after the conversion
    /// (`ReaderFilter::attributes`), the conditions of the stages, and what the
    /// stages read; every one, [`Selection::all`], when buffer points are written
    /// (`keep_buffer`). One that is left out by mistake can read as 0.
    ///
    /// The names of both are those of the first source. A generated name
    /// (`extrabytes_<k>`) means the attribute that has it there, so that an
    /// attribute under a generated name that the first source lacks is looked at
    /// only with [`Selection::all`] and [`Selection::all_but`]: a run that writes
    /// every attribute gives one of these, not a list. The names that the second
    /// leaves out mean the same as those of a list: it leaves out nothing that the
    /// first source has under another name, or lacks under a generated one.
    ///
    /// # Errors
    ///
    /// [`Error::AttributeMisfit`] for the first source with an extra-bytes
    /// attribute that does not fit (DM-9).
    ///
    /// # Panics
    ///
    /// Without any source.
    pub fn new(
        sources: &[ChunkSource<'_>],
        selection: &Selection,
        used_in_buffer: &Selection,
    ) -> Result<Self, Error> {
        let first = sources.iter().position(|s| !s.only_buffer).unwrap_or(0);
        let base = sources[first];
        let all = base.schema.attributes();
        // Where each attribute of the first source is in the chunk.
        let mut places = Vec::with_capacity(all.len());
        let [x, y, z] = base.schema.coordinates();
        let mut schema = Schema::new(x, y, z);
        for (i, attribute) in all.iter().enumerate() {
            let place = if i < 3 {
                Some(i)
            } else if selection.contains(attribute.name()) {
                // The names of a schema are unique.
                schema.push(attribute.clone()).ok()
            } else {
                None
            };
            places.push(place);
        }
        for flag in base.schema.flags() {
            if selection.contains(flag.name()) {
                let _ = schema.add_flag(flag);
            }
        }
        let flags = |schema: &Schema| schema.flags().fold(0, |bits, flag| bits | flag.mask());
        // The first source itself, and every other of the same attributes.
        let whole = Mapping {
            read: (0..all.len()).filter(|&i| places[i].is_some()).collect(),
            columns: (0..schema.attributes().len())
                .map(|i| Filled {
                    carry: match i {
                        0..3 => Carry::Coordinate(i),
                        _ => Carry::Same(i),
                    },
                    unused: false,
                })
                .collect(),
            flags: flags(&schema),
        };
        let uncut = places.iter().all(Option::is_some) && flags(&schema) == flags(base.schema);
        let schema = if uncut {
            Arc::clone(base.schema)
        } else {
            Arc::new(schema)
        };
        let mut by_key = HashMap::with_capacity(all.len());
        for (i, key) in keys(base.schema).into_iter().enumerate().skip(3) {
            by_key.entry(key).or_insert(i);
        }
        let mut chunk = Self {
            schema,
            first,
            sources: Vec::with_capacity(sources.len()),
        };
        let matching = Matching {
            base,
            places,
            whole,
            by_key,
            selection,
            used_in_buffer,
        };
        for source in sources {
            let conversion = matching.conversion(*source, &chunk.schema)?;
            chunk.sources.push(conversion);
        }
        Ok(chunk)
    }

    /// The schema of the points of the chunk, with the scales and offsets of
    /// its coordinates.
    pub fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    /// The index, among the sources given, of the one that decides the schema:
    /// what else a chunk takes from its first source is that one's too.
    pub fn first(&self) -> usize {
        self.first
    }

    /// The conversions of the sources, in the order they were given.
    pub fn sources(&self) -> &[SourceConversion] {
        &self.sources
    }
}

/// What tells an attribute of one source from those of another (D125).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key<'a> {
    /// A built-in attribute, by its name.
    BuiltIn(&'a str),
    /// An extra-bytes attribute, by the name in its file and the number of
    /// those of that name before it.
    Named(&'a str, u32),
    /// Extra bytes without a name, by their first byte among the extra bytes.
    Place(usize),
}

/// The number of a generated name, `extrabytes_<k>` and any underscores.
fn generated(name: &str) -> Option<usize> {
    let k = name.strip_prefix(GENERATED)?.trim_end_matches('_');
    k.parse().ok()
}

/// Whether an attribute is bytes that no descriptor covers.
fn is_bare(attribute: &Attribute) -> bool {
    !attribute.storage().is_numeric()
        && attribute.descriptor().is_none()
        && generated(attribute.name()).is_some()
}

/// The keys of the attributes of a schema, in its order.
fn keys(schema: &Schema) -> Vec<Key<'_>> {
    let mut seen: HashMap<&str, u32> = HashMap::new();
    let mut key = |attribute| -> Key<'_> {
        let attribute: &Attribute = attribute;
        if RESERVED_NAMES.contains(&attribute.name()) {
            return Key::BuiltIn(attribute.name());
        }
        let own = attribute.name_in_file();
        if (own.is_empty() || is_bare(attribute))
            && let Some(place) = generated(attribute.name())
        {
            return Key::Place(place);
        }
        let before = seen.entry(own).or_insert(0);
        *before += 1;
        Key::Named(own, *before - 1)
    };
    let mut out = Vec::with_capacity(schema.attributes().len());
    for attribute in schema.attributes() {
        out.push(key(attribute));
    }
    out
}

/// How messages name an attribute: as its file does, and as the points do when
/// that is another name.
fn label(attribute: &Attribute) -> String {
    let (name, own) = (attribute.name(), attribute.name_in_file());
    if own == name {
        format!("'{name}'")
    } else if own.is_empty() {
        format!("'{name}', which has no name in its file,")
    } else {
        format!("'{own}', read as '{name}',")
    }
}

/// The first source of a chunk, ready to be matched with the others.
struct Matching<'a> {
    base: ChunkSource<'a>,
    /// The place in the chunk of each of its attributes, of those selected.
    places: Vec<Option<usize>>,
    whole: Mapping,
    by_key: HashMap<Key<'a>, usize>,
    selection: &'a Selection,
    used_in_buffer: &'a Selection,
}

impl Matching<'_> {
    fn conversion(
        &self,
        source: ChunkSource<'_>,
        chunk: &Arc<Schema>,
    ) -> Result<SourceConversion, Error> {
        let own = source.schema.attributes();
        let all = self.base.schema.attributes();
        let mut out = SourceConversion {
            map: self.whole.clone(),
            only_buffer: source.only_buffer,
            location: source.location.clone(),
            first: self.base.location.clone(),
            chunk: Arc::clone(chunk),
            source: Arc::clone(source.schema),
            coordinates: [0, 1, 2].map(|axis| {
                Conversion::new(source.schema.coordinates()[axis], chunk.coordinates()[axis])
            }),
            unread: None,
            dropped: Vec::new(),
        };
        if Arc::ptr_eq(source.schema, self.base.schema)
            || (own[3..] == all[3..] && source.schema.flags().eq(self.base.schema.flags()))
        {
            return Ok(out);
        }
        let mut read = vec![0, 1, 2];
        let mut columns = self.whole.columns.to_vec();
        for column in &mut columns[3..] {
            column.carry = Carry::Zeros;
        }
        for (i, key) in keys(source.schema).into_iter().enumerate().skip(3) {
            let attribute = &own[i];
            let found = self.by_key.get(&key).copied();
            // Whether something uses its values, of buffer points if there are no
            // others.
            let (misfit, used) = if let Some(b) = found {
                let Some(place) = self.places[b] else {
                    continue;
                };
                let base = &all[b];
                let used = !source.only_buffer || self.used_in_buffer.contains(base.name());
                match carry(attribute, base, matches!(key, Key::BuiltIn(_))) {
                    Ok(way) => {
                        columns[place] = Filled {
                            carry: way(read.len()),
                            unused: !used,
                        };
                        read.push(i);
                        continue;
                    }
                    Err(misfit) => (Some(misfit), used),
                }
            } else if !self.is_meant(self.selection, attribute) {
                continue;
            } else {
                let misfit = if matches!(key, Key::Place(_)) {
                    Some("is extra bytes without a name, and that has none at their place")
                } else if self.is_bare_there(attribute.name()) {
                    // A descriptor that gives the very name that bytes without one
                    // have in the first source.
                    Some(NO_DESCRIPTOR_THERE)
                } else {
                    None
                };
                let used = !source.only_buffer || self.is_meant(self.used_in_buffer, attribute);
                (misfit.map(str::to_owned), used)
            };
            let told = Dropped {
                what: What::Attribute {
                    index: i,
                    before: match key {
                        Key::Named(_, before) => before,
                        _ => 0,
                    },
                },
                misfit,
            };
            if told.misfit.is_some() {
                if used {
                    return Err(out.misfit(&told));
                }
                out.unread.get_or_insert(out.dropped.len());
            }
            out.dropped.push(told);
        }
        let mut flags = 0;
        for flag in source.schema.flags() {
            if chunk.has_flag(flag) {
                flags |= flag.mask();
            } else if !self.base.schema.has_flag(flag) && self.selection.contains(flag.name()) {
                out.dropped.push(Dropped {
                    what: What::Flag(flag),
                    misfit: None,
                });
            }
        }
        out.map = Mapping {
            read: read.into(),
            columns: columns.into(),
            flags,
        };
        Ok(out)
    }

    /// Whether `names`, which are those of the first source, mean an attribute of
    /// another source that has no counterpart there. A generated name of that
    /// source is none of them, though it can read the same, and one that the first
    /// source generated for another attribute is not this one.
    fn is_meant(&self, names: &Selection, attribute: &Attribute) -> bool {
        let name = attribute.name();
        let generated = is_bare(attribute) || name != attribute.name_in_file();
        let is_named =
            !generated && (self.base.schema.find(name).is_none() || self.is_bare_there(name));
        if names.is_open() {
            // Left out only when it is named.
            !is_named || names.contains(name)
        } else {
            is_named && names.contains(name)
        }
    }

    /// Whether the first source has bytes without a descriptor under a name.
    fn is_bare_there(&self, name: &str) -> bool {
        generated(name)
            .and_then(|place| self.by_key.get(&Key::Place(place)))
            .map(|&i| &self.base.schema.attributes()[i])
            .is_some_and(|a| is_bare(a) && a.name() == name)
    }
}

const NO_DESCRIPTOR_THERE: &str = "has an extra-bytes descriptor, where that has bytes without one";

/// How an attribute of a source becomes that of the first source, or why it
/// does not fit: the text that follows its name in a message, where "that" is the
/// first source.
fn carry(own: &Attribute, base: &Attribute, built_in: bool) -> Result<fn(usize) -> Carry, String> {
    let (from, to) = (own.storage(), base.storage());
    let same_scaling = own.scaling() == base.scaling();
    match (from.is_numeric(), to.is_numeric()) {
        (true, true) if same_scaling && from == to => Ok(Carry::Same),
        (true, true) if same_scaling && holds_every(from, to) => Ok(Carry::Widened),
        (true, true) if built_in => Ok(Carry::Rounded),
        (true, true) if !same_scaling => {
            let (s, t) = (own.scaling(), base.scaling());
            Err(format!(
                "has the scale {} and the offset {}, where that has {} and {}",
                s.scale(),
                s.offset(),
                t.scale(),
                t.offset()
            ))
        }
        (true, true) => Err(format!(
            "is stored as {from}, where that has {to}, which does not hold every {from}"
        )),
        (false, false) => {
            if let Some(misfit) = descriptors_differ(own, base) {
                return Err(misfit);
            }
            match from.size().cmp(&to.size()) {
                std::cmp::Ordering::Equal => Ok(Carry::Same),
                std::cmp::Ordering::Less => Ok(Carry::Padded),
                std::cmp::Ordering::Greater => {
                    Err(format!("holds {from}, where that has {}", to.size()))
                }
            }
        }
        _ => Err(format!("is stored as {from}, where that has {to}")),
    }
}

/// Why the extra-bytes descriptors of two attributes of opaque bytes do not
/// say the same of the bytes: another type, or, for a type that has them,
/// another scale or offset (one that is not set being 1 and 0), or a descriptor
/// for one alone (D179, D185). What else descriptors hold, such as the extremes
/// of a file, is not compared. The text follows the name of `own`, and "that" is
/// the source of `base`.
pub(crate) fn descriptors_differ(own: &Attribute, base: &Attribute) -> Option<String> {
    let (d, e) = match (own.descriptor(), base.descriptor()) {
        (None, None) => return None,
        (Some(_), None) => return Some(NO_DESCRIPTOR_THERE.to_owned()),
        (None, Some(_)) => {
            return Some("has no extra-bytes descriptor, where that has one".to_owned());
        }
        (Some(d), Some(e)) => (d, e),
    };
    if d[2] != e[2] {
        return Some(format!(
            "has the extra-bytes type {}, where that has {}",
            d[2], e[2]
        ));
    }
    // The options of type 0 are its size, and it has no scale.
    if d[2] == 0 {
        return None;
    }
    // One scale and offset for each element: types 11 to 20 have two, 21 to 30
    // three; three slots is all there are for the types above.
    let elements = (usize::from(d[2]) - 1) / 10 + 1;
    (0..elements.min(3)).find_map(|i| {
        let (s, t) = (element_scaling(d, i), element_scaling(e, i));
        // A scale that is not a number (D35) is the same as itself.
        let same = |a: f64, b: f64| a == b || a.to_bits() == b.to_bits();
        (!same(s.0, t.0) || !same(s.1, t.1)).then(|| {
            format!(
                "has the scale {} and the offset {} in its extra-bytes descriptor, where that has \
                 {} and {}",
                s.0, s.1, t.0, t.1
            )
        })
    })
}

/// The scale and the offset that a descriptor gives to an element.
fn element_scaling(d: &[u8; EXTRA_BYTES_DESCRIPTOR], element: usize) -> (f64, f64) {
    let at = |start: usize| {
        let mut b = [0; 8];
        b.copy_from_slice(&d[start + 8 * element..start + 8 * element + 8]);
        f64::from_le_bytes(b)
    };
    let scale = if d[3] & 0x08 != 0 { at(112) } else { 1.0 };
    let offset = if d[3] & 0x10 != 0 { at(136) } else { 0.0 };
    (scale, offset)
}

/// An attribute of the chunk and where its values come from.
#[derive(Clone, Copy, Debug)]
struct Filled {
    carry: Carry,
    /// Of a source that only fills the buffer, whose values nothing uses: one
    /// that does not fit reads as 0.
    unused: bool,
}

/// What is read of a source and where it goes: shared by the sources of one
/// schema, since a header can list thousands of attributes.
#[derive(Clone, Debug)]
struct Mapping {
    /// The attributes read of the source, by their index in its schema.
    read: Arc<[usize]>,
    /// For each attribute of the chunk.
    columns: Arc<[Filled]>,
    /// The flags that the chunk and the source both have.
    flags: u8,
}

/// An attribute of a source that its chunk does not have, or that does not fit
/// and that nothing uses.
#[derive(Clone, Debug)]
struct Dropped {
    what: What,
    misfit: Option<String>,
}

#[derive(Clone, Copy, Debug)]
enum What {
    /// An attribute, by its index in the schema of its source, and the number of
    /// those of its name before it in the file.
    Attribute {
        index: usize,
        before: u32,
    },
    Flag(Flag),
}

/// How the points of one source become those of a chunk.
#[derive(Clone, Debug)]
pub struct SourceConversion {
    location: Location,
    /// The first source.
    first: Location,
    chunk: Arc<Schema>,
    source: Arc<Schema>,
    map: Mapping,
    coordinates: [Conversion; 3],
    only_buffer: bool,
    /// The first of `dropped` that does not fit.
    unread: Option<usize>,
    dropped: Vec<Dropped>,
}

impl SourceConversion {
    /// The source.
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// What is to be read of the source for [`convert`](Self::convert), by its
    /// own names, with its own scales and offsets
    /// ([`LasFile::select`](crate::las::LasFile::select)).
    pub fn selection(&self) -> Selection {
        let all = self.source.attributes();
        let flags = self
            .source
            .flags()
            .filter(|f| self.map.flags & f.mask() != 0);
        let names = self.map.read.iter().map(|&i| all[i].name());
        Selection::of(names.chain(flags.map(|f| f.name())))
    }

    /// How each attribute of the chunk gets its values, in the order of its
    /// schema.
    pub fn columns(&self) -> impl ExactSizeIterator<Item = Carry> {
        self.map.columns.iter().map(|c| c.carry)
    }

    /// Whether the points of the source lose an attribute, or a flag, that the
    /// chunk does not have. The warning of a source that was to fill the buffer
    /// speaks of the buffer alone; where it gives the chunk points of its own after
    /// all (DM-24), they lose it too.
    pub fn drops(&self) -> bool {
        !self.dropped.is_empty()
    }

    /// The conversions of `X`, `Y` and `Z` (DM-14).
    pub fn coordinates(&self) -> &[Conversion; 3] {
        &self.coordinates
    }

    /// The points of the source as those of the chunk. `cloud` is read with
    /// [`selection`](Self::selection), whole or in batches, and holds the points
    /// that the chunk keeps, those of its buffer marked
    /// [`BUFFERED`]. Its CRS and header fields stay what they are.
    ///
    /// Columns that need no change are not copied, and one at a time is held
    /// twice.
    ///
    /// # Errors
    ///
    /// - [`Error::Coordinate`] for a coordinate that does not fit (DM-14);
    /// - [`Error::AttributeValue`] for a value of a built-in attribute that does
    ///   not, but for a buffer point whose value nothing uses, which reads as 0;
    /// - [`Error::AttributeMisfit`] when a source that was to fill the buffer
    ///   alone gives the chunk a point of its own, outside the box it declares
    ///   (DM-24), and has an attribute that does not fit;
    /// - [`Error::OtherPoints`] when `cloud` does not have what `selection`
    ///   reads.
    pub fn convert(&self, cloud: PointCloud) -> Result<PointCloud, Error> {
        self.check(cloud.schema())?;
        let Parts {
            columns,
            mut flags,
            crs,
            header,
            ..
        } = cloud.into_parts();
        if let Some(first) = self.unread
            && flags.iter().any(|f| f & BUFFERED == 0)
        {
            return Err(self.misfit(&self.dropped[first]));
        }
        let mut columns: Vec<Option<Column>> = columns.into_iter().map(Some).collect();
        let len = flags.len();
        let mut out = Vec::with_capacity(self.map.columns.len());
        for (Filled { carry, unused }, to) in self.map.columns.iter().zip(self.chunk.attributes()) {
            let mut take = |i: usize| columns.get_mut(i).and_then(Option::take);
            let column = match *carry {
                Carry::Zeros => None,
                Carry::Same(i) => take(i),
                Carry::Coordinate(axis) => take(axis)
                    .map(|column| self.coordinate(axis, column))
                    .transpose()?,
                Carry::Widened(i) => take(i).and_then(|c| widened(c.values(), to.storage())),
                Carry::Rounded(i) => {
                    let how = Rounding {
                        from: self.source.attributes()[self.map.read[i]].scaling(),
                        to: to.scaling(),
                        forgiven: if *unused { &flags } else { &[] },
                    };
                    take(i)
                        .map(|c| rounded(c.values(), to.storage(), how))
                        .transpose()
                        .map_err(|value| Error::AttributeValue {
                            location: self.location.to_string(),
                            attribute: to.name().to_owned(),
                            value,
                            storage: to.storage(),
                            scale: to.scaling().scale(),
                            offset: to.scaling().offset(),
                        })?
                }
                Carry::Padded(i) => take(i).and_then(|c| padded(&c, to.storage())),
            };
            out.push(column.unwrap_or_else(|| Column::zeros(to.storage(), len)));
        }
        for f in &mut flags {
            *f &= self.map.flags | ENGINE;
        }
        let schema = Schema::clone(&self.chunk);
        let mut cloud = PointCloud::from_columns(schema, out, flags)
            .map_err(|e| self.other_points(e.to_string()))?;
        cloud.set_crs(crs);
        *cloud.header_mut() = header;
        Ok(cloud)
    }

    fn coordinate(&self, axis: usize, mut column: Column) -> Result<Column, Error> {
        let to = self.chunk.coordinates()[axis];
        if let Some(values) = column.get_mut::<i32>() {
            self.coordinates[axis]
                .apply(values)
                .map_err(|e| Error::Coordinate {
                    location: self.location.to_string(),
                    axis: [canonical::X, canonical::Y, canonical::Z][axis],
                    coordinate: e.coordinate,
                    scale: to.scale(),
                    offset: to.offset(),
                })?;
        }
        Ok(column)
    }

    /// Checks that points have the attributes this was made for, by name,
    /// storage and scale. What else an attribute holds can differ between the
    /// tiles of a dataset.
    fn check(&self, given: &Schema) -> Result<(), Error> {
        let all = self.source.attributes();
        let (own, count) = (given.attributes(), self.map.read.len());
        if own.len() != count {
            return Err(self.other_points(format!("{} attributes for {count}", own.len())));
        }
        for (a, b) in own.iter().zip(self.map.read.iter().map(|&i| &all[i])) {
            if (a.name(), a.storage(), a.scaling()) != (b.name(), b.storage(), b.scaling()) {
                let text = |a: &Attribute| {
                    let s = a.scaling();
                    let (scale, offset) = (s.scale(), s.offset());
                    format!(
                        "'{}' as {} of scale {scale} and offset {offset}",
                        a.name(),
                        a.storage()
                    )
                };
                return Err(self.other_points(format!("{} for {}", text(a), text(b))));
            }
        }
        let held = given.flags().fold(0, |bits, flag| bits | flag.mask());
        if self.map.flags & !held != 0 {
            return Err(self.other_points("a flag is missing".to_owned()));
        }
        Ok(())
    }

    fn other_points(&self, reason: String) -> Error {
        Error::OtherPoints {
            location: self.location.to_string(),
            reason,
        }
    }

    /// How messages name what is dropped, and what tells it from others in the
    /// run: the name in its file and the number of those of that name before it.
    fn named(&self, what: What) -> (String, (String, u32)) {
        match what {
            What::Flag(flag) => (format!("'{}'", flag.name()), (flag.name().to_owned(), 0)),
            What::Attribute { index, before } => {
                let attribute = &self.source.attributes()[index];
                let own = match attribute.name_in_file() {
                    "" => attribute.name(),
                    own => own,
                };
                (label(attribute), (own.to_owned(), before))
            }
        }
    }

    fn misfit(&self, dropped: &Dropped) -> Error {
        Error::AttributeMisfit {
            location: self.location.to_string(),
            first: self.first.to_string(),
            attribute: self.named(dropped.what).0,
            reason: dropped.misfit.clone().unwrap_or_default(),
        }
    }
}

/// The warnings of the chunks and the merged files of a run: one for each
/// attribute that is dropped (DM-9), whatever the number of chunks and sources,
/// or two when both points of the chunks and buffer points alone lose it: the
/// second loss changes no output, and must not hide the first;
/// and one for each source whose coordinates are rounded (DM-14).
#[derive(Debug, Default)]
pub struct ChunkWarnings {
    /// What was told of, and whether of a source that only fills the buffer.
    dropped: HashSet<((String, u32), bool)>,
    rounded: HashSet<Location>,
    warnings: Vec<Warning>,
    /// The attributes dropped beyond [`MAX_DROPPED_TOLD`]: the source of the
    /// first of them, and their number.
    omitted: Option<(Location, u64)>,
}

impl ChunkWarnings {
    /// Adds those of a chunk. The chunks are added in their order, so that a
    /// run always gives the same.
    pub fn add(&mut self, chunk: &ChunkSchema) {
        for source in &chunk.sources {
            let warning = |kind| Warning {
                location: source.location.clone(),
                kind,
            };
            if source.coordinates.iter().any(|c| !c.is_exact())
                && self.rounded.insert(source.location.clone())
            {
                let bits = |schema: &Schema| {
                    let all = schema.coordinates();
                    all.map(|s| [s.scale().to_bits(), s.offset().to_bits()])
                };
                self.warnings.push(warning(WarningKind::CoordinatesRounded {
                    from: bits(&source.source),
                    to: bits(&source.chunk),
                }));
            }
            for dropped in &source.dropped {
                let (attribute, key) = source.named(dropped.what);
                if !self.dropped.insert((key, source.only_buffer)) {
                    continue;
                }
                if self.dropped.len() <= MAX_DROPPED_TOLD {
                    self.warnings.push(warning(WarningKind::AttributeDropped {
                        attribute,
                        first: source.first.to_string(),
                        only_buffer: source.only_buffer,
                        misfit: dropped.misfit.clone(),
                    }));
                } else {
                    let first = || (source.location.clone(), 0);
                    self.omitted.get_or_insert_with(first).1 += 1;
                }
            }
        }
    }

    /// The warnings, in the order of the chunks and their sources, then one that
    /// counts the attributes not told of.
    pub fn finish(mut self) -> Vec<Warning> {
        if let Some((location, count)) = self.omitted {
            self.warnings.push(Warning {
                location,
                kind: WarningKind::OmittedInCatalog {
                    kind: "AttributeDropped",
                    count,
                },
            });
        }
        self.warnings
    }
}

/// Whether every number of the type `from` is one of the type `to`, another
/// (DM-9, D184): what [`widened`] converts.
fn holds_every(from: StorageType, to: StorageType) -> bool {
    widened(Column::zeros(from, 0).values(), to).is_some()
}

/// Numbers in another type that holds every number of theirs, `None` for one
/// that does not. The standard library converts by `From` between exactly
/// these types, so that the compiler refuses any other here.
fn widened(values: Values<'_>, to: StorageType) -> Option<Column> {
    macro_rules! into {
        ($v:ident: $($storage:ident $t:ty),*) => {
            match to {
                $(StorageType::$storage => {
                    Some($v.iter().map(|&x| <$t>::from(x)).collect::<Vec<$t>>().into())
                })*
                _ => None,
            }
        };
    }
    match values {
        Values::U8(v) => {
            into!(v: U16 u16, I16 i16, U32 u32, I32 i32, U64 u64, I64 i64, F32 f32, F64 f64)
        }
        Values::I8(v) => into!(v: I16 i16, I32 i32, I64 i64, F32 f32, F64 f64),
        Values::U16(v) => into!(v: U32 u32, I32 i32, U64 u64, I64 i64, F32 f32, F64 f64),
        Values::I16(v) => into!(v: I32 i32, I64 i64, F32 f32, F64 f64),
        Values::U32(v) => into!(v: U64 u64, I64 i64, F64 f64),
        Values::I32(v) => into!(v: I64 i64, F64 f64),
        Values::F32(v) => into!(v: F64 f64),
        Values::U64(_) | Values::I64(_) | Values::F64(_) | Values::Bytes { .. } => None,
    }
}

/// Opaque bytes followed by zeros up to the width of `to`.
fn padded(column: &Column, to: StorageType) -> Option<Column> {
    let StorageType::Bytes(width) = to else {
        return None;
    };
    let own = column.storage().size();
    let mut data = Vec::with_capacity(column.len() * to.size());
    for value in column.as_bytes().chunks_exact(own) {
        data.extend_from_slice(value);
        data.resize(data.len() + to.size().checked_sub(own)?, 0);
    }
    Column::from_bytes(width, data).ok()
}

/// How the values of a built-in attribute are converted.
#[derive(Clone, Copy)]
struct Rounding<'a> {
    from: Scaling,
    to: Scaling,
    /// The flags of the points, of which one of the buffer reads as 0 when its
    /// value does not fit; none when it is an error there too.
    forgiven: &'a [u8],
}

/// A numeric storage type, to be rounded into.
trait Number: Element {
    const ZERO: Self;
    /// The number, when the type is one of integers.
    fn integer(self) -> Option<i128>;
    /// An integer in this type, the nearest for a floating-point one; `None`
    /// when it does not fit.
    fn of_integer(value: i128) -> Option<Self>;
    /// The number of this type nearest to `value`, halves away from zero; `None`
    /// when it does not fit.
    fn nearest(value: f64) -> Option<Self>;
}

macro_rules! integer {
    ($($t:ty),*) => {$(
        impl Number for $t {
            const ZERO: Self = 0;
            fn integer(self) -> Option<i128> {
                Some(i128::from(self))
            }
            fn of_integer(value: i128) -> Option<Self> {
                Self::try_from(value).ok()
            }
            fn nearest(value: f64) -> Option<Self> {
                let q = value.round();
                // Exact: 0 or a power of two, and one beyond the largest. False
                // for what is not a number.
                let end = 2.0 * ((Self::MAX / 2 + 1) as f64);
                (q >= Self::MIN as f64 && q < end).then_some(q as Self)
            }
        }
    )*};
}

macro_rules! float {
    ($($t:ty),*) => {$(
        impl Number for $t {
            const ZERO: Self = 0.0;
            fn integer(self) -> Option<i128> {
                None
            }
            fn of_integer(value: i128) -> Option<Self> {
                Some(value as Self)
            }
            fn nearest(value: f64) -> Option<Self> {
                let q = value as Self;
                (q.is_finite() || !value.is_finite()).then_some(q)
            }
        }
    )*};
}

integer!(u8, i8, u16, i16, u32, i32, u64, i64);
float!(f32, f64);

/// Numbers of one scale and offset as the nearest of another type, scale and
/// offset, as IO-25 rounds a value into a field; the error is the first value
/// that does not fit.
fn rounded(values: Values<'_>, to: StorageType, how: Rounding<'_>) -> Result<Column, f64> {
    match values {
        Values::U8(v) => round_from(v, to, how),
        Values::I8(v) => round_from(v, to, how),
        Values::U16(v) => round_from(v, to, how),
        Values::I16(v) => round_from(v, to, how),
        Values::U32(v) => round_from(v, to, how),
        Values::I32(v) => round_from(v, to, how),
        Values::U64(v) => round_from(v, to, how),
        Values::I64(v) => round_from(v, to, how),
        Values::F32(v) => round_from(v, to, how),
        Values::F64(v) => round_from(v, to, how),
        // Never one that is `Carry::Rounded`.
        Values::Bytes { width, data } => {
            Ok(Column::zeros(to, data.len() / usize::from(width.get())))
        }
    }
}

fn round_from<S: Number>(values: &[S], to: StorageType, how: Rounding<'_>) -> Result<Column, f64> {
    match to {
        StorageType::U8 => round_into::<S, u8>(values, how).map(Column::from),
        StorageType::I8 => round_into::<S, i8>(values, how).map(Column::from),
        StorageType::U16 => round_into::<S, u16>(values, how).map(Column::from),
        StorageType::I16 => round_into::<S, i16>(values, how).map(Column::from),
        StorageType::U32 => round_into::<S, u32>(values, how).map(Column::from),
        StorageType::I32 => round_into::<S, i32>(values, how).map(Column::from),
        StorageType::U64 => round_into::<S, u64>(values, how).map(Column::from),
        StorageType::I64 => round_into::<S, i64>(values, how).map(Column::from),
        StorageType::F32 => round_into::<S, f32>(values, how).map(Column::from),
        StorageType::F64 => round_into::<S, f64>(values, how).map(Column::from),
        StorageType::Bytes(_) => Ok(Column::zeros(to, values.len())),
    }
}

fn round_into<S: Number, T: Number>(values: &[S], how: Rounding<'_>) -> Result<Vec<T>, f64> {
    let Rounding { from, to, .. } = how;
    if from == to {
        // The number itself, an integer in no `f64`, which holds not all.
        round_each(values, how, |v| match v.integer() {
            Some(integer) => T::of_integer(integer),
            None => T::nearest(v.to_f64()),
        })
    } else {
        round_each(values, how, |v| {
            let v = v.to_f64();
            let q = (from.value(v) - to.offset()) / to.scale();
            // A scale can take a number beyond every `f64`.
            T::nearest(q).filter(|_| q.is_finite() || !v.is_finite())
        })
    }
}

fn round_each<S: Number, T: Number>(
    values: &[S],
    how: Rounding<'_>,
    convert: impl Fn(S) -> Option<T>,
) -> Result<Vec<T>, f64> {
    let mut out = Vec::with_capacity(values.len());
    for (i, &v) in values.iter().enumerate() {
        out.push(match convert(v) {
            Some(q) => q,
            None if how.forgiven.get(i).is_some_and(|f| f & BUFFERED != 0) => T::ZERO,
            None => return Err(how.from.value(v.to_f64())),
        });
    }
    Ok(out)
}
