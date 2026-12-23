# remove_rgb on a LAS 1.4 file of format 7, then write_las.
#
# Covers: remove_rgb, the format chosen by the writer (IO-25)
# Golden: yes
# Deviations: V29: ReturnNumber and NumberOfReturns above 7, and the counts of
# points by return [pdrf7_no_rgb.las#attribute:ReturnNumber,
# pdrf7_no_rgb.las#attribute:NumberOfReturns,
# pdrf7_no_rgb.las#header:points_by_return, pdrf7_no_rgb.las#points]; V15:
# PointSourceID above 32767 [pdrf7_no_rgb.las#attribute:PointSourceID,
# pdrf7_no_rgb.las#points]; V49: guid and file_source_id, which lasR sets to 0
# [pdrf7_no_rgb.las#header:guid, pdrf7_no_rgb.las#header:file_source_id]; V95:
# bit 4 of the global encoding, which lasR leaves out of a file of formats 6
# to 8 without a CRS [pdrf7_no_rgb.las#header:global_encoding]
pipeline <- reader() + remove_rgb() + write_las(out("pdrf7_no_rgb.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf7.las")
with <- list(ncores = sequential())
