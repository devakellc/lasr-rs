# A rectangle on ept-test-multi written to LAS with buffer 0.
#
# Covers: bounded EPT query and write_las (V2, IO-53)
# Golden: yes
# Shows: the 73,403 points of the four tiles the rectangle touches are
# written, not the 2,101 inside it (V2)
pipeline <- reader_rectangles(273450, 5274450, 273500, 5274500) +
  write_las(out("ept_rectangle.las"))
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
