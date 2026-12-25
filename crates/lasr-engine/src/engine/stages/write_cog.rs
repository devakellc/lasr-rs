//! `write_cog` (IO-60): the raster of an earlier stage as one Cloud Optimized GeoTIFF.

use std::error::Error as StdError;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use lasr_core::{Cell, Crs, PointCloud, RasterView, ReadTiles};
use lasr_io::Location;
use lasr_io::geotiff::{CogPlan, Scratch};

use super::raster_files::{
    AUX, Files, Merged, memory_of_store, not_written, of_grid, of_output, while_running, write_aux,
};
use super::rasterize::{moved_before, raster_of_run};
use crate::engine::{Ending, Execute, Needs, RunKind, Setup, StageChunk, StageRun};
use crate::output::{OutputFiles, OutputPath, ScratchFile};
use crate::pipeline::{ConnectKey, Operation};
use crate::plan;
use crate::raster::{Block, ChunkCells, Layout, Merge, MergedCells, Patch};
use crate::reads::ReadPlan;
use crate::result::StageResult;
use crate::runner::Error;

type Refusal = Box<dyn StdError + Send + Sync>;

/// The stage.
pub(super) struct WriteCog<'p, 'c> {
    plan: &'p ReadPlan<'c>,
    file: CogPlan,
    path: OutputPath,
    aux: Option<OutputPath>,
    /// Of the raster of a `load_raster`, its place in the pipeline and the cells of the
    /// run. Any other maker has the raster of the run when it has finished.
    of_file: Option<(usize, Merged)>,
    /// The memory of the store of the run.
    limit: u64,
}

impl<'p, 'c> WriteCog<'p, 'c> {
    pub(super) fn new(setup: &Setup<'p, 'c>, warnings: &mut Vec<String>) -> Result<Self, Refusal> {
        let (plan, index) = (setup.plan(), setup.index());
        let pipeline = plan.pipeline();
        let missing = || Refusal::from("a stage without a raster or an output is planned");
        let Operation::WriteCog { resampling } = setup.stage().operation() else {
            return Err(missing());
        };
        let from = setup
            .connection(ConnectKey::Connect)
            .ok_or_else(missing)?
            .stage;
        let path = plan.outputs().of_run(index).ok_or_else(missing)?.clone();
        let names = pipeline.bands(from);
        let chunks = plan.chunks();
        let independent = pipeline.catalog().independent_files;
        // The raster of a stage lies where the points were there, that of a file where they
        // are here.
        let maker = Setup::of(plan, from);
        let (cells, crs) = match plan.raster(from) {
            Some(file) => {
                let res = file.grid().placement().width;
                let moved = moved_before(setup)?;
                let cells = MergedCells::behind(chunks, moved, res, res, independent)?;
                let own: Option<Crs> = file.whole_crs().cloned();
                (cells, own.map_or_else(|| setup.crs(), |crs| Ok(Some(crs)))?)
            }
            None => {
                let cells = raster_of_run(&maker)?.ok_or_else(missing)?;
                (cells, maker.crs()?)
            }
        };
        let location = Location::Local(PathBuf::from(path.name()));
        let grid = *cells.grid();
        let file = CogPlan::new(
            &location,
            &grid,
            names.iter().cloned(),
            crs.as_ref(),
            *resampling,
        )?;
        for warning in file.warnings() {
            let warning = warning.to_string();
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        let aux = file.aux_xml().map(|_| {
            let mut claims = plan.claims();
            claims.claim_beside(&setup.name().to_string(), &path, AUX)
        });
        let of_file = plan.raster(from).map(|_| -> Result<_, Refusal> {
            let layout = Layout::new(grid, names.into_iter().map(|name| (name, Merge::First)))?;
            Ok((from, Merged::new(cells, layout, path.clone())))
        });
        Ok(Self {
            plan,
            file,
            aux: aux.transpose().map_err(|error| error.of_owner())?,
            of_file: of_file.transpose()?,
            path,
            limit: 0,
        })
    }
}

/// The cells that a chunk writes, from its window of a raster file, whose cells lie on the
/// lines of those of the run (D258), but may begin and end elsewhere.
fn patch(window: &dyn RasterView, layout: &Layout, cells: &ChunkCells) -> Patch {
    let block = cells.block();
    let mut patch = Patch::of_block(layout, block.clone());
    if block.is_empty() || window.rows().is_empty() || window.cols().is_empty() {
        return patch;
    }
    let grid = cells.grid();
    let first = Cell { row: 0, col: 0 };
    let ([x, y], [x0, y0]) = (window.centre(first), grid.centre(first));
    // How many cells of the run lie before the first of the file.
    let before = |distance: f64| (distance / grid.resolution()).round() as i64;
    let (rows_before, cols_before) = (before(y0 - y), before(x - x0));
    let within = |of: &std::ops::Range<u32>, before: i64, own: &std::ops::Range<u32>| {
        let shifted = |at: u32| i64::from(at) + before;
        let start = shifted(of.start).max(i64::from(own.start));
        let end = shifted(of.end).min(i64::from(own.end)).max(start);
        // Within a range of `u32`, or empty.
        u32::try_from(start).unwrap_or(0)..u32::try_from(end).unwrap_or(0)
    };
    let shared = Block {
        rows: within(&window.rows(), rows_before, &block.rows),
        cols: within(&window.cols(), cols_before, &block.cols),
    };
    let there = |at: u32, before: i64| (i64::from(at) - before) as u32;
    let cols = there(shared.cols.start, cols_before);
    let cols = cols..cols + shared.cols.len() as u32;
    let mut line = vec![0.0; cols.len()];
    for row in shared.rows.clone() {
        let of_file = there(row, rows_before);
        window.copy_block(0, of_file..of_file + 1, cols.clone(), &mut line);
        for (col, value) in shared.cols.clone().zip(&line) {
            let cell = Cell { row, col };
            if let (Some(_), Some(slot)) = (cells.rank(cell), patch.slot(cell)) {
                patch.add(0, slot, *value);
            }
        }
    }
    patch
}

/// Where the overviews wait beyond the memory for them.
struct OnDisk(ScratchFile);

impl Scratch for OnDisk {
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()> {
        self.0.write_all_at(bytes, at)
    }

    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()> {
        self.0.read_exact_at(bytes, at)
    }
}

/// What the run made.
#[derive(Default)]
pub(super) struct Sum {
    files: Option<Files>,
    /// The chunks that came to the stage, and those of them that failed.
    chunks: u64,
    failed: u64,
}

impl Execute for WriteCog<'_, '_> {
    type State = ();
    type Part = ();
    /// The cells of a chunk, until it can no longer fail.
    type Output = Option<(ChunkCells, Patch)>;
    type Sum = Sum;

