# pit_fill() with another value than its default for every parameter, dil_radius
# among them, so that the cells beside a cavity or a spike are filled too.
#
# Covers: the parameters of pit_fill (ST-10, ST-22)
# Golden: yes
# Deviations: none
chm <- rasterize(1, "max", ofile = out("chm.tif"))
pipeline <- reader() + chm +
  pit_fill(chm, lap_size = 5L, thr_lap = 0.8, thr_spk = -1.5, med_size = 5L,
           dil_radius = 1L, ofile = out("filled.tif"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
