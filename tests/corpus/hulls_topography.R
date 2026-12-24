# hulls() of a triangulation in one chunk.
#
# Covers: hulls with a triangulation (ST-33, FX-34)
# Golden: yes
# Deviations: V392: a multipolygon of one part here
# [hulls.geojson#header:geometries]
mesh <- triangulate(15, filter = keep_ground())
pipeline <- reader() + mesh + hulls(mesh, ofile = out("hulls.geojson"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
