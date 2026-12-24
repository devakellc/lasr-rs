# The command `denoise` of lasR's script: isolated points left out of the files.
#
# Covers: classify_with_ivf and write_las with a filter (ST-17)
# Golden: yes
# Deviations: none
pipeline <- classify_with_ivf(5, 6) + write_las(out("*_clean.laz"), filter = drop_noise())
on <- c(fixture("terrain", "west.laz"), fixture("terrain", "east.laz"))
with <- list(ncores = sequential())
