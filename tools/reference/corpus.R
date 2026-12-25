# Write the JSON of every corpus pipeline, as lasR writes it (plan 2.4).
#
#   Rscript corpus.R <cases dir> <testdata> <data> <out> <copy> <staging dir>
#
# Each <cases dir>/<id>.R builds `pipeline` with lasR's functions and sets
# `on` and `with`, as they would be given to lasR::exec(). Before sourcing a
# case this script defines four helpers that return absolute paths:
# fixture() under <testdata> (tests/data of the repository), large() under
# <data> (the data directory), out() under <out>, a root for outputs, and copy()
# under <copy>, a root for copies of files of <testdata>; corpus.py later
# replaces the roots with placeholders. The JSON is the one exec()
# writes: the same option parsing (parse_options), the same normalisation of
# input paths, and lasR's own generate_json(). It is written to
# <staging dir>/<id>.json; corpus.py does the rest.
#
# lasR is loaded without being attached: attaching it asks r-universe for a
# newer version (check_update), which needs the network. Cases are evaluated
# in an environment whose parent is lasR's namespace, so they call lasR's
# functions, exported or not, by their names.

args <- commandArgs(trailingOnly = TRUE)
if (length(args) != 6L)
  stop("usage: Rscript corpus.R <cases> <testdata> <data> <out> <copy> <staging>")

cases_dir <- args[1]
testdata <- normalizePath(args[2], mustWork = TRUE)
datadir <- args[3]
outroot <- args[4]
copyroot <- args[5]
staging <- args[6]

ns <- asNamespace("lasR")
cases <- sort(list.files(cases_dir, pattern = "\\.R$", full.names = TRUE))
if (length(cases) == 0L) stop("no case in ", cases_dir)

failed <- character()

for (f in cases)
{
  id <- sub("\\.R$", "", basename(f))

  env <- new.env(parent = ns)
  env$fixture <- function(...) file.path(testdata, ...)
  env$large <- function(...) file.path(datadir, ...)
  env$out <- function(...) file.path(outroot, ...)
  env$copy <- function(...) file.path(copyroot, ...)

  ok <- tryCatch(
  {
    sys.source(f, envir = env)
    if (is.null(env$pipeline) || is.null(env$on))
      stop("the case must set 'pipeline' and 'on'")
    if (is.null(env$with[["ncores"]]))
      stop("the case must set with$ncores: lasR's default depends on the machine")

    # lasR::exec(), R/processor.R, up to the generation of the JSON file.
    with <- ns$parse_options(env$on, env$with)
    on <- env$on
    is_remote <- grepl("^https?://|^/vsi", on)
    on[!is_remote] <- normalizePath(on[!is_remote], mustWork = FALSE)
    json <- ns$.APIOPERATIONS$generate_json(env$pipeline, on, with)

    file.copy(json, file.path(staging, paste0(id, ".json")), overwrite = TRUE)
  },
  error = function(e)
  {
    message(id, ": ", conditionMessage(e))
    FALSE
  },
  finally =
  {
    # Options a case may have set globally (set_exec_options).
    ns$unset_exec_option()
    ns$unset_parallel_strategy()
  })

  if (!isTRUE(ok)) failed <- c(failed, id)
}

if (length(failed) > 0L)
{
  message("failed: ", paste(failed, collapse = ", "))
  quit(status = 1)
}
