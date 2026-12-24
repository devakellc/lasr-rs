# sampling_poisson() of 5 m, which R's function runs in the order of the file.
#
# Covers: sampling_poisson (EN-29, EN-41)
# Golden: yes
# Deviations: none
pipeline <- reader() + sampling_poisson(5) + write_las(out("poisson.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
