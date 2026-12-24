# local_maximum() and region_growing() with a file for each chunk of 50 m.
#
# Covers: names with `*` for features and crowns (EN-34, ST-32)
# Golden: yes
# Deviations: V382: numbers with gaps [tops_MixedConifer_0.geojson#ids,
# crowns_MixedConifer_0.tif, tops_MixedConifer_1.geojson#ids,
# crowns_MixedConifer_1.tif, tops_MixedConifer_2.geojson#ids,
# crowns_MixedConifer_2.tif, tops_MixedConifer_3.geojson#ids,
# crowns_MixedConifer_3.tif, tops_MixedConifer_4.geojson#ids,
# crowns_MixedConifer_4.tif, tops_MixedConifer_5.geojson#ids,
# crowns_MixedConifer_5.tif]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum(10, ofile = out("tops_*.geojson"))
pipeline <- reader() + chm + tops +
  region_growing(chm, tops, ofile = out("crowns_*.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential(), chunk = 50)
