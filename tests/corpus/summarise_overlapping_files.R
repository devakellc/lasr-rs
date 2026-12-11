# summarise with metrics on the 11 synthetic files of LAS 1.4, which all cover
# the same box, by file at buffer 0.
#
# Covers: by-file chunks over files that overlap (DM-20, DM-25)
# Golden: yes
# Shows: 11,665 points counted for 1,100: at buffer 0 each chunk also reads
# the 10 other files and counts their points inside its box (V13)
# Deviations: V13: the points of the other files inside the box of each
# chunk, counted by it: npoints, the other fields and the metrics; V29:
# npoints_per_return above 7
pipeline <- reader() + summarise(zwbin = 10, iwbin = 10000,
                                 metrics = c("count", "i_max"))
on <- fixture("synthetic", "formats", paste0("las1.4_pdrf", 0:10, ".las"))
with <- list(ncores = sequential())
