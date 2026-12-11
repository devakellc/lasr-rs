# summarise with metrics on the 25 synthetic files of every LAS version and
# point format, each file processed alone.
#
# Covers: LAS 1.0 to 1.4 and formats 0 to 10 read (IO-22, DM-2, DM-4), one
# chunk per file (independent_files)
# Golden: yes
# Shows: each file alone gives its 100 points; npoints_per_return and r_max
# stop at 7 for formats 6 to 10 (V29)
# Deviations: V29: npoints_per_return and the metric r_max of the files of
# formats 6 to 10 [/0/summary/npoints_per_return, /0/summary/metrics/r_max,
# /0/summary/metrics/n_max]
pipeline <- reader() +
  summarise(zwbin = 10, iwbin = 10000,
            metrics = c("count", "i_max", "r_max", "n_max", "c_max", "t_max"))
on <- fixture("synthetic", "formats",
  c(paste0("las1.0_pdrf", 0:1, ".las"), paste0("las1.1_pdrf", 0:1, ".las"),
         paste0("las1.2_pdrf", 0:3, ".las"), paste0("las1.3_pdrf", 0:5, ".las"),
         paste0("las1.4_pdrf", 0:10, ".las")))
with <- list(ncores = sequential(), independent_files = TRUE)
