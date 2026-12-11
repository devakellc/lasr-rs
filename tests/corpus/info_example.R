# info on Example.las: lasR prints the header on standard output and returns
# nothing.
#
# Covers: info (ST-2), a stage that reads no point (EN-16)
# Golden: yes, with standard output
# Deviations: V23: the text of stdout.txt, which lasr-rs prints on standard
# error, as ST-2 requires [stdout.txt]
pipeline <- reader() + info()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
