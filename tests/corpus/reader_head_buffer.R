# head n on a circle of radius 3 m on the synthetic format 6 dataset, with a
# buffer of 5 m: in file order, 5 of the first 10 points of the circle grown
# by the buffer are buffer points.
#
# Covers: head n counts buffer points (FX-16, OQ-26)
# Golden: yes
# Shows: summarise, which counts core points, counts 5: the 10 points of head
# are the first 10 that the chunk reads, core and buffer, in file order; the
# disc holds 124
# Deviations: none
pipeline <- reader_circles(500022, 4400016, 3, filter = "head 10") +
  summarise(metrics = "count")
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential(), buffer = 5)
