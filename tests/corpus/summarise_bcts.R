# summarise on the four bcts tiles, given as a list of files, by file.
#
# Covers: by-file chunks over LAZ tiles with LAX (DM-17), summarise (ST-3)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
