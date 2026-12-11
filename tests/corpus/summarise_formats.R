# summarise on every synthetic file of LAS 1.4, formats 0 to 10, by file.
#
# Covers: point formats 0 to 10 read (IO-22, DM-2, DM-4), mixed formats in
# one catalog
# Golden: yes
# Shows: 11,665 points counted for 1,100: with buffer 0, each by-file chunk
# also reads the 10 other files, which cover the same box, and counts their
# points inside its box (V13, DM-25)
pipeline <- reader() + summarise(metrics = c("count", "i_max"))
on <- fixture("synthetic", "formats", paste0("las1.4_pdrf", 0:10, ".las"))
with <- list(ncores = sequential())
