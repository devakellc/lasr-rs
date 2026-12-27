//! Which spatial indexes a run makes before it reads (ST-37): one for each file of the
//! catalog that has none, or for each with `overwrite`. What cannot be done is refused
//! here, before anything is written.

use std::collections::{HashMap, HashSet};

use lasrust_io::{Location, SourceKind, SpatialIndex, Warning, WarningKind};

use super::checks::name;
use super::error::{ReadError, ReadWarning};
use super::{FilePiece, ReadPlan, pieces};
use crate::output::{Claims, OutputPath};
use crate::pipeline::{Operation, Pipeline, Stage};

/// The indexes that a `write_lax` makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Indexes {
    /// The place of the stage.
    pub(crate) stage: usize,
    /// The files without the ones that keep their index.
    pub(crate) files: Vec<IndexOf>,
}

/// The index of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexOf {
    /// The place of the file in the catalog.
    pub(crate) source: usize,
    /// The `.lax` file, or the file itself when the index goes into it.
    pub(crate) output: OutputPath,
    pub(crate) is_embedded: bool,
}

/// The `write_lax` stages, with `embedded` and `overwrite`.
fn stages(pipeline: &Pipeline) -> impl Iterator<Item = (usize, bool, bool)> {
    let operations = pipeline.stages().iter().map(Stage::operation);
    operations
        .enumerate()
        .filter_map(|(index, operation)| match operation {
            Operation::WriteLax {
                embedded,
                overwrite,
            } => Some((index, *embedded, *overwrite)),
            _ => None,
        })
}

/// Whether no index that is there now is used.
pub(super) fn makes_anew(pipeline: &Pipeline) -> bool {
    stages(pipeline).any(|(.., overwrite)| overwrite)
}

/// Whether this says that an index is not used.
pub(super) fn is_of_index(warning: &ReadWarning) -> bool {
    matches!(
        warning,
        ReadWarning::Source(Warning {
            kind: WarningKind::IndexNotUsed { .. },
            ..
        })
    )
}

/// What a warning of an index that is not used says, without the advice, which
/// `embedded` changes: the file, the index and the reason.
fn said(warning: &ReadWarning) -> Option<(&Location, &Location, &str)> {
    match warning {
        ReadWarning::Source(Warning {
            location,
            kind: WarningKind::IndexNotUsed { index, reason, .. },
        }) => Some((location, index, reason)),
        _ => None,
    }
}

/// The warnings of the sources that the plan has not given: `write_lax` warns of an
/// index that stays before the file is read.
pub(super) fn not_told(late: Vec<(usize, ReadWarning)>, told: &[ReadWarning]) -> Vec<ReadWarning> {
    let of_indexes: HashSet<_> = told.iter().filter_map(said).collect();
    let others: Vec<_> = told.iter().filter(|old| said(old).is_none()).collect();
    let late = late.into_iter().map(|(_, warning)| warning);
    late.filter(|new| match said(new) {
        Some(new) => !of_indexes.contains(&new),
        None => !others.contains(&new),
    })
    .collect()
}

