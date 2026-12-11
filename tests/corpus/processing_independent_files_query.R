# independent_files with a circle query: lasR refuses the combination when
# it parses the pipeline.
#
# Covers: independent_files (EN-6), an error before reading (EN-10)
# Expect: error, "independent_files cannot be combined with spatial-query readers"
# Deviations: none
pipeline <- reader_circles(273500, 5274500, 20) + summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential(), independent_files = TRUE)
