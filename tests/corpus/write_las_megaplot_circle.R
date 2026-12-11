# A circle query of radius 20 m on Megaplot.las written to one LAS file.
#
# Covers: reader_circles (DM-19, DM-22), write_las merged (ST-9, IO-52)
# Golden: yes
# Deviations: V25: the WKT record lasR adds, and with it bit 4 of the global
# encoding, the number of records and the offset to the point data
# [megaplot_circle.las#records, megaplot_circle.las#header:global_encoding,
# megaplot_circle.las#header:number_of_vlrs,
# megaplot_circle.las#header:offset_to_point_data]
pipeline <- reader_circles(684850, 5017900, 20) +
  write_las(out("megaplot_circle.las"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
