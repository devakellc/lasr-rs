# summarise on the LAS 1.5 files that LAStools made from the synthetic
# dataset of format 6 (las15/pdrf6.las and las15/pdrf6.laz), each file
# processed alone.
#
# Covers: LAS 1.5 refused (IO-22, D14)
# Golden: yes
# Shows: lasR reads both files without a warning, 3002 points each with the
# CRS of the dataset, epsg 26917 (V20)
# Deviations: V20: lasr-rs refuses both files with the message of IO-22
# [/0/summary]
pipeline <- reader() + summarise(metrics = c("count", "z_max", "t_max"))
on <- fixture("synthetic", "las15", c("pdrf6.las", "pdrf6.laz"))
with <- list(ncores = sequential(), independent_files = TRUE)
