# triangulate() of no point with an output.
#
# Covers: a triangulation without a triangle (ST-34)
# Golden: no
# Expect: crash, signal 11
# Deviations: V391: lasR ends with a signal [mesh.geojson]
mesh <- triangulate(filter = "Classification == 9",
  ofile = out("mesh.geojson"))
pipeline <- reader() + mesh
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
