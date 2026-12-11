# rasterize max and count at 7 m on the bcts tiles cut into 100 m chunks at
# buffer 0, merged: metrics that stream, so no buffer.
#
# Covers: chunked rasters at buffer 0 (DM-29, DM-32, V1, V8, V21)
# Golden: yes
# Shows: at buffer 0 a metric that streams gives other cells than one chunk
# along the chunk lines (V1, V8, V21)
# Deviations: V1: points on the 100 m chunk lines, counted in two chunks; V8:
# cells of bcts_grid_streaming.tif along the chunk lines, overwritten by the
# chunk written last: 311 cells of max, 592 of count, of which 57 are no-data
# in lasR; V21: points on the edges of the chunk windows, moved into their
# last row or column
pipeline <- reader() +
  rasterize(7, c("max", "count"), ofile = out("bcts_grid_streaming.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 100)
