# A LASlib flag given to summarise, which is not a reader.
#
# Covers: flags outside the reader (FX-5, V9)
# Golden: yes
# Shows: the flag is ignored: the 73,403 points are counted (V9)
# Deviations: V9: lasr-rs refuses the flag on summarise, which lasR ignores
# [/0/summary]
pipeline <- reader() + summarise(filter = "-keep_first")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
