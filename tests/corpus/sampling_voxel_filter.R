# sampling_voxel() of 5 m of the ground points alone, in the order of the file:
# all other points stay.
#
# Covers: the filter of sampling_voxel (EN-29, FX-18)
# Golden: yes
# Deviations: none
pipeline <- reader_rectangles(273400, 5274400, 273500, 5274500) +
  sampling_voxel(5, filter = keep_ground(), shuffle_size = 0) +
  write_las(out("voxels_ground.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
