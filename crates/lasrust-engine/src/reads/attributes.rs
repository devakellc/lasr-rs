//! Attribute pruning (EN-11): which attributes a run decodes, from what its
//! stages say of themselves, backwards over the pipeline.

use std::collections::BTreeSet;

use lasrust_core::attribute::canonical;
use lasrust_io::las::Selection;

use crate::describe::{Description, Names, Product};
use crate::pipeline::{Operation, Pipeline};

/// The attributes that a run decodes: the two selections that a chunk schema
/// takes ([`lasrust_io::ChunkSchema::new`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    /// Those of every point that the run reads. For a run that writes points it
    /// is all but some, so that what only a later source has is told of (D194).
    pub all: Selection,
    /// Those whose values of buffer points something uses (D193): the filter and
    /// the flags of the reader, the conditions of the stages, and what they read,
    /// but for what `write_las` alone reads when it does not write the buffer.
    pub in_buffer: Selection,
}

impl Decoded {
    /// Those of a pipeline, whose stages say this of themselves.
    pub fn of(pipeline: &Pipeline, descriptions: &[Description]) -> Self {
        let mut all = Used::default();
        let mut in_buffer = Used::default();
        for (stage, description) in pipeline.stages().iter().zip(descriptions).rev() {
            let attributes = &description.attributes;
            all.before(attributes, &attributes.reads);
            // An attribute that a stage sets for every point is overwritten in
            // the buffer too, whatever it was read as.
            let of_core = matches!(
                stage.operation(),
                Operation::WriteLas {
                    keep_buffer: false,
                    ..
                }
            );
            if of_core {
                debug_assert!(matches!(description.product, Product::Points(_)));
                let of_filter = stage.filter().attributes().into_iter().collect();
                in_buffer.before(attributes, &Names::These(of_filter));
            } else {
                in_buffer.before(attributes, &attributes.reads);
            }
        }
        Self {
            all: selection(union(&all.values, &Names::These(all.present))),
            in_buffer: selection(in_buffer.values),
        }
    }
}

/// What is used of the points at a place of the pipeline.
#[derive(Default)]
struct Used {
    /// The attributes whose values are.
    values: Names,
    /// Those that must be there, whatever they hold: a stage writes them (ST-4).
    present: BTreeSet<String>,
}

impl Used {
    /// Goes back over a stage, which reads `reads`.
    fn before(&mut self, stage: &crate::describe::Attributes, reads: &Names) {
        let kept = without(&self.values, &stage.removes);
        let kept = without(&kept, &Names::These(stage.writes.clone()));
        self.values = union(&kept, reads);
        // What was removed has to be added again before it is written.
        self.present.retain(|name| !stage.removes.contains(name));
        self.present.extend(stage.writes.iter().cloned());
    }
}

/// The names of `a` that are not among those of `b`.
fn without(a: &Names, b: &Names) -> Names {
    let not_in = |set: &BTreeSet<String>, other: &Names| {
        set.iter().filter(|n| !other.contains(n)).cloned().collect()
    };
    match (a, b) {
        (Names::These(a), b) => Names::These(not_in(a, b)),
        (Names::AllBut(a), Names::These(b)) => Names::AllBut(a | b),
        // Those that `b` leaves out and `a` does not.
        (a @ Names::AllBut(_), Names::AllBut(b)) => {
            Names::These(b.iter().filter(|n| a.contains(n)).cloned().collect())
        }
    }
}

fn union(a: &Names, b: &Names) -> Names {
    match (a, b) {
        (Names::These(a), Names::These(b)) => Names::These(a | b),
        (Names::AllBut(a), Names::AllBut(b)) => Names::AllBut(a & b),
        (Names::AllBut(but), Names::These(these)) | (Names::These(these), Names::AllBut(but)) => {
            Names::AllBut(but - these)
        }
    }
}

fn selection(names: Names) -> Selection {
    match names {
        // Always decoded (DM-7).
        Names::These(mut names) => {
            for name in [canonical::X, canonical::Y, canonical::Z] {
                names.remove(name);
            }
            Selection::of(names)
        }
        Names::AllBut(names) => Selection::all_but(names),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::describe::describe;
    use crate::pipeline;

    fn of(stages: &str) -> Decoded {
        let text = format!(
            r#"{{"pipeline":[{{"algoname":"build_catalog","files":["a.las"]}},{stages}]}}"#
        );
        let pipeline = pipeline::read(text.as_bytes()).unwrap().pipeline;
        Decoded::of(&pipeline, &describe(&pipeline))
    }

    const READER: &str = r#"{"algoname":"reader","filter":["-drop_withheld"]}"#;
    const WRITER: &str = r#"{"algoname":"write_las","output":"o.las"}"#;

    /// Over the stages of the format, whose every form of a set of names occurs.
    #[test]
    fn what_is_used_before_each_stage() {
        let edit = r#"{"algoname":"edit_attribute","attribute":"UserData","value":1}"#;
        let some = r#"{"algoname":"edit_attribute","attribute":"UserData","value":1,"filter":["Intensity > 5"]}"#;
        let raster = r#"{"algoname":"rasterize","res":1,"window":1,"method":["userdata_max"],"output":"o.tif"}"#;
        let remove = r#"{"algoname":"remove_attributes","names":["UserData","NIR"]}"#;
        let keep = r#"{"algoname":"remove_attributes","keep":["UserData"]}"#;
        let names = |n: &[&str]| Selection::of(n.iter().copied());
        let but = |n: &[&str]| Selection::all_but(n.iter().copied());
        for (stages, all, in_buffer) in [
            (vec![], names(&["Withheld"]), names(&["Withheld"])),
            (
                vec![raster],
                names(&["Withheld", "UserData"]),
                names(&["Withheld", "UserData"]),
            ),
            // Set for every point: it must be there, and its values are not used.
            (
                vec![edit, raster],
                names(&["Withheld", "UserData"]),
                names(&["Withheld"]),
            ),
            (
                vec![some, raster],
                names(&["Withheld", "UserData", "Intensity"]),
                names(&["Withheld", "UserData", "Intensity"]),
            ),
            (
                vec![remove, raster],
                names(&["Withheld"]),
                names(&["Withheld"]),
            ),
            (vec![WRITER], but(&[]), names(&["Withheld"])),
            (
                vec![remove, WRITER],
                but(&["UserData", "NIR"]),
                names(&["Withheld"]),
            ),
            (
                vec![raster, remove, WRITER],
                but(&["NIR"]),
                names(&["Withheld", "UserData"]),
            ),
            (
                vec![keep, WRITER],
                names(&["Withheld", "UserData"]),
                names(&["Withheld"]),
            ),
            (vec![WRITER, keep, WRITER], but(&[]), names(&["Withheld"])),
            (vec![edit, WRITER], but(&[]), names(&["Withheld"])),
        ] {
            let mut list = vec![READER];
            list.extend(&stages);
            let found = of(&list.join(","));
            assert_eq!(found, Decoded { all, in_buffer }, "{stages:?}");
        }
        let with_buffer = r#"{"algoname":"write_las","output":"o.las","keep_buffer":true}"#;
        let found = of(&[READER, remove, with_buffer].join(","));
        assert_eq!(found.in_buffer, but(&["UserData", "NIR"]));
    }
}