    fn told(&mut self, run: RunKind) {
        self.limit = memory_of_store(self.plan, run);
    }

    fn needs(&self, _: usize) -> Needs {
        let merged = self.of_file.as_ref();
        Needs {
            run: merged.map_or(0, |(_, merged)| merged.layout.memory(self.limit)),
            ..Needs::default()
        }
    }

    fn ending(&self, threads: usize, spare: u64) -> Ending {
        let working = self.file.within(2 * threads, spare);
        let merged = self.of_file.as_ref();
        let of_store = merged.map_or(0, |(_, merged)| merged.scratch(self.limit));
        Ending {
            memory: self.file.memory(working),
            scratch: of_store + self.file.scratch(working.keep),
        }
    }

    fn prepare(&mut self, files: &OutputFiles) -> Result<(), Error> {
        let limit = self.limit;
        let merged = self.of_file.as_mut();
        merged.map_or(Ok(()), |(_, merged)| merged.prepare(files, limit))
    }

    fn begin(&self, _: &StageChunk<'_>) -> Result<(), Error> {
        Ok(())
    }

    fn points(&self, _: &StageChunk<'_>, _: &mut Arc<PointCloud>) -> Result<(), Error> {
        Ok(())
    }

    fn take(&self, _: &StageChunk<'_>, (): &mut (), (): ()) -> Result<(), Error> {
        Ok(())
    }

    fn end(&self, chunk: &StageChunk<'_>, (): ()) -> Result<Self::Output, Error> {
        let Some((from, merged)) = &self.of_file else {
            return Ok(None);
        };
        let going_on = || chunk.runner().check();
        let window = self.plan.read_raster(*from, chunk.plan(), going_on)?;
        let cells = merged.cells.of(chunk.plan()).map_err(of_grid)?;
        let patch = chunk
            .runner()
            .compute(|| patch(&window, &merged.layout, &cells))?;
        Ok(Some((cells, patch)))
    }

