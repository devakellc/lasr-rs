# summarise on lasR's extra_byte_deprecated.las: an extra-bytes attribute of
# the deprecated type 13 (two 16-bit integers) before a float Amplitude of
# 42.5.
#
# Covers: extra bytes of a deprecated type read (DM-3)
# Golden: yes
# Shows: Amplitude reads 42.5 and Intensity 100 to 109
# Deviations: none
pipeline <- reader() +
  summarise(metrics = c("Amplitude_min", "Amplitude_max", "i_min", "i_max"))
on <- fixture("lasr", "extra_byte_deprecated.las")
with <- list(ncores = sequential())
