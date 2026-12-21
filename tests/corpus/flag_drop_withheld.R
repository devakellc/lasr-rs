# The reader flag -drop_withheld on the synthetic file of format 6, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: V29: return numbers above 7, read as 6 or 7
# [/0/summary/npoints_per_return]
pipeline <- reader(filter = "-drop_withheld") + summarise(zwbin = 10, iwbin = 1000)
on <- fixture("synthetic", "formats", "las1.4_pdrf6.las")
with <- list(ncores = sequential())
