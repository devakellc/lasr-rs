# spikefree() at 2 m with a freeze distance of 0, adapted to the density.
#
# Covers: freeze_distance 0 (ST-16)
# Golden: yes
# Deviations: V367: 145 cells within 7 cells of the edge of the query, where
#   lasr-rs also takes the points between 2 m and 20 m around it [adaptive.tif]
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  spikefree(2, freeze_distance = 0, ofile = out("adaptive.tif"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
