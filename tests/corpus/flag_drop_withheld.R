# The reader flag -drop_withheld on the synthetic file of format 6, then summarise.
#
# Covers: reader flags (FX-7)
# Golden: yes
# Deviations: V29: npoints_per_return above 7
pipeline <- reader(filter = "-drop_withheld") + summarise(zwbin = 10, iwbin = 1000)
on <- fixture("synthetic", "formats", "las1.4_pdrf6.las")
with <- list(ncores = sequential())
