# edit_attribute sets the class of the points above 820 m to 9.7.
#
# Covers: edit_attribute with a filter and a value that is not an integer
# (ST-4, V17)
# Golden: yes
# Shows: the value 9.7 is stored as 9 (V17)
# Deviations: V17: Classification of the edited points, 9.7 stored as 9
# (npoints_per_class); V30: crs.wkt of the summary, which lasR makes with GDAL
# from the EPSG code
pipeline <- reader() +
  edit_attribute(filter = "Z > 820", attribute = "Classification", value = 9.7) +
  summarise()
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
