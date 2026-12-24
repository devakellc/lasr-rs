# A canopy model of 1 m, its pits filled, then smoothed, as in the tutorial of
# lasR's Python package. The buffer is given, since lasR keeps one of 3 m, too few
# for pit_fill (V311).
#
# Covers: rasterize, pit_fill and focal, each on the one before (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = "")
filled <- pit_fill(chm, ofile = "")
pipeline <- chm + filled + focal(filled, 3, "mean", ofile = out("smooth.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential(), buffer = 60)
