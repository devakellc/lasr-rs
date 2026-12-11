# A circle query of radius 20 m on Megaplot.las written to one LAS file.
#
# Covers: reader_circles (DM-19, DM-22), write_las merged (ST-9, IO-52)
# Golden: yes
# Deviations: V25: the WKT record (LASF_Projection 2112) lasR adds to the
# written file
pipeline <- reader_circles(684850, 5017900, 20) +
  write_las(out("megaplot_circle.las"))
on <- large("lasr", "Megaplot.las")
with <- list(ncores = sequential())
