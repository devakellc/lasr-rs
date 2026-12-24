# classify_with_ivf(): points of voxels of 2 m with few points around.
#
# Covers: classify_with_ivf (ST-17)
# Golden: yes
# Deviations: none
pipeline <- reader() + classify_with_ivf(2, 6L) + write_las(out("ivf.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
