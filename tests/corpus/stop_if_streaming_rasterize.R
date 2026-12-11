# stop_if_outside after the reader, then rasterize one file per chunk, in a
# pipeline that streams.
#
# Covers: stop_if in streaming mode (EN-47, V18)
# Expect: crash, signal 11
# Deviations: V18: lasR crashes, lasr-rs writes the raster of bcts_2 and no
# file for the others [result.json]
pipeline <- reader() + stop_if_outside(885100, 629450, 885150, 629500) +
  rasterize(10, "max", ofile = out("*_max.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
