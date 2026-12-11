# summarise and write_las on the synthetic file defects/header_bounds_stale.las,
# whose header box misses 36 of its 100 points.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Shows: the 36 points outside the header box are dropped when read: 64 points
# counted and written (V28)
# Deviations: V28: the 36 points outside the header box, dropped by lasR:
# npoints and every field of the summary, the points of stale_copy.las; OQ-16:
# guid and file_source_id of the written header, which lasR sets to 0
pipeline <- reader() + summarise() + write_las(out("stale_copy.las"))
on <- fixture("synthetic", "defects", "header_bounds_stale.las")
with <- list(ncores = sequential())
