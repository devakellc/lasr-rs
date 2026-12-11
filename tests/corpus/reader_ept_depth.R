# The synthetic EPT dataset read down to depth 1 only.
#
# Covers: depth limit on EPT (FX-6, IO-35)
# Golden: yes
# Shows: 102 points, those of 0-0-0-0 and 1-0-0-0: node 1-1-0-0, whose count
# is -1 in the root hierarchy file, is not read under the depth limit, though
# a full read reads it
# Deviations: V33: the 53 points of node 1-1-0-0, missing in lasR
# [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram,
# /0/summary/i_histogram, /0/summary/density, /0/summary/pulse_density]
pipeline <- reader(depth = 1) + summarise()
on <- fixture("synthetic", "pdrf6", "ept", "ept.json")
with <- list(ncores = sequential())
