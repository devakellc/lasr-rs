# -keep_every_nth 7 on the bcts tiles with a buffer of 10 m: each chunk reads
# its own file, then the buffer strips of its neighbours.
#
# Covers: FX-8, by-file chunks that read several files
# Golden: yes
# Shows: 404,905 points, the sum over the files of floor(n / 7): each chunk
# reads its own file first, so counting along the stream and counting per file
# keep the same points
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader(filter = "-keep_every_nth 7") + summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), buffer = 10)
