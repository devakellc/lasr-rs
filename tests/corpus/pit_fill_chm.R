# A pit-free canopy model of 1 m from rasterize() with max.
#
# Covers: pit_fill (ST-10)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = out("chm.tif"))
pipeline <- reader() + chm + pit_fill(chm, ofile = out("filled.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
