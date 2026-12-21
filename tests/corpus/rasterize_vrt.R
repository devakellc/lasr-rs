# rasterize z_mean at 5 m on the bcts tiles into a VRT.
#
# Covers: .vrt output (IO-58, EN-9), non-streaming metric per chunk
# Golden: yes
# Deviations: none
pipeline <- reader() + rasterize(5, "z_mean", ofile = out("bcts_mean.vrt"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
