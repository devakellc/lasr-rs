//! What the stages that write rasters share: the raster of a run while chunks merge into
//! it, and its files until they have their names.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use lasrust_core::{Grid, ReadTiles, Tile};
use lasrust_io::geotiff::remove_beside;

use crate::engine::RunKind;
use crate::output::{OutputError, OutputFile, OutputFiles, OutputPath};
use crate::pipeline::ConnectKey;
use crate::printable;
use crate::raster::{ChunkCells, Layout, MergedCells, Patch, Store, store_memory};
use crate::reads::ReadPlan;
use crate::runner::Error;

/// What a file name gets for the CRS that the raster does not hold (IO-56).
pub(super) const AUX: &str = ".aux.xml";

pub(super) fn of_grid(error: lasrust_core::Error) -> Error {
    Error::Stage(Box::new(error))
}

pub(super) fn of_output(error: OutputError) -> Error {
    Error::Run(Box::new(error))
}

/// The memory for the store of each raster of a run: of those that have a file for the
/// run and those that a `write_cog` takes, once each (IO-57).
pub(super) fn memory_of_store(plan: &ReadPlan<'_>, run: RunKind) -> u64 {
    let pipeline = plan.pipeline();
    let of_file = |stage: usize| pipeline.stages()[stage].operation().links().of_file;
    let stores = (0..pipeline.stages().len()).filter(|&stage| {
        let links = pipeline.stages()[stage].operation().links();
        if links.at_end {
            return pipeline
                .connection(stage, ConnectKey::Connect)
                .is_some_and(of_file);
        }
        let is_raster = links.makes == Some(crate::pipeline::ProductKind::Raster);
        let is_whole =
            plan.outputs().of_run(stage).is_some() || pipeline.taken_at_end(stage).is_some();
        is_raster && !links.of_file && is_whole
    });
    store_memory(run.budget, stores.count())
}

/// The raster of the run, into which chunks merge their cells.
pub(super) struct Merged {
    pub(super) cells: MergedCells,
    pub(super) layout: Layout,
    /// The file beside which it spills.
    pub(super) path: OutputPath,
    /// Once prepared.
    store: Option<Store>,
}

impl Merged {
    pub(super) fn new(cells: MergedCells, layout: Layout, path: OutputPath) -> Self {
        Self {
            cells,
            layout,
            path,
            store: None,
        }
    }

    /// What its scratch file takes at most when the store has so much memory.
    pub(super) fn scratch(&self, limit: u64) -> u64 {
        match self.layout.spills(limit) {
            true => self.layout.bytes(),
            false => 0,
        }
    }

    /// Makes its store, of at most so much memory.
    pub(super) fn prepare(&mut self, files: &OutputFiles, limit: u64) -> Result<(), Error> {
        let layout = self.layout.clone();
        self.store = Some(if layout.spills(limit) {
            let scratch = files.scratch(&self.path).map_err(of_output)?;
            Store::with_scratch(layout, limit, scratch)
        } else {
            Store::in_memory(layout)
        });
        Ok(())
    }

    pub(super) fn store(&self) -> Result<&Store, Error> {
        let store = self.store.as_ref();
        store.ok_or(Error::Misused("a raster before the run is prepared"))
    }

    pub(super) fn add(&self, cells: &ChunkCells, patch: &Patch) -> Result<(), Error> {
        let merged = self.store()?.merge(cells, patch);
        merged.map_err(|error| Error::Run(Box::new(error)))
    }

    /// The raster, after so many chunks of the run came to the stage, of which some
    /// failed. `None` when `stop_if` stopped them all (EN-47, D317), but not when no query
    /// meets a source: there is no chunk then, and the raster has no data (EN-46). `None`
    /// too when chunks failed and the others gave it no value (D319).
    pub(super) fn whole(&self, plan: &ReadPlan<'_>, chunks: u64, failed: u64) -> Option<&Store> {
        let store = self.store.as_ref()?;
        let is_stopped = chunks == 0 && !plan.chunks().is_empty();
        (!is_stopped && (failed == 0 || !store.is_empty())).then_some(store)
    }
}

