# summarise with a metric on an extra-bytes attribute whose name holds an
# underscore: the name is split at its first underscore, so the attribute
# cannot be named in a metric.
#
# Covers: metric names (FX-10) on extra-bytes attributes (DM-3)
# Expect: error, "Invalid metric name"
# Deviations: V150: lasR fails, lasr-rs gives the maximum of t4_scaled
# [result.json]
pipeline <- reader() + summarise(metrics = c("t4_scaled_max"))
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
