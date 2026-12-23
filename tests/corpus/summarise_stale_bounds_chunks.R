# summarise on a file whose header box misses 36 of its 100 points, cut into
# 10 m chunks.
#
# Covers: by-grid chunks and points beyond the declared box (DM-21, DM-23,
# DM-24)
# Golden: yes
# Shows: 64 points: the 36 outside the header box are dropped (V28)
# Deviations: V28: 17, 17, 16 and 14 points for 33, 27, 21 and 19
# [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram, /0/summary/i_histogram,
# /0/summary/density, /0/summary/pulse_density, /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "defects", "header_bounds_stale.las")
with <- list(ncores = sequential(), chunk = 10)
