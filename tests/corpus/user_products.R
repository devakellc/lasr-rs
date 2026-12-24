# All products in one run, as in lasR's benchmark, without the trees: normalised
# points, terrain and canopy model.
#
# Covers: one triangulation that two stages take, one of them after the points were
#   normalised (ST-10 to ST-13)
# Golden: yes
# Deviations: V403: the terrain model, made after the normalisation, is 0
# everywhere in lasR, which takes the heights that the points have by then,
# and the terrain in lasr-rs [dtm.tif]
del <- triangulate(filter = keep_ground())
norm <- transform_with(del)
pipeline <- reader() + del + norm + write_las(out("*_norm.laz")) +
  rasterize(1, del, ofile = out("dtm.tif")) + rasterize(1, "max", ofile = out("chm.tif"))
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
