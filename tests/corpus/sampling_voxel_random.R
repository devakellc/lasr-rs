# sampling_voxel() of 5 m with lasR's random order: any point of each voxel.
#
# Covers: the random order of sampling_voxel (EN-41)
# Golden: yes
# Deviations: none
pipeline <- reader() + sampling_voxel(5) + write_las(out("voxels_random.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
