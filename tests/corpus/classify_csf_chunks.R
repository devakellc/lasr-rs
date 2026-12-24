# classify_with_csf() in chunks of 100 m, each with a cloth of its own.
#
# Covers: classify_with_csf in chunks (ST-18)
# Golden: yes
# Deviations: none
pipeline <- reader() + classify_with_csf() + write_las(out("csf_chunks.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), chunk = 100)
