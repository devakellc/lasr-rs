# pit_fill() with its default parameters on the highest points of
# Topography.las at 2 m: at 0.5 m it leaves 89 cells with data.
#
# Covers: pit_fill (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(2, "max", ofile = out("chm.tif"))
pipeline <- reader() + chm + pit_fill(chm, ofile = out("filled.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
