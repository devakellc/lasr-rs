# summarise with metrics on the bcts tiles, two files at a time.
#
# Covers: strategy concurrent-files (EN-6), chunk order whatever the timing
# Golden: yes
# Deviations: V40: the last bits of area, density and pulse_density, within
# the tolerance of result.json [/0/summary/area, /0/summary/density,
# /0/summary/pulse_density]
pipeline <- reader() + summarise(metrics = c("count", "z_mean"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_files(2))
