# summarise with metrics on the bcts tiles, buffer 10 m, after a reader
# filter that keeps a 5 m strip of bcts_3 along bcts_4: the chunk of bcts_4
# reads only buffer points.
#
# Covers: metrics of a chunk with buffer points only (ST-3, EN-46, OQ-27)
# Golden: yes
# Shows: one row of metrics per chunk (lasR issue 249, v0.23): the chunks of
# bcts_1 and bcts_2, which the filter empties, and that of bcts_4, which
# reads only buffer points, have a count of 0 and z_max null. Before v0.23
# lasR gave two values, those of bcts_3 and -9999 for bcts_4, count included
# Deviations: OQ-15: area, which counts the chunks emptied by the filter
# [/0/summary/area, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader(filter = c("Y > 629995", "Y < 630000")) +
  summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10)
