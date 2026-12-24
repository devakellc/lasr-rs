# normalize() on the four bcts tiles by file, a strip of 1.05 m across the
# edges between them written to one file.
#
# Covers: transform_with a triangulation in chunks with a buffer (ST-10, ST-13)
# Golden: yes
# Deviations: none
pipeline <- reader() + normalize() +
  write_las(out("strip.laz"), filter = c("X >= 885100", "X < 885101.05"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
