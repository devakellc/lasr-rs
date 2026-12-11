# rasterize max at 1 m on the four bcts tiles, merged into one GeoTIFF.
#
# Covers: streaming rasterize (FX-13), merged raster grid (DM-27, DM-28), ST-8
# Golden: yes
# Deviations: V21: 16 cells on the tile edges y = 630000, 629700 and 629400
# [bcts_max_1m.tif#band:max]
pipeline <- reader() + rasterize(1, "max", ofile = out("bcts_max_1m.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
