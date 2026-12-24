# sampling_voxel() of 5 m in the order of the file: the first point of each
# voxel.
#
# Covers: sampling_voxel (EN-29, EN-41)
# Golden: yes
# Deviations: none
pipeline <- reader() + sampling_voxel(5, shuffle_size = 0) +
  write_las(out("voxels.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
