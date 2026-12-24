# dtm() at 0.5 m, on ground under trees: the finest cells of the exit of phase 3.
#
# Covers: triangulate, rasterize a triangulation (ST-11, ST-12)
# Golden: yes
# Deviations: none
# Runs: 20, two values, V296: four ground points at the corners of a rectangle, and
#   lasR's noise chooses its diagonal anew
pipeline <- reader() + dtm(0.5, ofile = out("dtm_half_metre.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
