# summarise on Example.las with progress, verbose, a log file, a profile file
# and a progress file.
#
# Covers: progress, verbose, log_file, profile_file, progress_file (EN-6, EN-48)
# Golden: yes
# Deviations: V30: crs.wkt of the summary, which lasR makes with GDAL from the
# EPSG code
pipeline <- reader() + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential(), progress = TRUE, verbose = TRUE,
             log_file = out("log.txt"), profile_file = out("profile.json"),
             progress_file = out("progress.txt"))
