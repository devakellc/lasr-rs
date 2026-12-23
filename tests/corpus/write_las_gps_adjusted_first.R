# write_las of gps/adjusted.las and gps/week.las to one file: the GPS times of
# the one are of the week, those of the other adjusted standard GPS time.
#
# Covers: a merged file of sources whose GPS times are of two encodings (IO-27,
# D137)
# Golden: yes
# Shows: lasR writes the 16 points without a word, with bit 0 of the global
# encoding set, as the first file has it, over the same 16 times (V97)
# Deviations: V97: lasR writes the file, lasr-rs refuses it before reading,
# since it keeps gpstime [result.json, write_las_gps_adjusted_first.las]
pipeline <- reader() + write_las(out("write_las_gps_adjusted_first.las"))
on <- fixture("synthetic", "gps", c("adjusted.las", "week.las"))
with <- list(ncores = sequential())
