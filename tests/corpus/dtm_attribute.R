# A raster of the intensity between the ground points.
#
# Covers: use_attribute of triangulate (ST-11)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = keep_ground(), use_attribute = "Intensity")
pipeline <- reader() + tin + rasterize(4, tin, ofile = out("intensity.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
