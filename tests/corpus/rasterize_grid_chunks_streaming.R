# rasterize max and count at 7 m on the bcts tiles cut into 100 m chunks at
# buffer 0, merged: metrics that stream, so no buffer.
#
# Covers: chunked rasters at buffer 0 (DM-29, DM-32, V1, V8, V21)
# Golden: yes
# Shows: at buffer 0 a metric that streams gives other cells than one chunk
# along the chunk lines (V1, V8, V21)
# Deviations: V1, V8, V21: cells along the 100 m chunk lines: points counted
# in two chunks, cells overwritten by the chunk written last, points moved
# into the last row or column of a window [bcts_grid_streaming.tif#band:max,
# bcts_grid_streaming.tif#band:count]
pipeline <- reader() +
  rasterize(7, c("max", "count"), ofile = out("bcts_grid_streaming.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 100)
