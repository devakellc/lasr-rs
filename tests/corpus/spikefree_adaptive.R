# spikefree() at 2 m with a freeze distance of 0, adapted to the density.
#
# Covers: freeze_distance 0 (ST-16)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  spikefree(2, freeze_distance = 0, ofile = out("adaptive.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
