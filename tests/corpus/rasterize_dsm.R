# dsm() at 2 m on MixedConifer.las, lasR's alias of rasterize max.
#
# Covers: the dsm() and chm() helpers (section 8)
# Golden: yes
# Deviations: none
pipeline <- reader() + dsm(2, ofile = out("mixedconifer_dsm.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
