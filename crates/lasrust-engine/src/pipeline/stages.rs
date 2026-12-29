//! Constructors of stages that mirror lasR's `src/LASRapi/api.h` (EN-3): the
//! same names, the same arguments in the same order and the same checks, the
//! defaults of lasR given with each. A stage that lasrust does not support
//! has no constructor.
//!
//! `filter` holds the conditions of a stage, `&[]` for none. A default that
//! lasR writes as a value that means nothing (-99999, 0xFF, a depth of -1) is
//! `None` here, and an argument that lasR ignores (`select`) is left out.
//! A filter or a metric that cannot be read (FX-1 to FX-10, FX-16) is an error
//! of every constructor that takes one.
//!
//! ```
//! use lasrust_engine::pipeline::{CatalogOptions, Options, Pipeline, stages};
//! use lasrust_io::Location;
//!
//! let files = vec![Location::parse("tiles")?];
//! let pipeline = Pipeline::new(
//!     CatalogOptions::new(files),
//!     Options::default(),
//!     vec![
//!         stages::reader_coverage(&["Classification == 2"], None)?,
//!         stages::rasterize(1.0, 1.0, &["max"], &[], "ground.tif", None)?,
//!     ],
//! )?;
//! assert_eq!(pipeline.stages()[1].uid(), Some("stage-2"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use lasrust_algo::focal::Function;
use lasrust_algo::pit_fill::Parameters;
use lasrust_algo::{layers, walker};
use lasrust_core::attribute::canonical;
use lasrust_core::{Attribute, BoundingBox};
use lasrust_io::Location;

use super::json::{scaling, storage};
use super::{
    Area, Cloth, ConnectKey, CopcOptions, Densification, Exposed, Extreme, Matrix, Metrics,
    Operation, Operator, PipelineError, PixelMethod, Queries, Query, Stage, StageName,
    StopCondition, Tops, Windows,
};

type Result = std::result::Result<Stage, PipelineError>;

fn owned(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|&text| text.to_owned()).collect()
}

fn refused(algoname: &str, reason: impl Into<String>) -> PipelineError {
    PipelineError::Stage {
        stage: StageName::new(None, algoname),
        reason: reason.into(),
    }
}

/// A stage that has neither a filter nor an output.
fn plain(operation: Operation) -> Result {
    Stage::new(operation, Vec::new(), "")
}

/// Adds an extra-bytes attribute (ST-5). `data_type` is one of `uchar`,
/// `char`, `ushort`, `short`, `uint`, `int`, `uint64`, `int64`, `float` and
/// `double`; lasR's scale is 1 and its offset 0.
///
/// # Errors
///
/// Another `data_type`, an empty name, a scale of 0, a scale or an offset that
/// is not finite.
pub fn add_attribute(
    data_type: &str,
    name: &str,
    description: &str,
    scale: f64,
    offset: f64,
) -> Result {
    let refused = |reason| refused("add_attribute", reason);
    plain(Operation::AddAttribute(Box::new(Attribute::new(
        name.to_owned(),
        storage(data_type).map_err(refused)?,
        scaling(scale, offset).map_err(refused)?,
        description.to_owned(),
    ))))
}

/// Adds `R`, `G` and `B` (ST-7).
///
/// # Errors
///
/// None.
pub fn add_rgb() -> Result {
    plain(Operation::AddRgb)
}

/// Deletes the points that match the filter (EN-29).
///
/// # Errors
///
/// No condition: a document may say so and delete every point, lasR's
/// constructor does not.
pub fn delete_points(filter: &[&str]) -> Result {
    let stage = Stage::new(Operation::DeletePoints, owned(filter), "")?;
    if stage.filter().is_empty() {
        return Err(refused("filter", "`delete_points` needs a filter"));
    }
    Ok(stage)
}

/// Sets an attribute of the points that match the filter (ST-4); lasR's
/// value is 0.
///
/// # Errors
///
/// No attribute, or a coordinate; a value that is not finite.
pub fn edit_attribute(filter: &[&str], attribute: &str, value: f64) -> Result {
    let operation = Operation::EditAttribute {
        attribute: attribute.to_owned(),
        value,
    };
    Stage::new(operation, owned(filter), "")
}

/// Prints what the header of each file says (ST-2).
///
/// # Errors
///
/// None.
pub fn info() -> Result {
    plain(Operation::Info)
}

