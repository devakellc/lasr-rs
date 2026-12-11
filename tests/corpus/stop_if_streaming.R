# stop_if_outside before the reader in a pipeline that streams (summarise
# without metrics). lasR crashes: the first chunk is outside the box, the
# reader of that chunk is never set up, and the streamed run reads through it.
#
# Covers: stop_if in streaming mode (EN-47, V18)
# Expect: crash, signal 11
# Deviations: V18: lasR crashes, lasr-rs counts the points of bcts_2
# [result.json]
pipeline <- stop_if_outside(885100, 629450, 885150, 629500) + reader() +
  summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
