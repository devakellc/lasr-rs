# summarise on the synthetic file defects/truncated_last_record.las.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Expect: error, "'end-of-file' after 99 of 100 points"
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "defects", "truncated_last_record.las")
with <- list(ncores = sequential())
