# A reader with several LASlib flags in two filter strings around a
# condition, on the synthetic format 6 dataset.
#
# Covers: reader flags (FX-5, FX-7): several flags hold together, but the
# classes of two -keep_class that follow each other add up
# Golden: yes
# Shows: the points of classes 1 and 2, although no point is of both, across
# the two strings
# Deviations: none
pipeline <- reader(filter = c("-keep_scan_angle -12 9 -drop_z_above 215 -keep_class 1",
                              "Intensity > 100",
                              "-keep_class 2 -keep_intensity 50 800 -keep_last")) +
  summarise(zwbin = 1, iwbin = 100)
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
