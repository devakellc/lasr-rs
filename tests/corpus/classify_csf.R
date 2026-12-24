# classify_with_csf() with its default parameters.
#
# Covers: classify_with_csf (ST-18)
# Golden: yes
# Deviations: none
pipeline <- reader() + classify_with_csf() + write_las(out("csf.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
