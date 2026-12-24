# transform_with() a matrix that moves the points, on Example.las.
#
# Covers: load_matrix, transform_with a matrix (ST-14)
# Golden: yes
# Deviations: none
m <- diag(4)
m[1:3, 4] <- c(100.125, -50.5, 3.25)
matrix <- load_matrix(m)
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("translated.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
