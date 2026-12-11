# The reader flag -drop_z_above 820 on Topography.las, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: none
pipeline <- reader(filter = "-drop_z_above 820") + summarise(zwbin = 10, iwbin = 1000)
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