/// Makes a raster of metrics (ST-8). lasR's metric is `max`; its R function
/// gives `window` the value of `res`; without `ofile`, empty, the raster is
/// not written.
///
/// # Errors
///
/// A `res` that is not above 0, no metric, a `window` or a `default_value`
/// that is not finite.
pub fn rasterize(
    res: f64,
    window: f64,
    operators: &[&str],
    filter: &[&str],
    ofile: &str,
    default_value: Option<f32>,
) -> Result {
    let method = Metrics::new(owned(operators))
        .map_err(|e| refused("rasterize", format!("`operators`: {e}")))?;
    let operation = Operation::Rasterize {
        res,
        window,
        method,
        default_value,
    };
    Stage::new(operation, owned(filter), ofile)
}

/// Writes the values of the triangulation of the stage whose identifier is `connect` at
/// the centres of the cells (ST-12): a terrain model of ground points, say. Without
/// `ofile`, empty, the raster is not written.
///
/// # Errors
///
/// A `res` that is not above 0.
pub fn rasterize_triangulation(res: f64, connect: &str, ofile: &str) -> Result {
    let operation = Operation::RasterizeTriangulation { res };
    Ok(Stage::new(operation, Vec::new(), ofile)?.with_connect(connect))
}

/// Makes a raster of the canopy without pits (ST-16), of all points or of the first
/// returns. lasR's `res` is 0.5, its `freeze_distance` 1, where 0 takes it from the
/// density, and its `height_buffer` 0.5; without `ofile`, empty, the raster is not
/// written.
///
/// In a run of several chunks, triangles of a chunk can differ from those of the whole
/// near its edges, and with them some cells: a larger `buffer` of the run brings them
/// closer. Between files that do not touch such a run has no data, where one chunk has
/// what its triangles span.
///
/// Behind a matrix the raster has values in the whole box around the moved region: beside
/// a query that was turned it goes on as far as the buffer.
///
/// # Errors
///
/// A `res` or a `height_buffer` that is not above 0, a `freeze_distance` below 0.
pub fn spikefree(
    res: f64,
    freeze_distance: f64,
    height_buffer: f64,
    filter: &[&str],
    ofile: &str,
) -> Result {
    let operation = Operation::Spikefree {
        res,
        freeze_distance,
        height_buffer,
    };
    Stage::new(operation, owned(filter), ofile)
}

/// Makes a raster of the values around each cell of that of the stage whose identifier is
/// `connect` (ST-21): of the cells whose centres are within half of `size` of its own,
/// in the unit of the coordinates. Each of its bands is filtered. A cell without data
/// gets a value when there is one around it. Without `ofile`, empty, the raster is not
/// written.
///
/// Behind a matrix the raster has values in the whole box around the moved region: beside
/// a query that was turned it goes on as far as the buffer.
///
/// # Errors
///
/// A `size` below 0.
pub fn focal(connect: &str, size: f64, fun: Function, ofile: &str) -> Result {
    let function = fun;
    let stage = Stage::new(Operation::Focal { size, function }, Vec::new(), ofile)?;
    Ok(stage.with_connect(connect))
}

/// Fills the pits and takes off the spikes of the canopy raster of the stage whose
/// identifier is `connect` (ST-22), which has one band. Without `ofile`, empty, the
/// raster is not written.
///
/// The cells along the edge of the data and around each larger gap in it are taken for
/// spikes and lose their value: one line of them with a `dil_radius` of 0, and far more
/// with a larger one, more than half of a small raster with 2.
///
/// Behind a matrix the raster has values in the whole box around the moved region: beside
/// a query that was turned it goes on as far as the buffer.
///
/// # Errors
///
/// None.
pub fn pit_fill(connect: &str, parameters: Parameters, ofile: &str) -> Result {
    let stage = Stage::new(Operation::PitFill { parameters }, Vec::new(), ofile)?;
    Ok(stage.with_connect(connect))
}

/// Reads the whole catalog (ST-1). A `depth` limits that of octree sources
/// (FX-6).
///
/// # Errors
///
/// A filter that cannot be read.
pub fn reader_coverage(filter: &[&str], depth: Option<u32>) -> Result {
    reader(Vec::new(), filter, depth)
}

