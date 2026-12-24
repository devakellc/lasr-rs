# load_matrix() with check = FALSE of the matrix of load_matrix_check, which its
# check refuses: every coordinate is doubled.
#
# Covers: check false of load_matrix (ST-14)
# Golden: yes
# Deviations: none
matrix <- load_matrix(diag(c(2, 2, 2, 1)), check = FALSE)
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("scaled.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
