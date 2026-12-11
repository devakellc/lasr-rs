# rasterize z_mean at 7 m on the bcts tiles cut into 100 m chunks, buffer 0.
#
# Covers: chunked rasters (DM-29, DM-32, V8, V21), a resolution that does not
# divide the chunks
# Golden: yes
# Deviations: none
pipeline <- reader() +
  rasterize(7, c("z_mean", "max"), ofile = out("bcts_grid_7m.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 100)
