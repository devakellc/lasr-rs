# rasterize one file per chunk on ept-test-multi: the chunk name of an EPT
# source.
#
# Covers: chunk name of an EPT source (DM-17), per-chunk raster (EN-34)
# Golden: yes
# Deviations: none
pipeline <- reader() + rasterize(10, "max", ofile = out("*_max.tif"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
