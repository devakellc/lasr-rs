//! The connections of a pipeline (EN-1, ST-10): which stages make a product that
//! others take, and which those are.

use std::collections::HashMap;
use std::fmt;

use lasrust_core::attribute::canonical;

use super::{Operation, Operator, PipelineError, Stage, StageName};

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
    /// The tops of trees ([`Trees`](crate::trees::Trees)).
    Trees,
}

impl fmt::Display for ProductKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Raster => "raster",
            Self::Triangulation => "triangulation",
            Self::Matrix => "matrix",
            Self::Trees => "trees",
        })
    }
}

impl ProductKind {
    /// The kind in a sentence: a raster, trees.
    fn with_article(self) -> String {
        match self {
            Self::Trees => self.to_string(),
            _ => format!("a {self}"),
        }
    }
}

/// The key of a stage that names an earlier one whose product it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ConnectKey {
    /// `connect`, that of every stage that takes one product.
    Connect,
    /// `connect1`, the raster of a `region_growing`.
    Connect1,
    /// `connect2`, its trees.
    Connect2,
}

impl ConnectKey {
    /// The key as it is in a document.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Connect1 => "connect1",
            Self::Connect2 => "connect2",
        }
    }
}

impl fmt::Display for ConnectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A key by which a stage takes a product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Takes {
    /// The key.
    pub key: ConnectKey,
    /// The kinds that it may name.
    pub kinds: &'static [ProductKind],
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
    /// The keys by which it takes products; none when it takes nothing.
    pub takes: &'static [Takes],
    /// Whether it can be without them, though it may have them.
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

/// A `connect` that may name these kinds.
const fn connect(kinds: &'static [ProductKind]) -> Takes {
    Takes {
        key: ConnectKey::Connect,
        kinds,
    }
}

/// The stages that make or take a product, by their `algoname`: the tables of 8.3
/// and 8.6 of the specification, which a test compares. Every other stage does neither.
pub(super) const LINKS: &[(&str, Links)] = {
    use ProductKind::{Matrix, Raster, Trees, Triangulation};
    &[
        ("triangulate", makes(Triangulation)),
        (
            "rasterize",
            Links {
                takes: &[connect(&[Triangulation])],
                ..makes(Raster)
            },
        ),
        (
            "transform_with",
            Links {
                takes: &[connect(&[Raster, Triangulation, Matrix])],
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
            "hulls",
            Links {
                takes: &[connect(&[Triangulation])],
                ..NONE
            },
        ),
        (
            "write_cog",
            Links {
                takes: &[connect(&[Raster])],
                alone: false,
                at_end: true,
                ..NONE
            },
        ),
        ("focal", FILTER_OF_CELLS),
        ("pit_fill", FILTER_OF_CELLS),
        ("spikefree", makes(Raster)),
        (
            "local_maximum",
            Links {
                takes: &[connect(&[Raster])],
                ..makes(Trees)
            },
        ),
        ("multichm", makes(Trees)),
        ("region_growing", CROWNS),
        ("random_walker", CROWNS),
        (
            "neighborhood_metrics",
            Links {
                takes: &[connect(&[Trees])],
                alone: false,
                ..NONE
            },
        ),
    ]
};

const CROWNS: Links = Links {
    takes: &[
        Takes {
            key: ConnectKey::Connect1,
            kinds: &[ProductKind::Raster],
        },
        Takes {
            key: ConnectKey::Connect2,
            kinds: &[ProductKind::Trees],
        },
    ],
    alone: false,
    ..makes(ProductKind::Raster)
};

const FILTER_OF_CELLS: Links = Links {
    takes: &[connect(&[ProductKind::Raster])],
    alone: false,
    ..makes(ProductKind::Raster)
};

/// What the stage of this `algoname` makes and takes.
pub(super) fn links(algoname: &str) -> Links {
    let found = LINKS.iter().find(|(name, _)| *name == algoname);
    found.map_or(NONE, |(_, links)| *links)
}

/// The stages whose products a stage takes, each by its place, in the order of the keys.
pub(super) type Connections = Vec<(ConnectKey, usize)>;

/// Finds the stages that each stage connects to, by their places, the first having the
/// number `first` in messages.
pub(super) fn resolve(stages: &[Stage], first: usize) -> Result<Vec<Connections>, PipelineError> {
    // The first stage of each identifier, and whether there is another.
    let mut all: HashMap<&str, (usize, bool)> = HashMap::new();
    for (place, stage) in stages.iter().enumerate() {
        let entry = all.entry(stage.uid.as_deref().unwrap_or_default());
        entry
            .and_modify(|(_, again)| *again = true)
            .or_insert((place, false));
    }
    let resolver = Resolver { stages, first, all };
    (0..stages.len()).map(|place| resolver.of(place)).collect()
}

/// What the connections of a pipeline are found with.
struct Resolver<'s> {
    stages: &'s [Stage],
    first: usize,
    all: HashMap<&'s str, (usize, bool)>,
}

impl Resolver<'_> {
    fn name(&self, place: usize) -> StageName {
        let algoname = self.stages[place].operation.algoname();
        StageName::new(Some(self.first + place), algoname)
    }

