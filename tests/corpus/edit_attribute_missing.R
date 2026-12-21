# edit_attribute of an attribute that Example.las does not have, in a
# pipeline that loads the points.
#
# Covers: a missing attribute is an error in loaded mode too (ST-4)
# Expect: error, "No attribute 'ABC' found"
# Deviations: none
pipeline <- reader() + edit_attribute(attribute = "ABC", value = 2) +
  summarise(metrics = "count")
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
