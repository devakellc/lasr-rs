# triangulate() with an output, in chunks of 100 m.
#
# Covers: the triangles of a chunk (ST-34)
# Golden: yes
# Deviations: V391: other triangles belong to a chunk [mesh.geojson]
mesh <- triangulate(-12, filter = keep_ground(), ofile = out("mesh.geojson"))
pipeline <- reader() + mesh
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 100)
