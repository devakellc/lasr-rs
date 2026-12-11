# -keep_every_nth 5 on a circle that spans bcts_2 and bcts_3: one chunk that
# reads two files.
#
# Covers: FX-8 on a chunk with several main files
# Golden: yes
# Shows: 1,730 points: LASlib counts along the stream of the two files; by
# record number in each file, 1,745 (V42)
# Deviations: V42: the points kept, 1,730 in lasR, 1,745 by record number in
# each file; V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader_circles(885120, 629700, 12, filter = "-keep_every_nth 5") +
  summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
