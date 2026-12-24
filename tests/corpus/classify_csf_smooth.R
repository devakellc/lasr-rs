# classify_with_csf() with slope_smooth, a cloth of 1 m, and the first returns
# alone.
#
# Covers: slope_smooth and the filter of classify_with_csf (ST-18)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  classify_with_csf(slope_smooth = TRUE, cloth_resolution = 1,
                    filter = keep_first()) +
  write_las(out("csf_smooth.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
