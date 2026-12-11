# write_las one file per chunk on the bcts tiles, buffer 10 m, after a reader
# filter that keeps a 5 m strip of bcts_3 along bcts_4: the chunk of bcts_4
# reads only buffer points.
#
# Covers: a chunk with buffer points only (ST-9, EN-46, DM-23)
# Golden: yes
# Shows: the chunk of bcts_4 reads only buffer points: lasR creates and lists
# bcts_4_strip.las with 0 points (V35)
# Deviations: V35: bcts_4_strip.las, a file of 0 points that lasr-rs does not
# write, and the result that lists it; V25: the WKT record (LASF_Projection
# 2112) lasR adds to the written file; OQ-17: the liblas 2112 record lasR
# copies beside its own WKT record
pipeline <- reader(filter = c("Y > 629995", "Y < 630000")) +
  write_las(out("*_strip.las"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10)
