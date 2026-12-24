# A triangulation of a lattice: straight borders, and four points on a circle
# everywhere.
#
# Covers: triangulate with points on one line and on one circle (ST-11, QR-13)
# Golden: yes
# Deviations: none
tin <- triangulate()
pipeline <- reader() + tin + rasterize(1, tin, ofile = out("lattice.tif"))
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential())
