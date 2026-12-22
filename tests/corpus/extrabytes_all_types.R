# summarise on extrabytes/all_types.las: extra bytes of types 1 to 10, with
# and without scale and offset, type 0, a deprecated array type and trailing
# bytes.
#
# Covers: extra bytes read (DM-3)
# Golden: yes
# Deviations: V29: the points of return numbers and numbers of returns above 7,
# counted as 6 or 7 by lasR [/0/summary/npoints_per_return]
pipeline <- reader() + summarise()
on <- fixture("synthetic", "extrabytes", "all_types.las")
with <- list(ncores = sequential())
