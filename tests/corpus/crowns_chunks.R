# region_growing() in chunks of 50 m, with crowns that reach over the buffer
# of lasR.
#
# Covers: region_growing in chunks (ST-32)
# Golden: yes
# Deviations: V382: numbers with gaps [tops.geojson#ids]; V388, V382: 44 cells
# and the numbers [crowns.tif]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum(10, ofile = out("tops.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, max_cr = 40, ofile = out("crowns.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), chunk = 50)
