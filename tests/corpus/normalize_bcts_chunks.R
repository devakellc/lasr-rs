# normalize() on the four bcts tiles by file, a strip of 1.05 m across the
# edges between them written to one file.
#
# Covers: transform_with a triangulation in chunks with a buffer (ST-10, ST-13)
# Golden: yes
# Deviations: V329: one height that lies halfway between two steps of the file
# [strip.laz#attribute:Z, strip.laz#points]; V25: the WKT record lasR adds,
# and with it bit 4 of the global encoding, the number of records and the
# offset to the point data [strip.laz#records,
# strip.laz#header:global_encoding, strip.laz#header:number_of_vlrs,
# strip.laz#header:offset_to_point_data]
pipeline <- reader() + normalize() +
  write_las(out("strip.laz"), filter = c("X >= 885100", "X < 885101.05"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
