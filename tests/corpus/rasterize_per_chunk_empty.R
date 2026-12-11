# rasterize one file per chunk on the bcts tiles after a reader filter that
# leaves three of the four chunks without points.
#
# Covers: per-chunk rasters of empty chunks (EN-46, DM-33)
# Golden: yes
# Shows: the four files are written, but the result lists bcts_1_high.tif,
# which holds only no-data, then three empty strings; bcts_4_high.tif, the
# file with cells, is not listed (EN-46)
# Deviations: V34: the result, which lists bcts_1_high.tif and three empty
# strings instead of the four files [/0/rasterize]
pipeline <- reader(filter = "Z > 410") +
  rasterize(10, "max", ofile = out("*_high.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
