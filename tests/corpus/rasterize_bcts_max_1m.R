# rasterize max at 1 m on the four bcts tiles, merged into one GeoTIFF.
#
# Covers: streaming rasterize (FX-13), merged raster grid (DM-27, DM-28), ST-8
# Golden: yes
# Deviations: V21: 16 cells of bcts_max_1m.tif on the tile edges y = 630000,
# 629700 and 629400, (row, column): (219, 24) (220, 24) (220, 62) (220, 94)
# (220, 106) (220, 174) (519, 69) (519, 108) (520, 81) (520, 96) (520, 108)
# (520, 184) (520, 186) (819, 106) (819, 159) (820, 30)
pipeline <- reader() + rasterize(1, "max", ofile = out("bcts_max_1m.tif"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
