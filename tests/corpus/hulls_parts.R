# hulls() of a triangulation that falls into parts with holes.
#
# Covers: the parts of a hull (FX-34)
# Golden: yes
# Deviations: V392: all rings in one polygon [hulls.geojson]
mesh <- triangulate(4, filter = keep_ground())
pipeline <- reader() + mesh + hulls(mesh, ofile = out("hulls.geojson"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
