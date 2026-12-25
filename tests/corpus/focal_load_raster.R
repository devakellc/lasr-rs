# focal over a raster from a file, which goes on beside the file of points.
#
# Covers: load_raster and focal in a run by file (ST-10, ST-15, EN-33)
# Golden: yes
# Deviations: none
dtm <- load_raster(fixture("raster", "topo_10m_wide.tif"))
pipeline <- reader() + dtm + focal(dtm, 250, "mean", ofile = out("mean.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