/// What is told of a file of the run that is not written, since no chunk gave its raster a
/// value and some failed (D319).
pub(super) fn not_written(path: &OutputPath, failed: u64) -> String {
    format!(
        "{} was not written: no chunk gave it a value, and {failed} failed; a file that had the \
         name before was left as it was",
        printable(path.name())
    )
}

/// Writes the cells of a raster as long as the run goes on, which `check` says.
pub(super) fn while_running<T>(
    cells: &dyn ReadTiles,
    check: &(dyn Fn() -> Result<(), Error> + Sync),
    write: impl FnOnce(&dyn ReadTiles) -> Result<T, lasrust_io::Error>,
) -> Result<T, Error> {
    let cells = Checked {
        cells,
        check,
        stopped: Mutex::default(),
    };
    let written = write(&cells);
    let stopped = cells.stopped.into_inner();
    if let Some(stopped) = stopped.unwrap_or_else(PoisonError::into_inner) {
        return Err(stopped);
    }
    written.map_err(|error| Error::Run(Box::new(error)))
}

/// The cells of a raster that is written.
struct Checked<'a> {
    cells: &'a dyn ReadTiles,
    check: &'a (dyn Fn() -> Result<(), Error> + Sync),
    stopped: Mutex<Option<Error>>,
}

impl ReadTiles for Checked<'_> {
    fn grid(&self) -> &Grid {
        self.cells.grid()
    }

    fn band_count(&self) -> usize {
        self.cells.band_count()
    }

    fn band_name(&self, band: usize) -> &str {
        self.cells.band_name(band)
    }

    fn read_tile(&self, band: usize, tile: Tile, cells: &mut [f32]) -> io::Result<bool> {
        if let Err(error) = (self.check)() {
            let mut stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
            *stopped = Some(error);
            return Err(io::Error::other("the run ends"));
        }
        self.cells.read_tile(band, tile, cells)
    }
}

/// Writes the file beside a raster, when it has one.
pub(super) fn write_aux(
    files: &OutputFiles,
    path: Option<&OutputPath>,
    text: Option<&str>,
) -> Result<Option<OutputFile>, Error> {
    let Some((path, text)) = path.zip(text) else {
        return Ok(None);
    };
    let mut file = files.create(path).map_err(of_output)?;
    file.write_all(text.as_bytes()).map_err(|error| {
        of_output(OutputError::File {
            doing: "write",
            name: printable(path.name()).into_owned(),
            error,
        })
    })?;
    Ok(Some(file))
}

/// A raster that is written, with the file beside it, until they have their names.
pub(super) struct Files {
    pub(super) raster: OutputFile,
    pub(super) aux: Option<OutputFile>,
}

impl Files {
    /// Leaves them to wait for their names, closed.
    pub(super) fn close(&mut self) -> Result<(), Error> {
        self.raster.close().map_err(of_output)?;
        self.aux
            .as_mut()
            .map_or(Ok(()), |aux| aux.close().map_err(of_output))
    }

    /// Gives a raster and the file beside it their names, and removes what the old
    /// raster left there (IO-56). Gives the name, and what could not be removed.
    pub(super) fn commit(self, plan: &ReadPlan<'_>) -> Result<(String, Vec<String>), Error> {
        let path = self.raster.output().clone();
        self.raster.commit().map_err(of_output)?;
        let has_aux = self.aux.is_some();
        if let Some(aux) = self.aux {
            aux.commit().map_err(of_output)?;
        }
        // GDAL looks beside the name that it is given, which may be a link.
        let mut names = vec![PathBuf::from(path.name())];
        if names[0].is_symlink() {
            names.push(path.target().to_owned());
        }
        let mut warnings = Vec::new();
        for (number, name) in names.iter().enumerate() {
            let mut claims = plan.claims();
            let claims = Mutex::new(&mut *claims);
            let is_of_run = |path: &Path| {
                let mut claims = claims.lock().unwrap_or_else(PoisonError::into_inner);
                claims.holds(path)
            };
            if let Err(error) = remove_beside(name, has_aux && number == 0, is_of_run) {
                warnings.push(format!(
                    "{error}: it is of the raster that was replaced, and GDAL takes it for a part \
                     of the new one"
                ));
            }
        }
        Ok((path.name().to_owned(), warnings))
    }
}
