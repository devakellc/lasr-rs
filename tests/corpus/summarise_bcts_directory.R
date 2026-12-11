# summarise on the directory of the bcts tiles.
#
# Covers: a directory as input, files in the order of the system (V19)
# Golden: yes
# Deviations: V19: the last bits of area, density and pulse_density, within
# the tolerance of result.json [/0/summary/area, /0/summary/density,
# /0/summary/pulse_density]
pipeline <- reader() + summarise()
on <- large("lasr", "bcts")
with <- list(ncores = concurrent_points(2))
