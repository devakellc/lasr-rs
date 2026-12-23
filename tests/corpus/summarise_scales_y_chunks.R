# summarise on two overlapping files of other scales, cut into 10 m chunks along
# Y: summarise_scales_chunks turned.
#
# Covers: by-grid ownership of points that the scale of a chunk rounds over an
# edge between chunks (DM-14, DM-21, D136)
# Golden: yes
# Shows: 57 points for 55, as in summarise_scales_chunks; the chunks go from
# north to south, and the point on the northern edge is counted by the northern
# chunk alone, which is not the one that owns it here
# Deviations: V1, V160: three points counted twice and one never, in 12, 31
# and 14 points for 11, 30 and 14 [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/npoints_per_return, /0/summary/npoints_per_class,
# /0/summary/z_histogram, /0/summary/i_histogram, /0/summary/density,
# /0/summary/pulse_density, /0/summary/metrics/count]
pipeline <- reader() + summarise(metrics = "count")
on <- fixture("synthetic", "edges", "scales", c("coarse_y.las", "fine_y.las"))
with <- list(ncores = sequential(), chunk = 10)
