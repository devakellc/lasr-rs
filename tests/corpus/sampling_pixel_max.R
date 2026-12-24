# sampling_pixel() with max: the point of highest intensity of each cell of 5 m.
#
# Covers: sampling_pixel with a method and an attribute (EN-29)
# Golden: yes
# Deviations: none
pipeline <- reader() +
  sampling_pixel(5, method = "max", use_attribute = "Intensity") +
  write_las(out("pixels.laz"))
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
