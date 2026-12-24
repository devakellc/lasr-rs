# The raster of pit_fill_chm in chunks of 30 m.
#
# Covers: pit_fill in chunks (ST-10, EN-15)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = out("chm.tif"))
pipeline <- reader() + chm + pit_fill(chm, ofile = out("filled.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), chunk = 30)
