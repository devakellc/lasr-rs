# rasterize and focal on the three tiles around an empty corner, each file
# alone, with a raster for each.
#
# Covers: the raster that a later stage takes with independent_files (DM-30),
# with a point on the edge of the box of a file, on a cell line
# Golden: yes
# Deviations: none
chm <- rasterize(5, "max", ofile = out("max_*.tif"))
pipeline <- reader() + chm + focal(chm, 15, "mean", ofile = out("mean_*.tif"))
on <- fixture("synthetic", "edges", "l_shape", c("se.las", "ne.las", "nw.las"))
with <- list(ncores = sequential(), independent_files = TRUE)
