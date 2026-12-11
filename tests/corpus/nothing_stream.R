# nothing(stream = TRUE) on the four bcts tiles.
#
# Covers: nothing (8.1), streaming mode (EN-16, EN-27)
# Golden: yes
pipeline <- reader() + nothing(stream = TRUE)
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2))
