# summarise with metrics on ept-test-multi cut into 100 m chunks with a buffer
# of 10 m: an octree source with a buffer.
#
# Covers: buffers on an EPT source (EN-15, DM-23, IO-39)
# Golden: yes
# Deviations: V1: 13 points on chunk lines counted twice [/0/summary/npoints,
# /0/summary/nsingle, /0/summary/nwithheld, /0/summary/nsynthetic,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count,
# /0/summary/metrics/z_max]; V28: 7 points outside boundsConforming, not
# counted by lasR [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/nwithheld, /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density,
# /0/summary/metrics/count, /0/summary/metrics/z_max]
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential(), chunk = 100, buffer = 10)
