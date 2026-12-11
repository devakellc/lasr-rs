# stop_if_outside after the reader in a pipeline that streams (summarise
# without metrics): the stopped chunks are still read and streamed through
# the stages that follow stop_if.
#
# Covers: stop_if in streaming mode (EN-47, V18)
# Golden: yes
# Shows: 1,355,607 points, those of bcts_1 and bcts_2: stopped chunks are
# still read and streamed; the stages after stop_if keep the core box of the
# last chunk that was not stopped, so bcts_1 counts whole and bcts_3 and
# bcts_4 count as buffer (V18)
pipeline <- reader() + stop_if_outside(885100, 629450, 885150, 629500) +
  summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
