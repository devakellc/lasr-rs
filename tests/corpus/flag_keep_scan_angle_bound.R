# -keep_scan_angle with an upper bound that five points of the synthetic
# format 6 dataset hold: 0.738 degree, 123 steps of 0.006 degree.
#
# Covers: FX-7, scan angles of formats 6 to 10
# Golden: yes
# Shows: the bounds are included, but LASlib computes the angle in 32 bits as
# 0.006 x 123, just above the 32-bit number nearest to 0.738: the five points
# are dropped
# Deviations: none
pipeline <- reader(filter = "-keep_scan_angle -20 0.738") + summarise()
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
