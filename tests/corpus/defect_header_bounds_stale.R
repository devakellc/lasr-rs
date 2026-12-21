# summarise and write_las on the synthetic file defects/header_bounds_stale.las,
# whose header box misses 36 of its 100 points.
#
# Covers: header defects (IO-24, V27, V28), errors without a crash (EN-42)
# Golden: yes
# Shows: the 36 points outside the header box are dropped when read: 64 points
# counted and written (V28)
# Deviations: V28: the 36 points outside the header box, dropped by lasR
# [/0/summary/npoints, /0/summary/nsingle, /0/summary/nwithheld,
# /0/summary/nsynthetic, /0/summary/npoints_per_return,
# /0/summary/npoints_per_class, /0/summary/z_histogram, /0/summary/i_histogram,
# /0/summary/density, /0/summary/pulse_density, /0/summary/area,
# stale_copy.las#points, stale_copy.las#header]; V49: guid and file_source_id,
# which lasR sets to 0 [stale_copy.las#header:guid,
# stale_copy.las#header:file_source_id]; V28: the attributes of the 64 points
# lasR writes, without the 36 it drops [stale_copy.las#attribute:Classification,
# stale_copy.las#attribute:EdgeOfFlightline, stale_copy.las#attribute:Intensity,
# stale_copy.las#attribute:Keypoint, stale_copy.las#attribute:NumberOfReturns,
# stale_copy.las#attribute:PointSourceID, stale_copy.las#attribute:ReturnNumber,
# stale_copy.las#attribute:ScanAngle,
# stale_copy.las#attribute:ScanDirectionFlag,
# stale_copy.las#attribute:Synthetic, stale_copy.las#attribute:UserData,
# stale_copy.las#attribute:Withheld, stale_copy.las#attribute:X,
# stale_copy.las#attribute:Y, stale_copy.las#attribute:Z,
# stale_copy.las#attribute:gpstime]
pipeline <- reader() + summarise() + write_las(out("stale_copy.las"))
on <- fixture("synthetic", "defects", "header_bounds_stale.las")
with <- list(ncores = sequential())
