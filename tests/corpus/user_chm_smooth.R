# A canopy model of 0.5 m, its pits filled, then smoothed, as in the tutorial of
# lasR's Python package.
#
# Covers: rasterize, pit_fill and focal, each on the one before (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(0.5, "max", ofile = "")
filled <- pit_fill(chm, ofile = "")
pipeline <- chm + filled + focal(filled, 3, "mean", ofile = out("smooth.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
