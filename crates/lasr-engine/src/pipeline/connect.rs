//! The connections of a pipeline (EN-1, ST-10): which stages make a product that
//! others take, and which those are.

use std::collections::HashMap;
use std::fmt;

use super::{Operation, PipelineError, Stage, StageName};

/// What a stage makes for later ones that [connect](Stage::with_connect) to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProductKind {
    /// The cells of a raster.
    Raster,
    /// The triangles of points.
    Triangulation,
    /// A matrix that moves points.
    Matrix,
}

impl fmt::Display for ProductKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Raster => "raster",
            Self::Triangulation => "triangulation",
            Self::Matrix => "matrix",
        })
    }
}

/// What a stage makes and takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Links {
    /// The kind of its product; `None` when no stage can take what it makes.
    pub makes: Option<ProductKind>,
    /// Whether its product is one for the whole run, there before the first chunk,
    /// and not one for each chunk.
    pub of_run: bool,
    /// Whether its product comes from a file, and not from the points: where they were
    /// when it was made does not matter to it.
    pub of_file: bool,
    /// The kinds that its `connect` may name; none when it has no `connect`.
    pub takes: &'static [ProductKind],
    /// Whether it can be without `connect`, though it may have one.
    pub alone: bool,
    /// Whether it takes the product of the run once every chunk has ended, and not that of
    /// each chunk: where a matrix has moved the points since does not matter to it, and
    /// the chunks need not be loaded for it.
    pub at_end: bool,
}

const NONE: Links = Links {
    makes: None,
    of_run: false,
    of_file: false,
    takes: &[],
    alone: true,
    at_end: false,
};

const fn makes(kind: ProductKind) -> Links {
    Links {
        makes: Some(kind),
        ..NONE
    }
}

/// The stages that make or take a product, by their `algoname`: the table of 8.3 of
/// the specification, which a test compares. Every other stage does neither.
pub(super) const LINKS: &[(&str, Links)] = {
    use ProductKind::{Matrix, Raster, Triangulation};
    &[
        ("triangulate", makes(Triangulation)),
        (
            "rasterize",
            Links {
                takes: &[Triangulation],
                ..makes(Raster)
            },
        ),
        (
            "transform_with",
            Links {
                takes: &[Raster, Triangulation, Matrix],
                alone: false,
                ..NONE
            },
        ),
        (
            "load_raster",
            Links {
                of_file: true,
                ..makes(Raster)
            },
        ),
        (
            "load_matrix",
            Links {
                of_run: true,
                of_file: true,
                ..makes(Matrix)
            },
        ),
        (
            "write_cog",
            Links {
                takes: &[Raster],
                alone: false,
                at_end: true,
                ..NONE
            },
        ),
        ("focal", FILTER_OF_CELLS),
        ("pit_fill", FILTER_OF_CELLS),
        ("spikefree", makes(Raster)),
    ]
};

const FILTER_OF_CELLS: Links = Links {
    takes: &[ProductKind::Raster],
    alone: false,
    ..makes(ProductKind::Raster)
};

/// What the stage of this `algoname` makes and takes.
pub(super) fn links(algoname: &str) -> Links {
    let found = LINKS.iter().find(|(name, _)| *name == algoname);
    found.map_or(NONE, |(_, links)| *links)
}

