# local_maximum() with a window that grows with the height, which lasR writes
# as a table.
#
# Covers: the table of windows (FX-31)
# Golden: yes
# Deviations: V380: equal heights in one window [tops.geojson#features,
# tops.geojson#ids]
ws <- function(z) { 2 + 0.15 * z }
pipeline <- reader() + local_maximum(ws, ofile = out("tops.geojson"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
