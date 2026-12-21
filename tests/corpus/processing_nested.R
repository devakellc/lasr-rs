# rasterize one file per chunk on the bcts tiles with the nested strategy.
#
# Covers: strategy nested and its two numbers (EN-6)
# Golden: yes
# Deviations: none
pipeline <- reader() + rasterize(10, "z_mean", ofile = out("*_mean.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = nested(2, 2))
