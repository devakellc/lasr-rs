# summarise on ept-test-multi, an EPT dataset without a root tile.
#
# Covers: EPT source (IO-37 to IO-42), chunk named ept (DM-17), summarise
# Golden: yes
# Shows: 73,396 points, not the 73,403 of the tiles: the 7 points outside
# boundsConforming, the core box of the chunk, are taken for buffer points and
# not counted (V28)
# Deviations: V28: the 7 points outside boundsConforming, not counted by lasR:
# npoints and the other fields; V32: crs.wkt of the summary
pipeline <- reader() + summarise()
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
