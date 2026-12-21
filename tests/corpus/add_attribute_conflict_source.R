# add_extrabytes of Amplitude as a float on extra_byte.las, whose Amplitude
# is an unsigned 16-bit integer with a scale of 0.01.
#
# Covers: adding an attribute that a source has with another type (ST-5)
# Expect: error, "attribute 'Amplitude' with a different definition"
# Deviations: none
pipeline <- reader() +
  add_extrabytes("float", "Amplitude", "Echo signal amplitude [dB]") +
  summarise()
on <- fixture("lasr", "extra_byte.las")
with <- list(ncores = sequential())
