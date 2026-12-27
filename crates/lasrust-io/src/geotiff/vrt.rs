//! The VRT of a run (IO-58): an XML file that shows the raster files of its
//! chunks as one, in the form that `gdalbuildvrt` writes for lasR.

use std::io::{self, Write};

use lasrust_core::NODATA;
use lasrust_core::crs::{Crs, CrsSource, parse_wkt, vertical};
use lasrust_core::grid::Grid;
use lasrust_core::raster::TILE_SIZE;

use super::{MOST, crs, refused, xml};
use crate::error::Error;
use crate::location::Location;
use crate::warning::{Warning, WarningKind};

/// Where GDAL finds this in the name of a file, it reads the name and no file.
const TEXT_OF_A_VRT: &str = "<VRTDataset";

/// Everything that a VRT says but for the names of its files.
#[derive(Clone, Debug)]
pub struct VrtPlan {
    location: Location,
    bands: Vec<String>,
    /// The text up to the first band.
    head: String,
    /// The columns, the rows, and the place in the VRT of each file.
    places: Vec<[u32; 4]>,
    size: [u32; 2],
    warnings: Vec<Warning>,
}

impl VrtPlan {
    /// The VRT at `location` of files with these grids, in the order of their
    /// chunks: where two overlap, a cell of the later one shows, unless it is
    /// no-data. Each file has a band for each name.
    ///
    /// # Errors
    ///
    /// No file or no band; grids of different resolutions, or that are not
    /// whole cells apart; more columns or rows together than GDAL counts,
    /// 2,147,483,647.
    pub fn new<'a, S: Into<String>>(
        location: &Location,
        grids: impl IntoIterator<Item = &'a Grid, IntoIter: Clone>,
        bands: impl IntoIterator<Item = S>,
        crs: Option<&Crs>,
    ) -> Result<Self, Error> {
        let refused = |reason: String| refused(location, reason);
        let grids = grids.into_iter();
        let bands: Vec<String> = bands.into_iter().map(Into::into).collect();
        let Some(first) = grids.clone().next().filter(|_| !bands.is_empty()) else {
            return Err(refused("it would show no raster".into()));
        };
        let r = first.resolution();
        let xmin = grids.clone().map(Grid::xmin).fold(f64::INFINITY, f64::min);
        let ymax = grids
            .clone()
            .map(Grid::ymax)
            .fold(f64::NEG_INFINITY, f64::max);
        let mut size = [0; 2];
        let mut places = Vec::new();
        for grid in grids {
            let cells = [(grid.xmin() - xmin) / r, (ymax - grid.ymax()) / r];
            // Each is aligned on the resolution, by itself.
            if grid.resolution() != r || cells.iter().any(|c| (c - c.round()).abs() > 0.01) {
                return Err(refused(format!(
                    "its files do not lie on one grid: cells of {r} from {xmin}, {ymax}, and of \
                     {} from {}, {}",
                    grid.resolution(),
                    grid.xmin(),
                    grid.ymax()
                )));
            }
            let extent = [grid.ncols(), grid.nrows()];
            for i in 0..2 {
                let end = cells[i].round() + f64::from(extent[i]);
                if end > MOST as f64 {
                    return Err(refused(format!(
                        "its files lie {end} cells of {r} apart, and GDAL reads at most {MOST}: \
                         use a larger resolution"
                    )));
                }
                size[i] = end.max(f64::from(size[i])) as u32;
            }
            let [x, y] = cells.map(|c| c.round() as u32);
            places.push([extent[0], extent[1], x, y]);
        }
        let mut head = format!(
            "<VRTDataset rasterXSize=\"{}\" rasterYSize=\"{}\">\n",
            size[0], size[1]
        );
        let (srs, lost) = srs(crs);
        if let Some(srs) = srs {
            head += "  <SRS>";
            xml::push(&mut head, &srs);
            head += "</SRS>\n";
        }
        let warning = |reason| Warning {
            location: location.clone(),
            kind: WarningKind::CrsNotWritten { reason },
        };
        let warnings = lost.map(warning).into_iter().collect();
        head += &format!("  <GeoTransform>{xmin}, {r}, 0, {ymax}, 0, -{r}</GeoTransform>\n");
        Ok(Self {
            location: location.clone(),
            bands,
            head,
            places,
            size,
            warnings,
        })
    }

    /// The columns and the rows of the whole.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// What the VRT does not hold of the CRS: at most one warning.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// Checks the name of a file before there is one: the names that
    /// [`write`](Self::write) takes.
    ///
    /// # Errors
    ///
    /// A name that holds `<VRTDataset`, which GDAL would not take for the name of a
    /// file.
    pub fn check_name(&self, name: &str) -> Result<(), Error> {
        if name.contains(TEXT_OF_A_VRT) {
            let reason = format!(
                "GDAL takes the name {name:?} for the text of a VRT, for it holds \
                 {TEXT_OF_A_VRT}: the file needs another name"
            );
            return Err(refused(&self.location, reason));
        }
        Ok(())
    }

    /// Writes the VRT, from its start to its end, in small pieces. `names` are
    /// the paths of the files from the directory of the VRT, with `/` between
    /// their parts, in the order of the grids of the plan.
    ///
    /// # Errors
    ///
    /// Those of `out`; a name that holds `<VRTDataset`, which GDAL would not
    /// take for the name of a file; and another number of names than of grids,
    /// a fault of the caller.
    pub fn write<S: AsRef<str>>(&self, names: &[S], mut out: impl Write) -> Result<(), Error> {
        if names.len() != self.places.len() {
            return Err(refused(
                &self.location,
                format!(
                    "{} files were named, and it was planned for {}",
                    names.len(),
                    self.places.len()
                ),
            ));
        }
        for name in names {
            self.check_name(name.as_ref())?;
        }
        self.text(names, &mut out).map_err(|error| Error::Output {
            location: self.location.to_string(),
            error,
        })
    }

    fn text<S: AsRef<str>>(&self, names: &[S], out: &mut impl Write) -> io::Result<()> {
        out.write_all(self.head.as_bytes())?;
        let mut text = String::new();
        for (band, name) in (1..).zip(&self.bands) {
            text.clear();
            text += &format!("  <VRTRasterBand dataType=\"Float32\" band=\"{band}\">\n");
            if !name.is_empty() {
                text += "    <Description>";
                xml::push(&mut text, name);
                text += "</Description>\n";
            }
            text += &format!(
                "    <NoDataValue>{NODATA}</NoDataValue>\n    <ColorInterp>{}</ColorInterp>\n",
                // As those of the bands of the files.
                if band == 1 { "Gray" } else { "Undefined" }
            );
            out.write_all(text.as_bytes())?;
            for (file, [ncols, nrows, x, y]) in names.iter().zip(&self.places) {
                text.clear();
                text += "    <ComplexSource>\n      <SourceFilename relativeToVRT=\"1\">";
                let file = file.as_ref();
                // Else GDAL could take it for the name of one of its drivers
                // or for a drive, and not for that of a file.
                text += "./";
                xml::push(&mut text, file);
                text += &format!(
                    "</SourceFilename>\n      <SourceBand>{band}</SourceBand>\n      \
                     <SourceProperties RasterXSize=\"{ncols}\" RasterYSize=\"{nrows}\" \
                     DataType=\"Float32\" BlockXSize=\"{TILE_SIZE}\" BlockYSize=\"{TILE_SIZE}\" />\n      \
                     <SrcRect xOff=\"0\" yOff=\"0\" xSize=\"{ncols}\" ySize=\"{nrows}\" />\n      \
                     <DstRect xOff=\"{x}\" yOff=\"{y}\" xSize=\"{ncols}\" ySize=\"{nrows}\" />\n      \
                     <NODATA>{NODATA}</NODATA>\n    </ComplexSource>\n"
                );
                out.write_all(text.as_bytes())?;
            }
            out.write_all(b"  </VRTRasterBand>\n")?;
        }
        out.write_all(b"</VRTDataset>\n")
    }
}

