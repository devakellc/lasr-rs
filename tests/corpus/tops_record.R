# local_maximum() with the attributes of the points.
#
# Covers: record_attributes (ST-31)
# Golden: yes
# Deviations: V385: the time and the class are 0
# [tops.geojson#attribute:gpstime, tops.geojson#attribute:Classification];
# V380: 2 of 177 tops [tops.geojson#features, tops.geojson#ids]
pipeline <- reader() + local_maximum(5, ofile = out("tops.geojson"), record_attributes = TRUE)
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
