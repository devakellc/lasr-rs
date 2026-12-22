# -keep_class 2 then -keep_every_nth 5 on the synthetic format 6 dataset.
#
# Covers: FX-8 with a flag before it
# Golden: yes
# Shows: LASlib counts the points that the flags before it kept, and keeps
# every fifth ground point; by record number in the file, the ground points
# among every fifth record are kept (V153)
# Deviations: V153: the points kept [/0/summary/npoints, /0/summary/nsingle,
# /0/summary/nwithheld, /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader(filter = "-keep_class 2 -keep_every_nth 5") + summarise()
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
