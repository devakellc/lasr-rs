# summarise on example.copc.laz, a COPC file read whole.
#
# Covers: COPC source as one chunk (V12), summarise (ST-3)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("lasr", "example.copc.laz")
with <- list(ncores = sequential())
