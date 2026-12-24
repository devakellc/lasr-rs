# A canopy model before and after the heights are normalised, as in lasR's
# tutorial.
#
# Covers: rasters of the points before and after transform_with (ST-13, EN-29)
# Golden: yes
# Deviations: none
del <- triangulate(filter = keep_ground())
norm <- transform_with(del, "-")
pipeline <- rasterize(2, "max", ofile = out("before.tif")) + del + norm +
  rasterize(2, "max", ofile = out("after.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
