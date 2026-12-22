# One summarise per extra-bytes attribute of extrabytes/all_types.las, each
# keeping the points above the median value of the attribute: the counts show
# whether scale and offset are applied as the options say.
#
# Covers: extra-bytes values (DM-3), conditions on them (FX-1)
# Golden: yes
# Shows: every attribute gives 50 points but those of type 7: unsigned 64-bit
# values above 2^63 are read as negative (t7_raw: 7, t7_scaled: 0, V46);
# t8_raw gives 49 because its largest value, 2^63 - 1, is read as -2^63 (V154)
# Deviations: V46: the summaries of t7_raw and t7_scaled, 7 and 0 points in
# lasR, which reads the unsigned 64-bit values as signed, 50 and 50 by DM-3
# [/12/summary/npoints, /12/summary/nsingle, /12/summary/nwithheld,
# /12/summary/nsynthetic, /12/summary/npoints_per_return,
# /12/summary/npoints_per_class, /12/summary/z_histogram,
# /12/summary/i_histogram, /12/summary/density, /12/summary/pulse_density,
# /13/summary/npoints, /13/summary/nsingle, /13/summary/nwithheld,
# /13/summary/nsynthetic, /13/summary/npoints_per_return,
# /13/summary/npoints_per_class, /13/summary/z_histogram,
# /13/summary/i_histogram, /13/summary/density, /13/summary/pulse_density]; V154:
# the summary of t8_raw, 49 points in lasR, 50 by DM-3
# [/14/summary/npoints, /14/summary/nsingle, /14/summary/nwithheld,
# /14/summary/nsynthetic, /14/summary/npoints_per_return,
# /14/summary/npoints_per_class, /14/summary/z_histogram,
# /14/summary/i_histogram, /14/summary/density, /14/summary/pulse_density]; V29:
# the points of return numbers above 7, counted as 6 or 7 by lasR
# [/0/summary/npoints_per_return, /1/summary/npoints_per_return,
# /2/summary/npoints_per_return, /3/summary/npoints_per_return,
# /4/summary/npoints_per_return, /5/summary/npoints_per_return,
# /6/summary/npoints_per_return, /7/summary/npoints_per_return,
# /8/summary/npoints_per_return, /9/summary/npoints_per_return,
# /10/summary/npoints_per_return, /11/summary/npoints_per_return,
# /12/summary/npoints_per_return, /13/summary/npoints_per_return,
# /14/summary/npoints_per_return, /15/summary/npoints_per_return,
# /16/summary/npoints_per_return, /17/summary/npoints_per_return,
# /18/summary/npoints_per_return, /19/summary/npoints_per_return,
# /20/summary/npoints_per_return, /21/summary/npoints_per_return,
# /22/summary/npoints_per_return]
s <- function(f) summarise(zwbin = 100, iwbin = 100000, filter = f)
pipeline <- reader() +
  s("t1_raw > 134.5") + s("t1_scaled > 1001") +
  s("t2_raw > -9.5") + s("t2_scaled > 1000.225") +
  s("t3_raw > 33095") + s("t3_scaled > 1298.13") +
  s("t4_raw > 3883") + s("t4_scaled > 994.57") +
  s("t5_raw > 1839587103") + s("t5_scaled > 26019754.725") +
  s("t6_raw > 18859229.5") + s("t6_scaled > 2648920.975") +
  s("t7_raw > 8351405782261592064") + s("t7_scaled > 93725681574289616") +
  s("t8_raw > 783315249002766336") + s("t8_scaled > -2511163954334843") +
  s("t9_raw > 122426.75") + s("t9_scaled > 925.176875") +
  s("t10_raw > -97045943870.98") + s("t10_scaled > -8354001153.155625") +
  s("t4_scale_only > -984.5") + s("t4_offset_only > -277") +
  s("t6_nodata_min_max > -312386397")
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
