# summarise on edges/negative.las, whose coordinates and heights go below 0,
# with 1 m bins, then with an absolute-value condition.
#
# Covers: histogram bins of negative values (ST-3), |Z| (FX-3)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise(zwbin = 1, iwbin = 1000) +
  summarise(zwbin = 1, iwbin = 1000, filter = "|Z| < 5")
on <- fixture("synthetic", "edges", "negative.las")
with <- list(ncores = sequential())
