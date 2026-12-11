# remove_rgb on a LAS 1.4 file of format 7, then write_las.
#
# Covers: remove_rgb, the format chosen by the writer (IO-25)
# Golden: yes
# Deviations: V29: ReturnNumber and NumberOfReturns above 7 of the written
# points; V15: PointSourceID above 32767 of the written points; OQ-16: guid
# and file_source_id of the written header, which lasR sets to 0
pipeline <- reader() + remove_rgb() + write_las(out("pdrf7_no_rgb.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf7.las")
with <- list(ncores = sequential())
