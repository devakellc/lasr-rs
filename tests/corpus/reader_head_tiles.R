# head n on the four bcts tiles with a buffer of 10 m: n counts per chunk.
#
# Covers: head n per chunk (FX-16, OQ-26)
# Golden: yes
# Shows: 100 points in each of the four chunks, 400 in all: lasR counts the
# points each chunk reads, and a by-file chunk reads its own file first
# Deviations: none
pipeline <- reader(filter = "head 100") + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10)
