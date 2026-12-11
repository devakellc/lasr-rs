# summarise with metrics on ept-test-multi cut into 100 m chunks.
#
# Covers: by-grid chunks on an EPT source (DM-18, V3, V12)
# Golden: yes
# Shows: 73,409 points: the 73,403 of the tiles, less the 7 outside
# boundsConforming, which are buffer points of every chunk (V28), plus 13 on
# chunk lines counted twice (V1)
# Deviations: V1: 13 points on chunk lines counted twice; V28: 7 points
# outside boundsConforming not counted; V32: crs.wkt of the summary
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential(), chunk = 100)
