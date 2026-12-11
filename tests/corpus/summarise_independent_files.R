# summarise on the two edge tiles processed as independent files.
#
# Covers: independent_files (EN-5, EN-6, EN-15)
# Golden: yes
# Shows: 225 points: each file alone, no point counted twice
# Deviations: none
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "tiles", c("west.las", "east.las"))
with <- list(ncores = sequential(), independent_files = TRUE)
