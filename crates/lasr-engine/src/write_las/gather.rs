//! The points of a file, gathered into runs across the clouds they come in.

use std::ops::Range;

use lasr_algo::Mask;
use lasr_core::{Column, PointCloud, Values};

/// Some points of a cloud.
#[derive(Clone, Debug)]
pub(super) struct Part<'c> {
    cloud: &'c PointCloud,
    range: Range<usize>,
    /// Those of the range that are taken, `None` for all.
    mask: Option<&'c Mask>,
    /// How many they are.
    count: usize,
}

/// The points of one run, in their order: a part, and those after it.
#[derive(Clone, Debug)]
pub(super) struct Parts<'c> {
    first: Part<'c>,
    more: Vec<Part<'c>>,
}

impl<'c> Parts<'c> {
    fn iter(&self) -> impl Iterator<Item = &Part<'c>> {
        std::iter::once(&self.first).chain(&self.more)
    }

    /// How many points it has.
    pub(super) fn points(&self) -> usize {
        self.iter().map(|part| part.count).sum()
    }
}

/// Cuts the points of `held`, then those of `mask` in `cloud`, into runs of
/// `most` points, the last of fewer.
pub(super) fn runs<'c>(
    held: &'c [PointCloud],
    cloud: Option<(&'c PointCloud, &'c Mask)>,
    most: usize,
) -> Vec<Parts<'c>> {
    let mut runs: Vec<Parts<'c>> = Vec::new();
    // The points that the last run still takes.
    let mut room = 0;
    let mut put = |part: Part<'c>| {
        if part.count == 0 {
            return;
        }
        match runs.last_mut() {
            Some(run) if room > 0 => {
                room -= part.count;
                run.more.push(part);
            }
            _ => {
                room = most - part.count;
                runs.push(Parts {
                    first: part,
                    more: Vec::new(),
                });
            }
        }
    };
    let mut before = 0;
    for cloud in held {
        let mut start = 0;
        while start < cloud.len() {
            let end = cloud.len().min(start + most - before % most);
            let count = end - start;
            put(Part {
                cloud,
                range: start..end,
                mask: None,
                count,
            });
            before += count;
            start = end;
        }
    }
    if let Some((cloud, mask)) = cloud {
        let (mut start, mut count) = (0, 0);
        let mut part = |range: Range<usize>, count| {
            put(Part {
                cloud,
                range,
                mask: Some(mask),
                count,
            });
        };
        for point in mask.iter() {
            count += 1;
            before += 1;
            if before % most == 0 {
                part(start..point + 1, count);
                (start, count) = (point + 1, 0);
            }
        }
        part(start..cloud.len(), count);
    }
    runs
}

/// Copies the points of a run, all of one schema, into a cloud of their own,
/// with the header and the CRS of the first.
pub(super) fn cloud(run: &Parts<'_>) -> Result<PointCloud, lasr_core::Error> {
    let first = run.first.cloud;
    let count = run.points();
    let picked: Vec<Picked<'_>> = run.iter().map(Picked::of).collect();
    let mut columns = Vec::with_capacity(first.columns().len());
    for index in 0..first.columns().len() {
        columns.push(column(first, &picked, index, count)?);
    }
    let mut flags = Vec::with_capacity(count);
    for part in &picked {
        part.copy(part.cloud.flags(), 1, &mut flags);
    }
    let mut cloud = PointCloud::from_columns(first.schema().clone(), columns, flags)?;
    cloud.set_crs(first.crs().cloned());
    *cloud.header_mut() = first.header().clone();
    Ok(cloud)
}

/// The points of a part, listed unless they are all of its range.
struct Picked<'c> {
    cloud: &'c PointCloud,
    range: Range<usize>,
    list: Option<Vec<usize>>,
}

impl<'c> Picked<'c> {
    fn of(part: &Part<'c>) -> Self {
        let list = part.mask.filter(|_| part.count < part.range.len());
        Self {
            cloud: part.cloud,
            range: part.range.clone(),
            list: list.map(|mask| part.range.clone().filter(|&i| mask.contains(i)).collect()),
        }
    }

    /// Appends the values of the points, `width` of them each.
    fn copy<T: Copy>(&self, values: &[T], width: usize, out: &mut Vec<T>) {
        match &self.list {
            None => {
                out.extend_from_slice(&values[self.range.start * width..self.range.end * width]);
            }
            Some(list) if width == 1 => out.extend(list.iter().map(|&i| values[i])),
            Some(list) => {
                for &i in list {
                    out.extend_from_slice(&values[i * width..(i + 1) * width]);
                }
            }
        }
    }
}

/// The values of a column, of the type that it has in `first`.
fn column(
    first: &PointCloud,
    run: &[Picked<'_>],
    index: usize,
    count: usize,
) -> Result<Column, lasr_core::Error> {
    macro_rules! gather {
        ($variant:ident) => {{
            let mut out = Vec::with_capacity(count);
            for part in run {
                if let Values::$variant(values) = part.cloud.columns()[index].values() {
                    part.copy(values, 1, &mut out);
                }
            }
            Ok(out.into())
        }};
    }
    match first.columns()[index].values() {
        Values::U8(_) => gather!(U8),
        Values::I8(_) => gather!(I8),
        Values::U16(_) => gather!(U16),
        Values::I16(_) => gather!(I16),
        Values::U32(_) => gather!(U32),
        Values::I32(_) => gather!(I32),
        Values::U64(_) => gather!(U64),
        Values::I64(_) => gather!(I64),
        Values::F32(_) => gather!(F32),
        Values::F64(_) => gather!(F64),
        Values::Bytes { width, .. } => {
            let bytes = usize::from(width.get());
            let mut out = Vec::with_capacity(count * bytes);
            for part in run {
                if let Values::Bytes { data, .. } = part.cloud.columns()[index].values() {
                    part.copy(data, bytes, &mut out);
                }
            }
            Column::from_bytes(width, out)
        }
    }
}
