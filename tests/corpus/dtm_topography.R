# dtm() at 2 m, from the points of ground and water of Topography.las.
#
# Covers: triangulate, rasterize a triangulation (ST-11, ST-12)
# Golden: yes
# Deviations: none
pipeline <- reader() + dtm(2, ofile = out("dtm_2m.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
