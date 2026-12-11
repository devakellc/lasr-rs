# stop_if_outside before the reader in a pipeline that streams, with a box
# that meets the first chunk only: the run completes.
#
# Covers: stop_if in streaming mode (EN-47, V18)
# Golden: yes
# Shows: 531,662 points, those of bcts_1: the first chunk is read, and the
# stopped chunks after it read nothing; with the first chunk stopped, lasR
# crashes (stop_if_streaming)
# Deviations: none
pipeline <- stop_if_outside(885100, 629200, 885150, 629250) + reader() +
  summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
