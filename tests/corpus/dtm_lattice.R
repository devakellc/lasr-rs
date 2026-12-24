# A DTM of 4 m from points on a lattice of 10 m: the four corners of every
# square lie on one circle, and either diagonal is right.
#
# Covers: triangulate with points on one circle (ST-11, QR-13)
# Golden: yes
# Deviations: none
# Runs: 20, two values, V296: lasR's noise chooses the diagonal of each square anew
tin <- triangulate(filter = keep_ground())
pipeline <- reader() + tin + rasterize(4, tin, ofile = out("lattice_4m.tif"))
on <- fixture("synthetic", "edges", "tiles", "west.las")
with <- list(ncores = sequential())
