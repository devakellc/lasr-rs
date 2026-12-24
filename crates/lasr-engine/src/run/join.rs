//! The points of the units of a loaded chunk as one cloud, in their order
//! (EN-26).

use lasr_core::{Column, Error, PointCloud, Schema, SourcePlaces, Values};
use rayon::prelude::*;

/// Puts one cloud after the other. All have the schema of the chunk, `schema`.
/// Beside the parts it takes the memory of one column at a time: the parts of a
/// column go once it is made.
pub(super) fn join(schema: &Schema, mut parts: Vec<PointCloud>) -> Result<PointCloud, Error> {
    parts.retain(|part| !part.is_empty());
    if parts.len() < 2 {
        let only = parts.pop();
        return Ok(only.unwrap_or_else(|| PointCloud::new(schema.clone(), 0)));
    }
    let mut flags = Vec::with_capacity(parts.len());
    let mut columns = Vec::with_capacity(parts.len());
    let (mut places, mut owners) = (Vec::new(), Vec::new());
    for part in parts {
        let parts = part.into_parts();
        flags.push(parts.flags);
        places.extend(parts.places);
        owners.extend(parts.owners);
        columns.push(parts.columns.into_iter());
    }
    // All of a chunk have them or none.
    let places = (places.len() == flags.len()).then(|| SourcePlaces::joined(&places));
    let owners = (owners.len() == flags.len()).then(|| owners.concat());
    let flags = concatenated(&flags.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let mut joined = Vec::with_capacity(schema.attributes().len());
    for _ in schema.attributes() {
        // Of each part the next one.
        let of_parts: Vec<Column> = columns.iter_mut().filter_map(Iterator::next).collect();
        joined.push(column(&of_parts)?);
    }
    let mut cloud = PointCloud::from_columns(schema.clone(), joined, flags)?;
    cloud.set_source_places(places);
    cloud.set_owners(owners);
    Ok(cloud)
}

/// The values of a column from those of its parts, which are of one type: a part
/// of another is left out, and the cloud then refuses the column.
fn column(parts: &[Column]) -> Result<Column, Error> {
    macro_rules! typed {
        ($($variant:ident),*) => {
            match parts[0].values() {
                $(Values::$variant(_) => {
                    let mut all = Vec::with_capacity(parts.len());
                    for part in parts {
                        if let Values::$variant(values) = part.values() {
                            all.push(values);
                        }
                    }
                    concatenated(&all).into()
                })*
                Values::Bytes { width, .. } => {
                    let mut all = Vec::with_capacity(parts.len());
                    for part in parts {
                        if let Values::Bytes { width: w, data } = part.values()
                            && w == width
                        {
                            all.push(data);
                        }
                    }
                    Column::from_bytes(width, concatenated(&all))?
                }
            }
        };
    }
    Ok(typed!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64))
}

fn concatenated<T: Copy + Default + Send + Sync>(parts: &[&[T]]) -> Vec<T> {
    let mut out = vec![T::default(); parts.iter().map(|part| part.len()).sum()];
    let mut places = Vec::with_capacity(parts.len());
    let mut rest = out.as_mut_slice();
    for part in parts {
        let (place, after) = rest.split_at_mut(part.len());
        places.push((place, *part));
        rest = after;
    }
    let copy = |(place, part): (&mut [T], &[T])| place.copy_from_slice(part);
    places.into_par_iter().for_each(copy);
    out
}
