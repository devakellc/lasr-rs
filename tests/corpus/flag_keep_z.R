# The reader flag -keep_z 800 810 on Topography.las, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: none
pipeline <- reader(filter = "-keep_z 800 810") + summarise(zwbin = 10, iwbin = 1000)
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
