# classify_with_ipf(): points with 2 others at most within 1.5 m.
#
# Covers: classify_with_ipf (ST-17)
# Golden: yes
# Deviations: V305: lasR looks as far as the square root of the radius,
#   1.22 m, lasr-rs 1.5 m
#   [ipf.laz#attribute:Classification, ipf.laz#points]
pipeline <- reader() + classify_with_ipf(1.5, 2L) + write_las(out("ipf.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
