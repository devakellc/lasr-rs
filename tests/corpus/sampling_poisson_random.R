# sampling_poisson() of 5 m with lasR's random order.
#
# Covers: the random order of sampling_poisson (EN-41, FX-20)
# Golden: yes
# Deviations: EN-41: other points, and their number within 1 in 100
# [poisson_random.laz]
pipeline <- reader() + sampling_poisson(5, shuffle_size = .Machine$integer.max) +
  write_las(out("poisson_random.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