/// Reads discs, one chunk each (DM-19). `r` holds a radius for each centre, or
/// one for all.
///
/// # Errors
///
/// No centre, lists of other lengths, a radius that is not above 0, a filter
/// that cannot be read.
pub fn reader_circles(
    xc: &[f64],
    yc: &[f64],
    r: &[f64],
    filter: &[&str],
    depth: Option<u32>,
) -> Result {
    if xc.len() != yc.len() {
        return Err(refused("reader", "`xc` and `yc` differ in length"));
    }
    if r.len() != xc.len() && r.len() != 1 {
        let reason = "`r` holds neither one radius nor one for each centre";
        return Err(refused("reader", reason));
    }
    let radius = r.iter().cycle();
    let circles = xc.iter().zip(yc).zip(radius);
    let queries = circles.map(|((&x, &y), &radius)| Query::Circle { x, y, radius });
    some_queries(queries.collect(), filter, depth)
}

/// Reads rectangles, one chunk each (DM-19).
///
/// # Errors
///
/// No rectangle, lists of other lengths, a rectangle whose minimum is above
/// its maximum, a filter that cannot be read.
pub fn reader_rectangles(
    xmin: &[f64],
    ymin: &[f64],
    xmax: &[f64],
    ymax: &[f64],
    filter: &[&str],
    depth: Option<u32>,
) -> Result {
    if [ymin, xmax, ymax].iter().any(|l| l.len() != xmin.len()) {
        let reason = "`xmin`, `ymin`, `xmax` and `ymax` differ in length";
        return Err(refused("reader", reason));
    }
    let boxes = (0..xmin.len()).map(|i| BoundingBox::new(xmin[i], ymin[i], xmax[i], ymax[i]));
    let queries: std::result::Result<Vec<Query>, _> =
        boxes.map(|b| b.map(Query::Rectangle)).collect();
    let queries = queries.map_err(|e| refused("reader", e.to_string()))?;
    some_queries(queries, filter, depth)
}

/// Reads the points in polygons, a `POLYGON` or a `MULTIPOLYGON` in WKT (ST-41), one chunk
/// for each box of [`Area::boxes`]: a reader of a fork of lasR.
///
/// # Errors
///
/// A WKT that is none of these, a filter that cannot be read.
pub fn reader_polygons(aoi: &str, filter: &[&str], depth: Option<u32>) -> Result {
    let area = Area::from_wkt(aoi).map_err(|error| refused("reader", format!("`aoi`: {error}")))?;
    let boxes = area.boxes().iter().copied().map(Query::Rectangle);
    let queries = Queries::within(boxes.collect(), area);
    let mut filter = owned(filter);
    filter.extend(depth.map(|depth| format!("-depth {depth}")));
    Stage::new(Operation::Reader(queries), filter, "")
}

fn some_queries(queries: Vec<Query>, filter: &[&str], depth: Option<u32>) -> Result {
    if queries.is_empty() {
        return Err(refused("reader", "it is given no query"));
    }
    reader(queries, filter, depth)
}

fn reader(queries: Vec<Query>, filter: &[&str], depth: Option<u32>) -> Result {
    let mut filter = owned(filter);
    filter.extend(depth.map(|depth| format!("-depth {depth}")));
    Stage::new(Operation::Reader(queries.into()), filter, "")
}

/// Removes an attribute (ST-6).
///
/// # Errors
///
/// A coordinate.
pub fn remove_attribute(name: &str) -> Result {
    remove_attributes(&[name])
}

/// Removes attributes (ST-6).
///
/// # Errors
///
/// A coordinate among them.
pub fn remove_attributes(names: &[&str]) -> Result {
    plain(Operation::RemoveAttributes(owned(names)))
}

/// Removes `R`, `G` and `B`.
///
/// # Errors
///
/// None.
pub fn remove_rgb() -> Result {
    plain(Operation::RemoveRgb)
}

/// Removes every attribute but these and the coordinates (ST-6).
///
/// # Errors
///
/// None.
pub fn keep_attributes(names: &[&str]) -> Result {
    plain(Operation::KeepAttributes(owned(names)))
}

/// Replaces the CRS by that of an EPSG code (DM-37).
///
/// # Errors
///
/// A code of 0.
pub fn set_crs_epsg(epsg: u32) -> Result {
    let epsg = Some(epsg).filter(|&code| code != 0);
    plain(Operation::SetCrs { epsg, wkt: None })
}

/// Replaces the CRS by that of a WKT (DM-37).
///
/// # Errors
///
/// An empty WKT.
pub fn set_crs_wkt(wkt: &str) -> Result {
    plain(Operation::SetCrs {
        epsg: None,
        wkt: Some(wkt.to_owned()),
    })
}

