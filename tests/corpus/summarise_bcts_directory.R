# summarise on the directory of the bcts tiles.
#
# Covers: a directory as input, files in the order of the system (V19)
# Golden: yes
pipeline <- reader() + summarise()
on <- large("lasr", "bcts")
with <- list(ncores = concurrent_points(2))
