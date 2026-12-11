# A reader with LASlib flags on Topography.las.
#
# Covers: reader filter as flags (FX-5, FX-7)
# Golden: yes
# Deviations: none
pipeline <- reader(filter = "-keep_first -drop_z_below 800") + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
