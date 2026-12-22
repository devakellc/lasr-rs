# write_las of gps/week.las and gps/adjusted.las to one file: the GPS times of
# the one are of the week, those of the other adjusted standard GPS time.
#
# Covers: a merged file of sources whose GPS times are of two encodings (IO-27,
# D137)
# Golden: yes
# Shows: lasR writes the 16 points without a word, with bit 0 of the global
# encoding unset, as the first file has it, over the 8 week times and the 8
# adjusted times of 3.0e8 and more; lasinfo then warns that the range violates
# GPS week time (V97)
# Deviations: V97: lasR writes the file, lasr-rs refuses it before reading,
# since it keeps gpstime [result.json, write_las_gps_week_first.las]
pipeline <- reader() + write_las(out("write_las_gps_week_first.las"))
on <- fixture("synthetic", "gps", c("week.las", "adjusted.las"))
with <- list(ncores = sequential())
