# write_las of a circle that crosses the west edge of Megaplot.las, and
# summarise.
#
# Covers: a circle crossing the catalog box (DM-19, DM-22, V16), area (ST-3)
# Golden: yes
# Shows: the circle that crosses the west edge is replaced by the circle
# centred on the clipped box with half its width as radius: 113 points instead
# of the 231 of the disc, and the area of that circle (V16)
# Deviations: V16: the points written and the area, 113 points in lasR, 231 in
# the disc [megaplot_circle_edge.las#points, megaplot_circle_edge.las#header,
# /1/summary/npoints, /1/summary/nsingle, /1/summary/nwithheld,
# /1/summary/nsynthetic, /1/summary/npoints_per_return,
# /1/summary/npoints_per_class, /1/summary/z_histogram,
# /1/summary/i_histogram, /1/summary/density, /1/summary/pulse_density,
# /1/summary/area]; V25: the WKT record lasR adds, and with it bit 4 of the
# global encoding, the number of records and the offset to the point data
# [megaplot_circle_edge.las#records,
# megaplot_circle_edge.las#header:global_encoding,
# megaplot_circle_edge.las#header:number_of_vlrs,
# megaplot_circle_edge.las#header:offset_to_point_data]
pipeline <- reader_circles(684770, 5017900, 15) +
  write_las(out("megaplot_circle_edge.las")) + summarise()
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
