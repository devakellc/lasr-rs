# load_matrix() of a matrix that scales, which its check refuses.
#
# Covers: the check of load_matrix (ST-14)
# Golden: no
# Expect: error, "the matrix is not orthogonal"
# Deviations: none
matrix <- load_matrix(diag(c(2, 2, 2, 1)))
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("scaled.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
