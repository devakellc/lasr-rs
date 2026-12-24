# sampling_pixel() with min: the point of lowest GPS time, an f64, of each cell
# of 5 m.
#
# Covers: sampling_pixel with min and an attribute (EN-29, FX-19)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  sampling_pixel(5, method = "min", use_attribute = "gpstime") +
  write_las(out("pixels.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
