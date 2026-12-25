# spikefree() of 3 m on Megaplot.las, with the options of a test of lasR's own
# (test-spikefree.R). The outline of the points runs through the centres of 401
# cells of the first row, and most points share their height with another.
#
# Covers: spikefree (ST-16), an outline through the centres of cells (V341)
# Golden: yes
# Deviations: V341: 8 of the 401 cells on the north side of the outline, to which
#   lasR gives a value [megaplot_spikefree.tif]
pipeline <- reader() + spikefree(freeze_distance = 3, ofile = out("megaplot_spikefree.tif"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
