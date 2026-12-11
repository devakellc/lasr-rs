# summarise with metrics on ept-test-multi cut into 100 m chunks.
#
# Covers: by-grid chunks on an EPT source (DM-18, V3, V12)
# Golden: yes
# Shows: 73,409 points for 73,403: points on the edges of the chunks are
# counted twice (V1)
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential(), chunk = 100)
