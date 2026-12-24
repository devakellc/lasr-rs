# load_raster() of a file that no point lies on.
#
# Covers: a raster that meets no chunk (ST-15)
# Golden: no
# Expect: error, "non overlaping bounding boxes"
# Deviations: none
dsm <- load_raster(fixture("lasr", "bcts", "bcts_dsm_5m.tif"))
pipeline <- reader() + dsm + transform_with(dsm) + write_las(out("outside.las"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
