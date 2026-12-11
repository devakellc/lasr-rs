# stop_if_chunk_id_below, an internal function of lasR, on the bcts tiles.
#
# Covers: stop_if chunk_id_below (EN-47)
# Golden: yes
# Deviations: none
pipeline <- reader() + stop_if_chunk_id_below(2) +
  summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
