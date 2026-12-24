# A canopy model of 0.5 m from a triangulation of first returns, and the same
# after pit_fill(), on 60 by 60 m of MixedConifer.las.
#
# Covers: triangulate of first returns, pit_fill of a triangulation (ST-11,
# ST-12)
# Golden: yes
# Deviations: none
# Runs: 10, V296: lasR's noise chooses anew among several first returns at one
# place and among triangles of four points on one circle
tin <- triangulate(filter = keep_first())
chm <- rasterize(0.5, tin, ofile = out("chm.tif"))
pipeline <- reader_rectangles(481275, 3812935, 481335, 3812995) + tin + chm +
  pit_fill(chm, ofile = out("chm_filled.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
