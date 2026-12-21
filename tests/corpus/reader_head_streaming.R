# A reader that keeps the first 1,000 points of Topography.las ("head n"), in
# a pipeline that streams.
#
# Covers: the reader filter head n in streaming mode (7.2, FX-16, OQ-26)
# Golden: yes
# Shows: 1,000 points, as in loaded mode (reader_head)
# Deviations: none
pipeline <- reader(filter = "head 1000") + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
