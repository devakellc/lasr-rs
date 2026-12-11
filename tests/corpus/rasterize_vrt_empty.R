# rasterize max at 10 m into a VRT on the bcts tiles after a reader filter
# that keeps points in bcts_3 and bcts_4 only.
#
# Covers: a VRT whose first chunks have no point (IO-58, EN-9, EN-46)
# Golden: yes
# Shows: the VRT lists the tiles of bcts_1 and bcts_2, which hold no data, and
# not those of bcts_3 and bcts_4 (V34)
# Deviations: V34: bcts_high.vrt, which lists the tiles of bcts_1 and bcts_2
# (no data) instead of the four tiles, and its cells
pipeline <- reader(filter = "Z > 395") +
  rasterize(10, "max", ofile = out("bcts_high.vrt"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
