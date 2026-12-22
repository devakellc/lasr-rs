# add_rgb on a file that has RGB already: nothing changes.
#
# Covers: add_rgb when R, G, B exist (ST-7)
# Golden: yes
# Deviations: V29: ReturnNumber of 28 points and NumberOfReturns of 55 points,
# and the counts of points by return [pdrf7_rgb.las#attribute:ReturnNumber,
# pdrf7_rgb.las#attribute:NumberOfReturns,
# pdrf7_rgb.las#header:points_by_return, pdrf7_rgb.las#points]; V15:
# PointSourceID of 43 points [pdrf7_rgb.las#attribute:PointSourceID,
# pdrf7_rgb.las#points]; V49: guid and file_source_id, which lasR sets to 0
# [pdrf7_rgb.las#header:guid, pdrf7_rgb.las#header:file_source_id]; V95: bit 4
# of the global encoding, which lasR leaves out of a file of formats 6 to 8
# without a CRS [pdrf7_rgb.las#header:global_encoding]
pipeline <- reader() + add_rgb() + write_las(out("pdrf7_rgb.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf7.las")
with <- list(ncores = sequential())