    fn merge(&self, _: &StageChunk<'_>, made: &mut Self::Output) -> Result<(), Error> {
        match (&self.of_file, made.take()) {
            (Some((_, merged)), Some((cells, patch))) => merged.add(&cells, &patch),
            _ => Ok(()),
        }
    }

    fn join(
        &self,
        _: &StageRun<'_>,
        sum: &mut Sum,
        _: &plan::Chunk,
        made: Option<Self::Output>,
    ) -> Result<(), Error> {
        sum.chunks += 1;
        sum.failed += u64::from(made.is_none());
        Ok(())
    }

    fn finish(&self, run: &StageRun<'_>, sum: &mut Sum) -> Result<(), Error> {
        let raster: Option<&dyn ReadTiles> = match &self.of_file {
            Some((_, merged)) => match merged.whole(self.plan, sum.chunks, sum.failed) {
                Some(store) => Some(store),
                None => None,
            },
            None => run.connected_raster(),
        };
        let Some(raster) = raster else {
            if sum.failed > 0 {
                run.warn(not_written(&self.path, sum.failed));
            }
            return Ok(());
        };
        let out = run.files().create(&self.path).map_err(of_output)?;
        let mut scratch = || -> io::Result<Box<dyn Scratch>> {
            let file = run.files().scratch(&self.path);
            Ok(Box::new(OnDisk(file.map_err(io::Error::other)?)))
        };
        let working = self
            .file
            .within(2 * run.pool().threads().get(), run.spare());
        let (raster, _) = while_running(raster, &|| run.check(), |cells| {
            let pool = run.pool().own();
            self.file.write(cells, pool, working, &mut scratch, out)
        })?;
        let aux = write_aux(run.files(), self.aux.as_ref(), self.file.aux_xml())?;
        // The engine sends them to the disk, and then `result` gives them their names.
        sum.files = Some(Files { raster, aux });
        Ok(())
    }