/// Takes the points to the CRS of an EPSG code (ST-42).
///
/// # Errors
///
/// The code 0. A code that the EPSG table lacks is found with the run.
pub fn transform_crs_epsg(epsg: u32) -> Result {
    let epsg = Some(epsg).filter(|&code| code != 0);
    plain(Operation::TransformCrs { epsg, wkt: None })
}

/// Takes the points to the CRS of a WKT (ST-42).
///
/// # Errors
///
/// An empty WKT.
pub fn transform_crs_wkt(wkt: &str) -> Result {
    plain(Operation::TransformCrs {
        epsg: None,
        wkt: Some(wkt.to_owned()),
    })
}

/// Skips the later stages for the chunks outside a box (EN-47).
///
/// # Errors
///
/// A box whose minimum is above its maximum.
pub fn stop_if_outside(xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> Result {
    let bbox = BoundingBox::new(xmin, ymin, xmax, ymax);
    let bbox = bbox.map_err(|e| refused("stop_if", e.to_string()))?;
    plain(Operation::StopIf(StopCondition::OutsideBox(bbox)))
}

/// Skips the later stages for the chunks whose index, from 0, is less than
/// `index` less 1 (EN-47).
///
/// # Errors
///
/// None.
pub fn stop_if_chunk_id_below(index: i32) -> Result {
    plain(Operation::StopIf(StopCondition::ChunkIdBelow(index)))
}

/// Triangulates the points that match the filter, for the stages that connect to it
/// (ST-11). lasR's `max_edge` is 0, which keeps every triangle, its attribute `Z`. With
/// an `ofile` it writes them too (ST-34).
///
/// # Errors
///
/// A `max_edge` that is not finite, no attribute.
pub fn triangulate(max_edge: f64, filter: &[&str], use_attribute: &str, ofile: &str) -> Result {
    let operation = Operation::Triangulate {
        max_edge,
        attribute: use_attribute.to_owned(),
    };
    Stage::new(operation, owned(filter), ofile)
}

/// Reads the band `band`, lasR's 1, of a GeoTIFF file for a [`transform_with`]
/// (ST-15).
///
/// # Errors
///
/// A file whose name cannot be read as one, or a band 0. The file is read once the run
/// is planned.
pub fn load_raster(file: &str, band: u32) -> Result {
    let file = Location::parse(file).map_err(|e| refused("load_raster", e.to_string()))?;
    plain(Operation::LoadRaster { file, band })
}

/// Writes the box of each chunk, or the outline of the triangles of the stage whose
/// identifier is `connect` (ST-33).
///
/// # Errors
///
/// None for now.
pub fn hulls(connect: Option<&str>, ofile: &str) -> Result {
    let stage = Stage::new(Operation::Hulls, Vec::new(), ofile)?;
    Ok(stage.with_connect(connect.unwrap_or_default()))
}

/// Writes the raster of the stage whose `uid` is `connect` as one Cloud Optimized GeoTIFF
/// (IO-60). `resampling`, lasR's `"bilinear"`, makes the overviews.
///
/// # Errors
///
/// An unknown method, no output, or one that is no `.tif` or that has a tag.
pub fn write_cog(connect: &str, output: &str, resampling: &str) -> Result {
    let resampling =
        super::resampling(resampling).map_err(|reason| refused("write_cog", reason))?;
    let stage = Stage::new(Operation::WriteCog { resampling }, Vec::new(), output)?;
    Ok(stage.with_connect(connect))
}

/// Makes a matrix, its 16 numbers given row after row, for a [`transform_with`]
/// (ST-14). With `check`, lasR's default, it may only turn and move points.
///
/// # Errors
///
/// A number that is not finite, a last row that is not `0 0 0 1`; with `check`, a
/// matrix that scales, shears or mirrors.
pub fn load_matrix(matrix: [f64; 16], check: bool) -> Result {
    let matrix = Matrix::new(matrix).map_err(|e| refused("load_matrix", e.to_string()))?;
    plain(Operation::LoadMatrix { matrix, check })
}

/// Moves the points by the raster, the triangulation or the matrix of the stage whose
/// identifier is `connect` (ST-13, ST-14). lasR's defaults are
/// [`Operator::Subtract`], no attribute and `bilinear`.
///
/// # Errors
///
/// [`Operator::Set`] without `store_in_attribute`.
pub fn transform_with(
    connect: &str,
    operator: Operator,
    store_in_attribute: Option<&str>,
    bilinear: bool,
) -> Result {
    let stage = plain(Operation::TransformWith {
        operator,
        bilinear,
        store_in: store_in_attribute.map(str::to_owned),
    })?;
    Ok(stage.with_connect(connect))
}

/// Counts points and describes them (ST-3). lasR's bins are 2 and 50 wide, and
/// it has no metric.
///
/// # Errors
///
/// The width of a bin that is not above 0.
pub fn summarise(zwbin: f64, iwbin: f64, metrics: &[&str], filter: &[&str]) -> Result {
    let metrics = Metrics::new(owned(metrics))
        .map_err(|e| refused("summarise", format!("`metrics`: {e}")))?;
    let operation = Operation::Summarise {
        zwbin,
        iwbin,
        metrics,
    };
    Stage::new(operation, owned(filter), "")
}

/// Writes LAS, LAZ or, to a `.copc.laz` name, COPC files (ST-9), those as
/// [`write_copc`] does by default. lasR writes no buffer point, and chooses
/// the version and the format when they are not given. The encoding of the GPS
/// times is what the headers of the sources say: `gps_time_type` (D140), which
/// lasR does not have, is a key of the JSON alone.
///
/// # Errors
///
/// No `ofile`, one that ends neither with `.las` nor with `.laz`, a version or a
/// format that LAS does not have, or that do not go together, or a version other
/// than 4 for a COPC file.
pub fn write_las(
    ofile: &str,
    filter: &[&str],
    keep_buffer: bool,
    version: Option<u8>,
    pdrf: Option<u8>,
) -> Result {
    let operation = Operation::WriteLas {
        keep_buffer,
        version,
        pdrf,
        gps_time_type: None,
        copc: None,
    };
    Stage::new(operation, owned(filter), ofile)
}

/// Writes COPC files (ST-9, IO-64). The version is 1.4, and the point format 6, 7
/// or 8 is chosen from the attributes. The defaults of `options` are those of lasR,
/// but for the `density`, which its function has at 256 (OQ-21).
///
/// # Errors
///
/// An `ofile` that does not end with `.copc.laz`, and options that make no octree.
pub fn write_copc(ofile: &str, filter: &[&str], keep_buffer: bool, options: CopcOptions) -> Result {
    let operation = Operation::WriteLas {
        keep_buffer,
        version: None,
        pdrf: None,
        gps_time_type: None,
        copc: Some(Box::new(options)),
    };
    Stage::new(operation, owned(filter), ofile)
}

/// Gives a class to the ground points that the progressive densification of a
/// triangulation finds, and class 7 to outliers among them (ST-19). lasR takes a `res`
/// of 10 and a `distance` of 2 and leaves class 7 and 18 out by its filter, where the
/// default of `Densification` is that of its engine, 50 and 1. Lengths are in the unit
/// of the coordinates but for `buffer`, which is in metres: how far beyond the points
/// the ground is thought to go on.
///
/// # Errors
///
/// A `distance`, `res` or `spacing` that is not above 0, a `buffer` below 0, and an
/// `angle` that is not one from 0 to 90 degrees.
pub fn classify_with_ptd(
    densification: Densification,
    classification: u8,
    filter: &[&str],
) -> Result {
    let operation = Operation::ClassifyWithPtd {
        parameters: super::single(&densification),
        ring: None,
        class: classification,
    };
    Stage::new(operation, owned(filter), "")
}

/// Keeps one point of each voxel (FX-18). lasR's `res` is 2, its `method` always
/// `random`, and its `shuffle_size` the largest `i32`; one of 0 or less takes the
/// order of the points.
///
/// # Errors
///
/// A `res` that is not above 0.
pub fn sampling_voxel(res: f64, filter: &[&str], shuffle_size: i32) -> Result {
    let operation = Operation::SamplingVoxel { res, shuffle_size };
    Stage::new(operation, owned(filter), "")
}

/// Keeps one point of each cell (FX-18, FX-19). lasR's `res` is 2, its `method`
/// `random`, its `use_attribute` `Z`, and its `shuffle_size` as above.
///
/// # Errors
///
/// A `res` that is not above 0, a `min` or `max` of no attribute.
pub fn sampling_pixel(
    res: f64,
    filter: &[&str],
    method: PixelMethod,
    use_attribute: &str,
    shuffle_size: i32,
) -> Result {
    let operation = Operation::SamplingPixel {
        res,
        method,
        use_attribute: use_attribute.to_owned(),
        shuffle_size,
    };
    Stage::new(operation, owned(filter), "")
}

/// Keeps points no two of which are nearer than a distance (FX-20). lasR's is 2, and
/// its `shuffle_size` as above.
///
/// # Errors
///
/// A `distance` that is not above 0, or whose square is no number.
pub fn sampling_poisson(distance: f64, filter: &[&str], shuffle_size: i32) -> Result {
    let operation = Operation::SamplingPoisson {
        distance,
        shuffle_size,
    };
    Stage::new(operation, owned(filter), "")
}

/// Keeps the highest or the lowest point of each cell (FX-19); lasR's is the lowest.
/// The points that do not match the filter go too.
///
/// # Errors
///
/// A `res` that is not above 0.
pub fn filter_with_grid(res: f64, operation: Extreme, filter: &[&str]) -> Result {
    let operation = Operation::FilterGrid {
        res,
        operator: operation,
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives the points of each chunk to the program that has the run (ST-44): the attributes
/// of the letters of `expose`, lasR's `xyz`, and with `drop_buffer` without the buffer.
/// The run of such a pipeline is [`api::Run`](crate::api::Run).
///
/// # Errors
///
/// A letter that names no attribute, or none at all.
pub fn callback(expose: &str, drop_buffer: bool) -> Result {
    let exposed = Exposed::letters(expose).map_err(|reason| refused("callback", reason))?;
    plain(Operation::Callback {
        exposed,
        drop_buffer,
    })
}

/// Keeps of each cell the points that are at most `window` older than its last (FX-36):
/// the last acquisition where several overlap. A stage of a fork of lasR, whose `res` is
/// 5 in R, its `window` 3600 and its `use_attribute` `gpstime`. The points that do not
/// match the filter stay.
///
/// # Errors
///
/// A `res` or a `window` that is not above 0, a `use_attribute` that names no attribute.
pub fn keep_latest(res: f64, window: f64, use_attribute: &str, filter: &[&str]) -> Result {
    let operation = Operation::KeepLatest {
        res,
        window,
        use_attribute: use_attribute.to_owned(),
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives a class to the points with few others around (FX-21). `res` holds the side of
/// a voxel, or three; lasR's are 5, its `n` is 6 and its class 18.
///
/// # Errors
///
/// Neither one side nor three, one that is not above 0.
pub fn classify_with_ivf(res: &[f64], n: u32, classification: u8, filter: &[&str]) -> Result {
    let res = match *res {
        [side] => [side; 3],
        [x, y, z] => [x, y, z],
        _ => {
            let reason = "`res` holds neither one side nor three";
            return Err(refused("classify_with_ivf", reason));
        }
    };
    let operation = Operation::ClassifyWithIvf {
        res,
        n,
        class: classification,
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives a class to the ground points that a cloth simulation finds (ST-18). The
/// default of `Cloth` is that of lasR, whose class is 2.
///
/// - Every chunk has a cloth of its own, which starts at its lowest point. So classes
///   differ from those of one chunk over everything, near the edges and elsewhere: in
///   chunks of 100 m for 1.6 % of the points of a hilly benchmark tile and 4.5 % of
///   those of `Topography.las`. They are neither better nor worse. A `buffer` larger
///   than the one the stage asks for, 5 × `cloth_resolution`, helps little: 40 m leave
///   0.9 % and 3.6 %, and read 2.9 times the points.
/// - Large files with an octree are cut into chunks when the user gives no `chunk`; the
///   run then warns.
/// - Leave noise far below the ground out with the filter, or find it before with
///   `classify_with_ivf` and leave out its class: a single point holds the cloth up around
///   it, and makes it start lower everywhere in its chunk. A few some hundred metres too
///   low can leave next to no ground, and more `iterations` do not help then.
/// - The cloth falls 3.6 units a step at most with the default `time_step`. Where the
///   ground of a chunk lies far above its lowest point, it may not arrive within
///   `iterations`, and finds no ground there; the run then warns, but may not on steep
///   ground with few `iterations`, where the cloth is held up.
/// - With a `time_step` below about 0.4 the cloth ends at its first step and finds next to
///   no ground, whatever the `iterations`; the run warns.
/// - A class above 31 cannot be written to a file of a point format below 6.
///
/// # Errors
///
/// A `cloth_resolution` or a `time_step` that is not above 0, a `class_threshold`
/// below 0.
pub fn classify_with_csf(cloth: Cloth, classification: u8, filter: &[&str]) -> Result {
    let operation = Operation::ClassifyWithCsf {
        parameters: cloth,
        class: classification,
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives a class to the points whose mean distance to their `k` nearest neighbours is
/// more than `m` deviations above the mean of all (FX-23). lasR's `k` is 8, its `m` 6,
/// a whole number, and its class 18; it takes no filter.
///
/// The mean and the deviations are those of a chunk with its buffer, so that the size of
/// the chunks takes part in what is far. Large files with an octree are cut into chunks
/// when the user gives no `chunk`; the run then warns.
///
/// # Errors
///
/// A `k` below 2, an `m` that is not finite, a filter that cannot be read.
pub fn classify_with_sor(k: usize, m: f64, classification: u8, filter: &[&str]) -> Result {
    let class = classification;
    let operation = Operation::ClassifyWithSor { k, m, class };
    Stage::new(operation, owned(filter), "")
}

/// Gives a class to the points with at most `n` others nearer than `r` (FX-24). lasR's
/// `r` is 1, its `n` 0 and its class 18; it takes no filter.
///
/// `r` is the distance, in the unit of the coordinates. lasR looks as far as its square
/// root: what `classify_with_ipf(2)` finds there is found here with 1.414 (D288).
///
/// # Errors
///
/// An `r` that is not above 0, a filter that cannot be read.
pub fn classify_with_ipf(r: f64, n: usize, classification: u8, filter: &[&str]) -> Result {
    let operation = Operation::ClassifyWithIpf {
        radius: r,
        n,
        class: classification,
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives the points attributes for the shape of their neighbours (ST-35, FX-35): the `k`
/// nearest, the point itself among them, those nearer than `r`, or the nearest `k` of
/// these; 0 stands for none. lasR's `features` are none and its `always_up` is false; it
/// takes no filter.
///
/// `features` holds letters: `C` for the directions, `coeff00` to `coeff22`, `E` for the
/// eigenvalues, `lambda1` to `lambda3`, `a` for `anisotropy`, `p` for `planarity`, `s` for
/// `sphericity`, `l` for `linearity`, `o` for `omnivariance`, `c` for `curvature`, `e` for
/// `eigensum`, `i` for `inclination` and `n` for `normalX` to `normalZ`; `*` for all.
/// Without one the stage does nothing.
///
/// `r` is the distance, in the unit of the coordinates. lasR looks as far as its square
/// root (D288).
///
/// # Errors
///
/// Neither a `k` nor an `r`, an `r` below 0, another letter, a filter that cannot be read.
pub fn geometry_features(
    k: usize,
    r: f64,
    features: &str,
    always_up: bool,
    filter: &[&str],
) -> Result {
    let operation = Operation::Svd {
        k,
        r,
        features: super::json::features(features).map_err(|reason| refused("svd", &reason))?,
        always_up,
    };
    Stage::new(operation, owned(filter), "")
}

/// Gives the [`metrics`](Metrics) of the points around each tree (ST-36) of the stage with
/// the identifier `connect`, a feature in the vector file `ofile`: of the `k` nearest, of
/// those nearer than `r`, or of the nearest `k` of these; 0 stands for none.
///
/// `r` is the distance, in the unit of the coordinates. lasR looks as far as its square
/// root (D288), and takes no filter.
///
/// # Errors
///
/// No metric, one that is there twice or that cannot be read, neither a `k` nor an `r`, an
/// `r` below 0, a filter that cannot be read.
pub fn neighborhood_metrics(
    connect: &str,
    metrics: &[&str],
    k: usize,
    r: f64,
    filter: &[&str],
    ofile: &str,
) -> Result {
    let name = "neighborhood_metrics";
    let metrics =
        Metrics::new(owned(metrics)).map_err(|e| refused(name, format!("`metrics`: {e}")))?;
    let operation = Operation::NeighborhoodMetrics { k, r, metrics };
    Ok(Stage::new(operation, owned(filter), ofile)?.with_connect(connect))
}

/// Finds the tops of trees among the points (ST-31). `ws` is one window or a table of them
/// (`ws_lut` of lasR). lasR's `min_height` is 2 and its `use_attribute` `Z`; it records and
/// stores nothing. Without `ofile`, empty, the tops are not written.
///
/// # Errors
///
/// A `min_height` that is not finite, a `use_attribute` that is empty, a coordinate in
/// `store_in_attribute`, a filter that cannot be read.
pub fn local_maximum(
    ws: Windows,
    min_height: f64,
    filter: &[&str],
    ofile: &str,
    use_attribute: &str,
    record_attributes: bool,
    store_in_attribute: Option<&str>,
) -> Result {
    let operation = Operation::LocalMaximum {
        tops: Tops {
            min_height,
            windows: ws,
        },
        attribute: use_attribute.to_owned(),
        record: record_attributes,
        store_in: store_in_attribute.map(str::to_owned),
    };
    Stage::new(operation, owned(filter), ofile)
}

/// The same among the cells of the raster of the stage whose identifier is `connect_uid`.
/// It takes no filter: `min_height` leaves out the low cells (D374).
///
/// # Errors
///
/// A `min_height` that is not finite.
pub fn local_maximum_raster(
    connect_uid: &str,
    ws: Windows,
    min_height: f64,
    ofile: &str,
) -> Result {
    let stage = local_maximum(ws, min_height, &[], ofile, canonical::Z, false, None)?;
    Ok(stage.with_connect(connect_uid))
}

/// Finds the crowns of trees (ST-32) in the raster of the stage whose identifier is
/// `raster`, from the tops of that whose identifier is `seeds`. lasR's `th_tree`,
/// `th_seed`, `th_cr` and `max_cr` are 2, 0.45, 0.55 and 20.
///
/// # Errors
///
/// A number that is not finite, a `max_cr` that is not above 0.
pub fn region_growing(
    raster: &str,
    seeds: &str,
    th_tree: f64,
    th_seed: f64,
    th_cr: f64,
    max_cr: f64,
    ofile: &str,
) -> Result {
    let operation = Operation::RegionGrowing {
        th_tree,
        th_seed,
        th_cr,
        max_cr,
    };
    let stage = Stage::new(operation, Vec::new(), ofile)?;
    let stage = stage.with_connection(ConnectKey::Connect1, raster);
    Ok(stage.with_connection(ConnectKey::Connect2, seeds))
}

/// Finds the crowns of trees by random walkers (ST-38) in the raster of the stage whose
/// identifier is `raster`, from the tops of that whose identifier is `seeds`. A stage of a
/// fork of lasR, whose parameters are the default.
///
/// # Errors
///
/// A number that is not finite, a `max_cr` that is not above 0, a `beta` below 0.
pub fn random_walker(
    raster: &str,
    seeds: &str,
    parameters: walker::Parameters,
    ofile: &str,
) -> Result {
    let stage = Stage::new(Operation::RandomWalker { parameters }, Vec::new(), ofile)?;
    let stage = stage.with_connection(ConnectKey::Connect1, raster);
    Ok(stage.with_connection(ConnectKey::Connect2, seeds))
}

/// Finds the tops of trees in the layers of the canopy (ST-39), on cells of `res`. A stage
/// of a fork of lasR.
///
/// # Errors
///
/// A `res` that is not above 0, parameters that make no sense, a filter that cannot be
/// read.
pub fn multichm(res: f64, parameters: layers::Parameters, filter: &[&str], ofile: &str) -> Result {
    let parameters = Box::new(parameters);
    let operation = Operation::Multichm { res, parameters };
    Stage::new(operation, owned(filter), ofile)
}

/// Puts the points in the order of cells of 50 m (FX-22), or does nothing; lasR's
/// `spatial` is true.
///
/// # Errors
///
/// None.
pub fn sort_points(spatial: bool) -> Result {
    plain(Operation::Sort { spatial })
}

/// Makes the spatial indexes (`.lax`) of the files of the run, before anything else
/// is done (ST-37): beside each file, or inside a LAZ file with `embedded`. Files
/// that have one are passed over without `overwrite`.
///
/// # Errors
///
/// None.
pub fn write_lax(embedded: bool, overwrite: bool) -> Result {
    plain(Operation::WriteLax {
        embedded,
        overwrite,
    })
}

/// Lists the files of the run in a virtual point cloud, a `.vpc` file (ST-43): by their
/// places from its directory or with `absolute_path` by their full ones, and with the date
/// of their header or with `use_gpstime` that of their first point.
///
/// # Errors
///
/// No output, or one that is no `.vpc` or that has a tag.
pub fn write_vpc(ofile: &str, absolute_path: bool, use_gpstime: bool) -> Result {
    let operation = Operation::WriteVpc {
        absolute_path,
        use_gpstime,
    };
    Stage::new(operation, Vec::new(), ofile)
}

/// Does nothing but ask for points, for tests.
///
/// # Errors
///
/// None.
pub fn nothing(read: bool, stream: bool, r#loop: bool) -> Result {
    plain(Operation::Nothing {
        read,
        stream,
        r#loop,
    })
}