/// The indexes to make, each file claimed. Warns of those that stay and cannot be used.
pub(super) fn planned(
    plan: &ReadPlan<'_>,
    claims: &mut Claims,
    warnings: &mut Vec<ReadWarning>,
) -> Result<Option<Indexes>, ReadError> {
    let mut asked = stages(plan.pipeline);
    let Some((stage, embedded, overwrite)) = asked.next() else {
        return Ok(None);
    };
    let of = |stage, reason| ReadError::Index {
        stage: name(plan.pipeline, stage),
        reason,
    };
    let refused = |reason| of(stage, reason);
    if let Some((second, ..)) = asked.next() {
        let reason = "the pipeline has a `write_lax` before it, and one makes the indexes of all \
                      files";
        return Err(of(second, reason.into()));
    }
    let owner = name(plan.pipeline, stage).to_string();
    plan.catalog.fill_those(plan.sources, |_| true)?;
    let mut files = Vec::new();
    let paths: Vec<_> = (plan.catalog.sources().iter())
        .map(|source| match source.location() {
            Location::Local(path) => Some(path.renamed(|path| path.with_extension("lax"))),
            _ => None,
        })
        .collect();
    // A reader of either would take the `.lax` for its own, whatever is inside a file.
    let names: Vec<_> = (paths.iter())
        .map(|lax| lax.as_ref().and_then(|lax| claims.named(lax.given())))
        .collect();
    let mut sharing: HashMap<_, Vec<usize>> = HashMap::new();
    for (index, name) in names.iter().enumerate() {
        if let Some(name) = name {
            sharing.entry(name).or_default().push(index);
        }
    }
    for ((index, source), lax) in plan.catalog.sources().iter().enumerate().zip(&paths) {
        let location = source.location();
        if let Some(SourceKind::Copc | SourceKind::Ept) = source.kind() {
            let reason = format!(
                "{location} has an octree, which every reader uses instead of an index of \
                     this kind: leave it out of the files, or the stage out of the pipeline"
            );
            return Err(refused(reason));
        }
        let (Location::Local(path), Some(lax)) = (location, lax) else {
            let reason = format!("{location} is remote, and an index is written to a disk alone");
            return Err(refused(reason));
        };
        // What has the name of an index stays, an index or not (D444).
        let is_there = lax.on_disk().symlink_metadata().is_ok();
        let is_embedded = embedded && source.kind() == Some(SourceKind::Laz);
        if !overwrite && (is_there || source.index() == Some(SpatialIndex::Lax)) {
            let file = plan.catalog.open(index, plan.sources)?;
            let mut unused = match file.lax_index() {
                // A reader takes a link to nothing for no file.
                (None, None) => Some(Warning {
                    location: location.clone(),
                    kind: WarningKind::IndexNotUsed {
                        index: Location::Local(lax.clone()),
                        reason: "it is a link to nothing".into(),
                        is_in_the_way: false,
                    },
                }),
                (_, unused) => unused,
            };
            // Nothing is put inside a file while something lies beside it.
            if let Some(Warning {
                kind: WarningKind::IndexNotUsed { is_in_the_way, .. },
                ..
            }) = &mut unused
            {
                *is_in_the_way |= is_embedded && is_there;
            }
            if let Some(unused) = unused.map(ReadWarning::Source) {
                // Reading the file has said it, or will, without `embedded` in mind.
                let mut late = super::lock(&plan.late);
                let of_file = late.iter_mut().filter(|(of, _)| *of == index);
                match of_file
                    .map(|(_, old)| old)
                    .find(|old| said(old) == said(&unused))
                {
                    Some(old) => *old = unused,
                    None => warnings.push(unused),
                }
            }
            continue;
        }
        // No region asks for any of its points.
        if source.point_count() == Some(0) {
            continue;
        }
        let output = if is_embedded {
            if is_there {
                let reason = format!(
                    "{} lies beside {location}, and would be read instead of an index inside the \
                     file: delete it, or leave `embedded` out",
                    crate::output::shown(lax.given())
                );
                return Err(refused(reason));
            }
            let place = plan.catalog.open(index, plan.sources)?.lax_place();
            place.map_err(|error| refused(error.to_string()))?;
            claims.claim_input(&owner, path.given())?
        } else {
            let of_name = names[index].as_ref().and_then(|name| sharing.get(name));
            let other = of_name.and_then(|all| all.iter().find(|&&other| other != index));
            if let Some(&other) = other {
                let reason = format!(
                    "{} would be the index of {location} and of {}, whose points are others: put \
                     them in two directories",
                    crate::output::shown(lax.given()),
                    plan.catalog.sources()[other].location()
                );
                return Err(refused(reason));
            }
            claims.claim_file(&owner, lax.given())?
        };
        files.push(IndexOf {
            source: index,
            output,
            is_embedded,
        });
    }
    Ok(Some(Indexes { stage, files }))
}

/// The pieces that a file is read in to index it.
pub(crate) fn pieces_of(
    file: &lasrust_io::las::LasFile,
) -> Result<std::sync::Arc<[FilePiece]>, lasrust_io::Error> {
    pieces::pieces(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One that the plan gave hides neither that of another file nor another of the same.
    #[test]
    fn a_warning_hides_itself_alone() {
        let of_way = |file: &str, reason: &str, is_in_the_way| {
            ReadWarning::Source(Warning {
                location: Location::parse(file).unwrap(),
                kind: WarningKind::IndexNotUsed {
                    index: Location::parse("a.lax").unwrap(),
                    reason: reason.into(),
                    is_in_the_way,
                },
            })
        };
        let of = |file: &str, reason: &str| of_way(file, reason, false);
        let (told, file, reason) = (of("a.las", "old"), of("b.las", "old"), of("a.las", "cut"));
        let another = ReadWarning::HierarchyNotUsed("a.las".into());
        // The same with another advice.
        let advice = of_way("a.las", "old", true);
        let late = [&told, &file, &advice, &reason, &another].map(|warning| (0, warning.clone()));
        let left = not_told(late.to_vec(), std::slice::from_ref(&told));
        assert_eq!(left, [file, reason, another]);
    }
}
