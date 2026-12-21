# summarise with metrics on the bcts tiles after a reader filter that leaves
# three of the four chunks without points.
#
# Covers: metrics of empty chunks (ST-3, EN-46, OQ-27)
# Golden: yes
# Shows: one row of metrics per chunk (lasR issue 249, v0.23): the three
# emptied chunks have a count of 0 and z_max null. Before v0.23 lasR gave one
# value per chunk that has points: one value for four chunks
# Deviations: OQ-15: area, which counts the chunks emptied by the filter
# [/0/summary/area, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader(filter = "Z > 410") + summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