/// The CRS as GDAL reads it from a text: its WKT, else its EPSG codes. And what
/// is lost of it.
fn srs(crs: Option<&Crs>) -> (Option<String>, Option<String>) {
    let Some(crs) = crs else {
        return (None, None);
    };
    let info = crs.info();
    // The code given with a WKT is the one that the files hold as keys (DM-37).
    let by_code;
    let crs = match crs.source() {
        CrsSource::Wkt(wkt)
            if crs::has_codes(crs)
                && parse_wkt(wkt).is_ok_and(|of_wkt| {
                    [of_wkt.horizontal, of_wkt.vertical] != [info.horizontal, info.vertical]
                }) =>
        {
            by_code = Crs::from_codes(info.horizontal, info.vertical);
            &by_code
        }
        _ => crs,
    };
    match crs::wkt(crs) {
        Ok(Some(wkt)) => return (Some(xml::text(wkt).into_owned()), None),
        Ok(None) => {}
        Err(reason) => return (None, Some(reason)),
    }
    match (info.horizontal, info.vertical) {
        (Some(h), None) => (Some(format!("EPSG:{h}")), None),
        (Some(h), Some(v)) => match vertical::epsg(v) {
            Some(v) => (Some(format!("EPSG:{h}+{v}")), None),
            None => {
                let lost = format!(
                    "the vertical part of its CRS is not written: EPSG:{v} is not known to be a \
                     vertical CRS, and GDAL would read none at all; its horizontal part is, as \
                     EPSG:{h}"
                );
                (Some(format!("EPSG:{h}")), Some(lost))
            }
        },
        (None, _) if info.kind.is_none() => (None, None),
        (None, _) => {
            let lost = "its CRS is not written: it is known by GeoTIFF keys alone, or by a \
                        vertical code; the files that it lists hold what a GeoTIFF file can";
            (None, Some(lost.into()))
        }
    }
}
