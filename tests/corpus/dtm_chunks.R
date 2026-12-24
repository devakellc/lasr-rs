# The raster of dtm_topography in chunks of 100 m with a buffer of 160 m.
#
# Covers: triangulate and rasterize in chunks (ST-10 to ST-12, EN-15)
# Golden: yes
# Deviations: none
pipeline <- reader() + dtm(2, ofile = out("dtm_chunks_2m.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 100, buffer = 160)
