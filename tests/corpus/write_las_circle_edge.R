# write_las of a circle that crosses the west edge of Megaplot.las, and
# summarise.
#
# Covers: a circle crossing the catalog box (DM-19, DM-22, OQ-25), area (ST-3)
# Golden: yes
# Shows: the circle that crosses the west edge keeps its centre and radius
# (lasR issue 147, v0.23): the 231 points of the disc, and the area of the
# whole disc. Before v0.23 lasR replaced it by the circle centred on the
# clipped box with half its width as radius: 113 points
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the
# global encoding, the number of records and the offset to the point data
# [megaplot_circle_edge.las#records,
# megaplot_circle_edge.las#header:global_encoding,
# megaplot_circle_edge.las#header:number_of_vlrs,
# megaplot_circle_edge.las#header:offset_to_point_data]
pipeline <- reader_circles(684770, 5017900, 15) +
  write_las(out("megaplot_circle_edge.las")) + summarise()
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
