# summarise with metrics whose name goes on after the number of the function.
#
# Covers: metric names (FX-10)
# Golden: yes
# Shows: lasR reads "z_p99_junk" as z_p99, "z_above205_5" as z_above205 and
# "z_p99_max" as z_p99 (V150)
# Deviations: V150: lasr-rs refuses the first two names, and reads the third
# as the maximum of an attribute named z_p99 [/0/summary/metrics]
pipeline <- reader() +
  summarise(metrics = c("z_p99_junk", "z_above205_5", "z_p99_max"))
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
