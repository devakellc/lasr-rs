# load_matrix() with check = FALSE of the matrix of load_matrix_check, which its
# check refuses: every coordinate is doubled.
#
# Covers: check false of load_matrix (ST-14)
# Golden: yes
# Deviations: V358: lasr-rs refuses the run, for the doubled Y does not fit in
# 32 bits, where lasR gives every point one wrong Y [scaled.las#points]
matrix <- load_matrix(diag(c(2, 2, 2, 1)), check = FALSE)
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("scaled.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