/// Finds the stage that each stage connects to, by its place, the first having the
/// number `first` in messages.
pub(super) fn resolve(stages: &[Stage], first: usize) -> Result<Vec<Option<usize>>, PipelineError> {
    // The first stage of each identifier, and whether there is another.
    let mut all: HashMap<&str, (usize, bool)> = HashMap::new();
    for (place, stage) in stages.iter().enumerate() {
        let entry = all.entry(stage.uid.as_deref().unwrap_or_default());
        entry
            .and_modify(|(_, again)| *again = true)
            .or_insert((place, false));
    }
    let name =
        |place: usize| StageName::new(Some(first + place), stages[place].operation.algoname());
    let of = |(place, stage): (usize, &Stage)| {
        let links = stage.operation.links();
        let refused = |reason: String| {
            Err(PipelineError::Stage {
                stage: name(place),
                reason,
            })
        };
        let kinds = || {
            let kinds: Vec<_> = links.takes.iter().map(|kind| format!("a {kind}")).collect();
            match kinds.split_last() {
                Some((last, before)) if !before.is_empty() => {
                    format!("{} or {last}", before.join(", "))
                }
                _ => kinds.concat(),
            }
        };
        let Some(uid) = stage.connect() else {
            let is_alone = !matches!(stage.operation, Operation::RasterizeTriangulation { .. });
            return match links.alone && is_alone {
                true => Ok(None),
                false => refused(format!(
                    "`connect`, the `uid` of an earlier stage that makes {}, is missing",
                    kinds()
                )),
            };
        };
        if let Operation::Rasterize { .. } = stage.operation {
            return refused(
                "with `connect` it takes the values of a triangulation, and no metrics".into(),
            );
        }
        if links.takes.is_empty() {
            return refused("it takes no `connect`".into());
        }
        // An identifier is a short name, but nothing says so.
        let shown = lasr_algo::quote(uid);
        let Some(&(from, again)) = all.get(uid) else {
            return refused(format!(
                "`connect` names '{shown}', and no stage has this `uid`"
            ));
        };
        if again {
            return refused(format!(
                "`connect` names '{shown}', the `uid` of several stages, {} the first",
                name(from)
            ));
        }
        if from >= place {
            return refused(match from == place {
                true => "`connect` names the stage itself".into(),
                false => format!("`connect` names {}, which comes after it", name(from)),
            });
        }
        let made = stages[from].operation.links();
        match made.makes {
            Some(kind) if links.takes.contains(&kind) => {
                // A stage in between that takes a matrix moves the points (OQ-321).
                let mut between = (from + 1..place).filter(|at| {
                    let maker = stages[*at].connect().and_then(|uid| all.get(uid));
                    maker.is_some_and(|(maker, _)| {
                        stages[*maker].operation.links().makes == Some(ProductKind::Matrix)
                    })
                });
                match between.next().filter(|_| !made.of_file && !links.at_end) {
                    None => Ok(Some(from)),
                    Some(moves) => refused(format!(
                        "`connect` names {}, whose {kind} has the coordinates that the points had \
                         before {} moved them by a matrix",
                        name(from),
                        name(moves)
                    )),
                }
            }
            Some(kind) => refused(format!(
                "`connect` names {}, which makes a {kind}, and it takes {}",
                name(from),
                kinds()
            )),
            None => refused(format!(
                "`connect` names {}, which makes nothing that it could take: it takes {}",
                name(from),
                kinds()
            )),
        }
    };
    stages.iter().enumerate().map(of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table of the specification and that of the code are the same.
    #[test]
    fn the_links_are_those_of_the_specification() {
        let spec = include_str!("../../../../docs/spec.md");
        let start = "| Stage | Buffer need | `connect` names | Product |";
        let table = spec.split(start).nth(1).expect("the table of 8.3");
        let mut listed = Vec::new();
        for line in table
            .lines()
            .skip(2)
            .take_while(|line| line.starts_with('|'))
        {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            let [stages, _, takes, makes] = cells[..] else {
                panic!("{line}")
            };
            let kinds = [
                ProductKind::Raster,
                ProductKind::Triangulation,
                ProductKind::Matrix,
            ];
            let of = |cell: &str| -> Vec<ProductKind> {
                let named = |kind: &ProductKind| cell.contains(&kind.to_string());
                kinds.into_iter().filter(named).collect()
            };
            for stage in stages.split(',') {
                let name = stage.trim().split('`').nth(1).expect("a name");
                let found = links(name);
                assert_eq!(found.takes, of(takes), "{line}");
                assert_eq!(Vec::from_iter(found.makes), of(makes), "{line}");
                assert_eq!(found.of_run, makes.contains("of the run"), "{line}");
                // `rasterize` alone does without: its other form is in phase 2.
                assert_eq!(found.alone, takes.is_empty() || name == "rasterize");
                listed.push(name);
            }
        }
        for (name, _) in LINKS {
            assert!(listed.contains(name), "{name} is not in the table");
        }
    }
}
