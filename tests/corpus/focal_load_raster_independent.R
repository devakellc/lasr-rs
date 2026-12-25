# The raster of focal_load_raster with independent_files.
#
# Covers: load_raster with independent_files (EN-33, D457)
# Golden: yes
# Deviations: V481: cells whose window reaches beyond the file have the value of
# focal_load_raster [mean.tif#band:mean]
dtm <- load_raster(fixture("raster", "topo_10m_wide.tif"))
pipeline <- reader() + dtm + focal(dtm, 250, "mean", ofile = out("mean.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), independent_files = TRUE)