    fn result(&self, run: &StageRun<'_>, sum: Sum) -> Result<Option<StageResult>, Error> {
        let mut names = Vec::new();
        if let Some(files) = sum.files {
            let (name, warnings) = files.commit(self.plan)?;
            warnings.iter().for_each(|warning| run.warn(warning));
            names.push(name);
        }
        Ok(Some(StageResult::WriteCog(names)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::rasterize::tests::{Directory, planned};
    use super::super::{Making, made};
    use super::*;
    use crate::engine::Outlook;
    use crate::raster::{Store, store_memory};

    const MIB: u64 = 1 << 20;

    fn raster(uid: &str, output: &str) -> Value {
        json!({"algoname": "rasterize", "res": 0.05, "window": 0.05, "method": "max",
            "uid": uid, "output": output})
    }

    fn cog(uid: &str, output: &str) -> Value {
        json!({"algoname": "write_cog", "connect": uid, "output": output})
    }

    /// The needs of the stages of a plan, by their places.
    fn needs(plan: &ReadPlan<'_>, budget: u64) -> Vec<Needs> {
        let mut making = Making::default();
        let stages = 0..plan.pipeline().stages().len();
        let needs = stages.map(|index| {
            let stage = made(&Setup::of(plan, index), &mut making).unwrap();
            stage.map_or(Needs::default(), |mut stage| {
                stage.told(RunKind {
                    budget,
                    keep_going: false,
                });
                stage.needs(2)
            })
        });
        needs.collect()
    }

    /// A raster file over the grid of the run of [`planned`], of 0.05 m.
    fn file(dir: &Directory) -> String {
        let path = dir.0.join("loaded.tif").to_str().unwrap().to_owned();
        planned(&json!([raster("r", "a.tif")]), |plan| {
            let cells = raster_of_run(&Setup::of(plan, 1)).unwrap().unwrap();
            let layout = Layout::new(*cells.grid(), [("max", Merge::Max)]).unwrap();
            let store = Store::in_memory(layout);
            let location = Location::Local(PathBuf::from(&path));
            let names = ["max".to_owned()];
            let file = lasr_io::geotiff::GeoTiffPlan::new(&location, cells.grid(), names, None);
            let out = std::fs::File::create(&path).unwrap();
            file.unwrap().write(&store, None, 2, out).unwrap();
        });
        path
    }

    /// IO-57: the budget is divided among the stores there are, one for each raster of
    /// the run, whoever writes it and however often.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn each_store_counts_once() {
        let dir = Directory::new("stores");
        let load = json!({"algoname": "load_raster", "uid": "f", "file": file(&dir)});
        let budget = 64 * MIB;
        for (stages, stores) in [
            (json!([raster("r", "a.tif")]), 1),
            (json!([raster("r", "a.tif"), cog("r", "c.tif")]), 1),
            (
                json!([raster("r", ""), cog("r", "c.tif"), cog("r", "d.tif")]),
                1,
            ),
            (
                json!([
                    raster("r", "*_a.tif"),
                    cog("r", "c.tif"),
                    raster("s", "b.tif")
                ]),
                2,
            ),
            (json!([raster("r", "*_a.tif"), raster("s", "b.tif")]), 1),
            (
                json!([
                    load,
                    cog("f", "c.tif"),
                    cog("f", "d.tif"),
                    raster("s", "b.tif")
                ]),
                3,
            ),
        ] {
            planned(&stages, |plan| {
                let run = RunKind {
                    budget,
                    keep_going: false,
                };
                let each = store_memory(budget, stores);
                assert_eq!(memory_of_store(plan, run), each, "{stages}");
                // Each of them takes all of its part, and nothing else does.
                let all = needs(plan, budget)
                    .iter()
                    .map(|needs| needs.run)
                    .sum::<u64>();
                assert!(all <= stores as u64 * each, "{stages}: {all}");
                assert!(all > stores as u64 * each * 2 / 5, "{stages}: {all}");
            });
        }
    }

    /// EN-22, EN-23: the store of the cells of a file is that of the COG, as large as the
    /// budget lets it be, and the end of the run takes what the chunks leave.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn what_a_cog_needs_is_told() {
        let dir = Directory::new("needs");
        let load = json!({"algoname": "load_raster", "uid": "f", "file": file(&dir)});
        for (maker, uid, place) in [(raster("r", ""), "r", 1), (load, "f", 2)] {
            planned(&json!([maker, cog(uid, "c.tif")]), |plan| {
                let cells = raster_of_run(&Setup::of(plan, 1));
                let of = |budget| needs(plan, budget)[place].run;
                assert_eq!(of(16 * MIB), 4 * MIB);
                let most = of(1 << 40);
                let grid = *cells.unwrap().unwrap().grid();
                let tiles = u64::from(grid.tile_rows()) * u64::from(grid.tile_cols());
                // Of a file each cell has its writer beside it.
                assert_eq!(most, tiles * place as u64 * MIB);
                let look = |budget| {
                    let run = RunKind {
                        budget,
                        keep_going: false,
                    };
                    Outlook::new(plan, run, 16).unwrap()
                };
                let [small, large] = [100 * MIB, 1 << 40].map(look);
                for look in [&small, &large] {
                    assert!(look.ending.memory <= look.chunk_memory);
                    assert_eq!(look.warnings, [""; 0]);
                }
                assert!(large.ending.memory > small.ending.memory);
                assert_eq!(large.ending.scratch, 0);
                let tight = look(16 * MIB);
                assert!(tight.ending.scratch >= most, "{tight:?}");
                assert!(tight.warnings[0].contains("write_cog"), "{tight:?}");
                assert!(tight.warnings[0].contains("may exceed the budget"));
            });
        }
    }

    /// EN-23: the scratch files of all stages count, for the store of the raster and for the
    /// overviews of each COG.
    #[test]
    #[cfg_attr(miri, ignore = "it needs the file system")]
    fn the_scratch_files_of_all_stages_are_told() {
        let of = |cogs: usize| {
            let names = ["c.tif", "d.tif"];
            let mut stages = vec![raster("r", "a.tif")];
            stages.extend(names[..cogs].iter().map(|name| cog("r", name)));
            let mut scratch = 0;
            planned(&json!(stages), |plan| {
                let run = RunKind {
                    budget: 16 * MIB,
                    keep_going: false,
                };
                scratch = Outlook::new(plan, run, 16).unwrap().ending.scratch;
            });
            scratch
        };
        let [store, one, two] = [0, 1, 2].map(of);
        assert!(store > 0 && one > store, "{store} {one}");
        assert_eq!(two - one, one - store);
    }
}
