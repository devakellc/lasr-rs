# rasterize with a name made of tags on the bcts tiles cut into 300 m chunks.
#
# Covers: name tags {XCENTER} and {YMIN} (EN-34), by-grid chunks
# Golden: yes
# Shows: each window has one row more to the north than its chunk, because the
# chunk edge lies on a cell line (DM-28)
# Deviations: none
pipeline <- reader() +
  rasterize(10, "count", ofile = out("count_{XCENTER}_{YMIN}.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 300)