    /// The connections of the stage at a place.
    fn of(&self, place: usize) -> Result<Connections, PipelineError> {
        let stage = &self.stages[place];
        let links = stage.operation.links();
        let refused = |reason: String| PipelineError::Stage {
            stage: self.name(place),
            reason,
        };
        if !stage.connections.is_empty() && matches!(stage.operation, Operation::Rasterize { .. }) {
            return Err(refused(
                "with `connect` it takes the values of a triangulation, and no metrics".into(),
            ));
        }
        if !stage.connections.is_empty()
            && let Some(reason) = refused_of_cells(stage)
        {
            return Err(refused(reason.into()));
        }
        let is_taken = |key: ConnectKey| links.takes.iter().any(|takes| takes.key == key);
        if let Some((key, _)) = stage.connections.iter().find(|(key, _)| !is_taken(*key)) {
            return Err(refused(format!("it takes no `{key}`")));
        }
        let is_alone = !matches!(stage.operation, Operation::RasterizeTriangulation { .. });
        let mut found = Connections::new();
        for takes in links.takes {
            if let Some(uid) = stage.names(takes.key) {
                let from = self.named(place, takes, uid).map_err(refused)?;
                found.push((takes.key, from));
            } else if !(links.alone && is_alone) {
                return Err(refused(format!(
                    "`{}`, the `uid` of an earlier stage that makes {}, is missing",
                    takes.key,
                    alternatives(takes.kinds)
                )));
            }
        }
        Ok(found)
    }

    /// The stage that this key of the stage at a place names, or why it cannot be.
    fn named(&self, place: usize, takes: &Takes, uid: &str) -> Result<usize, String> {
        let Takes { key, kinds } = takes;
        // An identifier is a short name, but nothing says so.
        let shown = lasrust_algo::quote(uid);
        let Some(&(from, again)) = self.all.get(uid) else {
            return Err(format!(
                "`{key}` names '{shown}', and no stage has this `uid`"
            ));
        };
        if again {
            return Err(format!(
                "`{key}` names '{shown}', the `uid` of several stages, {} the first",
                self.name(from)
            ));
        }
        if from == place {
            return Err(format!("`{key}` names the stage itself"));
        }
        if from > place {
            return Err(format!(
                "`{key}` names {}, which comes after it",
                self.name(from)
            ));
        }
        let made = self.stages[from].operation.links();
        let Some(kind) = made.makes else {
            return Err(format!(
                "`{key}` names {}, which makes nothing that it could take: it takes {}",
                self.name(from),
                alternatives(kinds)
            ));
        };
        if !kinds.contains(&kind) {
            return Err(format!(
                "`{key}` names {}, which makes {}, and it takes {}",
                self.name(from),
                kind.with_article(),
                alternatives(kinds)
            ));
        }
        // Its cells hold the numbers of trees, which nothing can be computed with (D387,
        // D435).
        if self.stages[from].operation.makes_crowns()
            && !matches!(
                self.stages[place].operation,
                Operation::TransformWith {
                    operator: Operator::Set,
                    bilinear: false,
                    ..
                }
            )
        {
            if matches!(self.stages[place].operation, Operation::WriteCog { .. }) {
                return Err(format!(
                    "`{key}` names {}, whose cells hold the numbers of trees, which are known \
                     when the run ends: its own `output` writes them as a GeoTIFF, and no COG \
                     can be made of them yet",
                    self.name(from)
                ));
            }
            return Err(format!(
                "`{key}` names {}, whose cells hold the numbers of trees: a `transform_with` with \
                 the operator `=` and without `bilinear` alone can take them",
                self.name(from)
            ));
        }
        // A stage in between that takes a matrix moves the points (OQ-321), and so does one
        // that takes them to another CRS.
        let at_end = self.stages[place].operation.links().at_end;
        let mut between = (from + 1..place).filter(|&at| self.moves(at));
        if let Some(moves) = between.next().filter(|_| !made.of_file && !at_end) {
            let have = if kind == ProductKind::Trees {
                "have"
            } else {
                "has"
            };
            return Err(format!(
                "`{key}` names {}, whose {kind} {have} the coordinates that the points had \
                 before {} moved them",
                self.name(from),
                self.name(moves)
            ));
        }
        Ok(from)
    }

