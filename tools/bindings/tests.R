# Runs one file of lasR's own R tests, through lasR or through lasrust:
#   Rscript tests.R lasr|ours test-x.R
# Appends to $RESULTS a line for each test: file, name, status (pass, fail, skip, or
# text when it fails by the words of errors alone), why.
suppressMessages({library(testthat); library(lasR)})
args <- commandArgs(TRUE); of <- args[2]
suite <- "/opt/lasr/src/tests/testthat"
ns <- asNamespace("lasR")

# The C interface, called by R itself; call.py shapes what it gave (P6c-2).
if (nzchar(Sys.getenv("SHIM"))) source("/work/tools/bindings/shim.R")
through_c <- function(json, to) {
  lines <- character()
  ran <- run_pipeline(json, show = function(event) if (event$kind != "progress") lines <<- c(lines, told(event)))
  dir.create(to, showWarnings = FALSE)
  put <- function(name, text) writeLines(enc2utf8(as.character(text)), file.path(to, name), useBytes = TRUE)
  put("status", ran$kind); put("told", lines)
  if (!is.null(ran$result)) cat(ran$result, file = file.path(to, "result")) else unlink(file.path(to, "result"))
  if (!is.null(ran$error)) cat(ran$error, file = file.path(to, "error")) else unlink(file.path(to, "error"))
}

# The call that a binding replaces, and nothing else.
if (args[1] == "ours") {
  before <- ns$.APIOPERATIONS
  reads_back <- function(json) {  # the tests look at points with `callback`: lasR reads our files there
    names <- regmatches(json, gregexpr('"algoname": *"[^"]*"', json))[[1]]
    all(grepl("build_catalog|reader|callback", names)) && any(grepl("callback", names))
  }
  operations <- new.env()
  for (name in c("generate_json", "merge_pipeline", "print_pipeline", "get_address", "get_stage_info",
                 "get_stage_by_index", "get_pipeline_info", "make_stage",
                 "cast_pipeline_to_dataframe_compatible", "cast_pipeline_to_xptr_compatible"))
    assign(name, do.call("$", list(before, name)), operations)
  operations$excecute_pipeline <- function(json) {
    text <- paste(readLines(json, warn = FALSE), collapse = "\n")
    if (reads_back(text)) {
      cat(paste0('["', gsub('"', "'", Sys.getenv("TEST")), '", "lasR", 0, "", false]\n'), file = Sys.getenv("CALLS"), append = TRUE)
      return(before$excecute_pipeline(json))
    }
    # A function of R cannot run in lasrust: `callback` there is for a caller that takes the
    # points (ST-44), which this one does not. A catalog that is no files is refused before it,
    # by lasrust.
    names <- regmatches(text, gregexpr('"algoname": *"[^"]*"', text))[[1]]
    catalog <- regmatches(text, regexpr('[{][^{}]*"build_catalog"[^{}]*', text))
    of_files <- !any(grepl('"type": *"(dataframe|externalptr)"', catalog))
    if (of_files && length(at <- grep('"callback"', names)))
      stop("error: stage ", at[1], ", 'callback' is not supported and not planned: it runs R or Python code", call. = FALSE)
    out <- tempfile(fileext = ".R"); told <- tempfile(); ran <- NULL
    if (nzchar(Sys.getenv("SHIM"))) through_c(json, ran <- tempfile())
    call <- function() system2("python3", c("/work/tools/bindings/call.py", json, out, ran), stderr = told)
    if ((status <- call()) == 100) {  # once more, with GeoJSON for GeoPackage
      through_c(readLines(file.path(ran, "again"), warn = FALSE), ran)
      status <- call()
    }
    told <- readLines(told, warn = FALSE)
    if (status != 0) stop(paste(told, collapse = "\n"), call. = FALSE)
    writeLines(told, stderr())  # warnings, where lasR prints its own
    source(out, local = TRUE)$value
  }
  unlockBinding(".APIOPERATIONS", ns); assign(".APIOPERATIONS", operations, ns); lockBinding(".APIOPERATIONS", ns)
}

# An error with another text (D402) fails the test and does not end it, so that what the
# test asks for after it is seen too: above all, whether that is refused as well.
OTHER <- "another text: "
tests <- new.env(parent = ns)
if (args[1] == "ours") tests$expect_error <- function(object, regexp = NULL, ...) {
  if (is.null(regexp) || is.na(regexp)) return(testthat::expect_error(object, regexp, ...))
  error <- tryCatch({ force(object); NULL }, error = identity)
  if (is.null(error)) fail(paste0("no error, and the test wants '", regexp, "'"))
  else if (grepl(regexp, conditionMessage(error))) succeed()
  else fail(paste0(OTHER, conditionMessage(error), " (the test wants '", regexp, "')"))
}

# The name of the test goes to call.py, which writes it beside each run.
# Some names occur twice in a file.
Named <- R6::R6Class("Named", inherit = ListReporter, public = list(
  seen = character(),
  start_test = function(context, test) {
    self$seen <- c(self$seen, test); n <- sum(self$seen == test)
    Sys.setenv(TEST = paste0(of, ": ", test, if (n > 1) paste0(" #", n)))
    super$start_test(context, test)
  }))
reporter <- Named$new()
# lasR's functions that it does not export are in reach, as in a check of the package.
stopped <- tryCatch({
  test_file(file.path(suite, of), reporter = reporter, env = tests,
            package = "lasR", load_package = "none", stop_on_failure = FALSE)
  NULL
}, error = conditionMessage)

one <- function(text) gsub("[\t\n ]+", " ", paste(text, collapse = " | "))
for (test in reporter$get_results()) {
  if (is.null(test$test)) next
  kind <- function(what) Filter(function(r) inherits(r, paste0("expectation_", what)), test$results)
  bad <- c(kind("failure"), kind("error")); skipped <- kind("skip")
  status <- if (length(bad)) "fail" else if (length(skipped)) "skip" else "pass"
  others <- vapply(bad, function(r) startsWith(conditionMessage(r), OTHER), NA)
  if (length(bad) && all(others)) status <- "text"
  why <- vapply(if (length(bad)) bad else skipped, function(r)
    paste0(if (inherits(r, "expectation_error")) "ERROR ", conditionMessage(r)), "")
  cat(paste(c(of, one(test$test), status, one(why)), collapse = "\t"), "\n", sep = "",
      file = Sys.getenv("RESULTS"), append = TRUE)
}
if (!is.null(stopped)) cat(of, "\t(the file)\tfail\tERROR ", one(stopped), "\n", sep = "", file = Sys.getenv("RESULTS"), append = TRUE)
