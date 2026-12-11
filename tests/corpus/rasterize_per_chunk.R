# rasterize max at 5 m on the bcts tiles, one file per chunk.
#
# Covers: per-chunk outputs (EN-34, DM-30, DM-33), the order of the result
# Golden: yes
# Deviations: none
pipeline <- reader() + rasterize(5, "max", ofile = out("*_max.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
