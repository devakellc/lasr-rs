# hulls() of a triangulation in chunks of 100 m.
#
# Covers: hulls in chunks (ST-33)
# Golden: yes
# Deviations: V393: the triangles of the buffer too [hulls.geojson]
mesh <- triangulate(15, filter = keep_ground())
pipeline <- reader() + mesh + hulls(mesh, ofile = out("hulls.geojson"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 100)
