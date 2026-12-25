# triangulate() with an output: the long triangles alone.
#
# Covers: triangulate with an output (ST-34)
# Golden: yes
# Deviations: none
mesh <- triangulate(-12, filter = keep_ground(), ofile = out("mesh.geojson"))
pipeline <- reader() + mesh
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
