# ncores = 0, which OpenMP, and so lasR, takes for every thread there is.
#
# Covers: ncores of 0 (EN-6)
# Golden: yes
# Shows: the result of any other number of threads
# Deviations: none
pipeline <- reader() + summarise(metrics = "z_mean")
on <- fixture("lasr", "Example.las")
with <- list(ncores = concurrent_files(0L))
