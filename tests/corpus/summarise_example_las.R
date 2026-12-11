# summarise on Example.las, one LAS 1.0 file of format 1, by file.
#
# Covers: reader by file, summarise without metrics (ST-3), result summary
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