    fn moves(&self, place: usize) -> bool {
        if matches!(self.stages[place].operation, Operation::TransformCrs { .. }) {
            return true;
        }
        let mut named = self.stages[place].connections.iter();
        named.any(|(_, uid)| {
            let maker = self.all.get(&**uid);
            maker.is_some_and(|&(maker, _)| {
                self.stages[maker].operation.links().makes == Some(ProductKind::Matrix)
            })
        })
    }
}

/// What a `local_maximum` has that only points can, where it looks at the cells of a raster
/// (ST-31).
fn refused_of_cells(stage: &Stage) -> Option<&'static str> {
    let Operation::LocalMaximum {
        attribute,
        record,
        store_in,
        ..
    } = &stage.operation
    else {
        return None;
    };
    if !stage.filter().is_empty() {
        Some(
            "with `connect` it looks at the cells of a raster, which a `filter` cannot choose: \
             `min_height` leaves out the low ones",
        )
    } else if attribute != canonical::Z {
        Some(
            "with `connect` it looks at the values of the cells of a raster, and `use_attribute` \
             has no meaning",
        )
    } else if *record {
        Some(
            "with `connect` it looks at the cells of a raster, which have no attributes for \
             `record_attributes`",
        )
    } else if store_in.is_some() {
        Some(
            "with `connect` it looks at the cells of a raster, and there are no points for \
             `store_in_attribute`",
        )
    } else {
        None
    }
}

/// These kinds in a sentence.
fn alternatives(kinds: &[ProductKind]) -> String {
    let kinds: Vec<_> = kinds.iter().map(|kind| kind.with_article()).collect();
    match kinds.split_last() {
        Some((last, before)) if !before.is_empty() => format!("{} or {last}", before.join(", ")),
        _ => kinds.concat(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Unsupported, catalogue};
    use super::*;

    const KINDS: [ProductKind; 4] = [
        ProductKind::Raster,
        ProductKind::Triangulation,
        ProductKind::Matrix,
        ProductKind::Trees,
    ];

    fn kinds_in(cell: &str) -> Vec<ProductKind> {
        let named = |kind: &ProductKind| cell.contains(&kind.with_article());
        KINDS.into_iter().filter(named).collect()
    }

    /// The tables of the specification and that of the code are the same.
    #[test]
    fn the_links_are_those_of_the_specification() {
        let spec = include_str!("../../../../docs/spec.md");
        let mut listed = Vec::new();
        for start in [
            "| Stage | Buffer need | `connect` names | Product |",
            "| Stage | Need of the buffer | Takes | Makes |",
        ] {
            // Those of phases 4 and 7 have the same heads.
            let tables = spec.split(start).skip(1);
            let lines = tables.flat_map(|table| {
                let lines = table.lines().skip(2);
                lines.take_while(|line| line.starts_with('|'))
            });
            for line in lines {
                let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
                let [stages, _, takes, makes] = cells[..] else {
                    panic!("{line}")
                };
                // Of phase 4 those that are read.
                for stage in stages.split(',') {
                    let name = stage.trim().split('`').nth(1).expect("a name");
                    let is_later = catalogue::unsupported(name) == Unsupported::Planned(4);
                    if is_later || stage.contains("with `output`") {
                        continue;
                    }
                    let found = links(name);
                    // Without `connect` the stage takes nothing, which is the same entry.
                    if stage.contains("with `connect`") || name != "local_maximum" {
                        // `connect1` a raster, `connect2` trees; or the kinds of `connect`.
                        let by_key: Vec<(&str, Vec<ProductKind>)> = match takes.contains('`') {
                            true => {
                                let keys = takes.split(", ").map(|of| of.split('`'));
                                keys.map(|mut of| {
                                    (of.nth(1).unwrap(), kinds_in(of.next().unwrap()))
                                })
                                .collect()
                            }
                            false if kinds_in(takes).is_empty() => Vec::new(),
                            false => vec![("connect", kinds_in(takes))],
                        };
                        let of = |takes: &Takes| (takes.key.as_str(), takes.kinds.to_vec());
                        let of_code: Vec<_> = found.takes.iter().map(of).collect();
                        assert_eq!(of_code, by_key, "{line}");
                    }
                    let made: Vec<_> = found.makes.iter().map(|kind| kind.to_string()).collect();
                    let is_made = |kind: &ProductKind| makes.contains(&kind.to_string());
                    let expected = KINDS
                        .into_iter()
                        .filter(is_made)
                        .map(|kind| kind.to_string());
                    assert_eq!(made, expected.collect::<Vec<_>>(), "{line}");
                    assert_eq!(found.of_run, makes.contains("of the run"), "{line}");
                    // These have a form without `connect` too.
                    let has_two = ["rasterize", "local_maximum", "hulls"].contains(&name);
                    assert_eq!(found.alone, found.takes.is_empty() || has_two, "{line}");
                    listed.push(name);
                }
            }
        }
        for (name, _) in LINKS {
            assert!(listed.contains(name), "{name} is not in the tables");
        }
    }
}
