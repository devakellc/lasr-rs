# summarise on lasR's extra_byte_datatype0.las: an extra-bytes attribute of
# type 0 (4 opaque bytes) before a float Amplitude of 42.5.
#
# Covers: extra bytes of type 0 read (DM-3)
# Golden: yes
# Shows: Amplitude reads 42.5 and Intensity 100 to 109
# Deviations: none
pipeline <- reader() +
  summarise(metrics = c("Amplitude_min", "Amplitude_max", "i_min", "i_max"))
on <- fixture("lasr", "extra_byte_datatype0.las")
with <- list(ncores = sequential())
