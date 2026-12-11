# write_las of a circle that crosses the west edge of Megaplot.las, and
# summarise.
#
# Covers: a circle crossing the catalog box (DM-19, DM-22, V16), area (ST-3)
# Golden: yes
# Shows: the circle that crosses the west edge is replaced by the circle
# centred on the clipped box with half its width as radius: 113 points instead
# of the 231 of the disc, and the area of that circle (V16)
# Deviations: V16: the points written and the area, 113 points in lasR, 231 in
# the disc; V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file; V30: crs.wkt of the summary, which lasR makes with GDAL from
# the EPSG code
pipeline <- reader_circles(684770, 5017900, 15) +
  write_las(out("megaplot_circle_edge.las")) + summarise()
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
