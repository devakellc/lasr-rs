# summarise with metrics on the bcts tiles cut into 250 m chunks.
#
# Covers: by-grid chunks (DM-18, DM-21, V1), chunk order of the metrics
# Golden: yes
# Shows: 2,834,452 points for 2,834,350: points on the edges of the chunks are
# counted twice (V1)
# Deviations: V1: 102 points on chunk lines counted twice [/0/summary/npoints,
# /0/summary/nsingle, /0/summary/nwithheld, /0/summary/nsynthetic,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count,
# /0/summary/metrics/z_max]
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 250)
