# add_rgb on a file that has RGB already: nothing changes.
#
# Covers: add_rgb when R, G, B exist (ST-7)
# Golden: yes
# Deviations: V29: ReturnNumber of 28 points and NumberOfReturns of 55 points;
# V15: PointSourceID of 43 points; OQ-16: guid and file_source_id of the
# written header, which lasR sets to 0
pipeline <- reader() + add_rgb() + write_las(out("pdrf7_rgb.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf7.las")
with <- list(ncores = sequential())
