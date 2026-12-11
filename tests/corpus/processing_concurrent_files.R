# summarise with metrics on the bcts tiles, two files at a time.
#
# Covers: strategy concurrent-files (EN-6), chunk order whatever the timing
# Golden: yes
pipeline <- reader() + summarise(metrics = c("count", "z_mean"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_files(2))
