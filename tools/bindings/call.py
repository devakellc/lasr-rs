"""What a binding does for one call of lasR's `execute`: writes nothing of its own,
runs lasrust on the JSON that lasR's front end wrote, and gives the result.
`python3 call.py pipeline.json out.R` writes the result as R source, in the shape
of lasR's `Engine::to_R`. The exit status is that of `lasrust`.

$LASRUST is the program, or the shared library of the C interface (P6c-2). R calls that
one itself, by shim.c, and gives this program what came of it:
`call.py pipeline.json out.R ran` with a directory of the files `status`, `result`, `error`
and `told`."""
import contextlib
import json
import os
import subprocess
import sys

LASRUST = os.environ.get("LASRUST", "/lasrust/lasrust")
LOG = os.environ.get("CALLS")


def lasrust(path):
    if LASRUST.endswith(".so"):
        return through_c(path)
    try:
        return subprocess.run([LASRUST, "run", path, "--no-progress"], capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess([], 124, "", "lasrust did not end within 120 s")


def through_c(path):
    """The same by the C interface: what the program would print, and its exit status."""
    import shim
    lines = []
    ran = shim.run_pipeline(path, show=lambda event: event["kind"] == "progress" or lines.append(shim.told(event)))
    return printed(ran.kind, ran.result, ran.error, lines)


def printed(kind, result, error, lines):
    # The error that ended a run is an event too, but none of what never began.
    if error and f"error: {error}" not in lines:
        lines = [*lines, f"error: {error}"]
    status = {0: 0, 1: 1, 2: 2, 3: 1, 4: 130}[kind]
    return subprocess.CompletedProcess([], status, result or "", "".join(line + "\n" for line in lines))


def run(path):
    """The status, the result and what was told on standard error."""
    return finish(path, lasrust(path))


def finish(path, ran):
    if LOG:
        with open(LOG, "a") as log:
            names = [stage["algoname"] for stage in json.load(open(path)).get("pipeline", [])]
            log.write(json.dumps([os.environ.get("TEST", "").replace('"', "'"), names, ran.returncode, ran.stderr]) + "\n")
    return ran.returncode, read(ran), ran.stderr


def of_r(path, directory):
    """What shim.c gave to R."""
    def file(name):
        with contextlib.suppress(FileNotFoundError), open(os.path.join(directory, name), encoding="utf-8") as text:
            return text.read()
        return ""
    ran = printed(int(file("status")), file("result"), file("error"), file("told").splitlines())
    return finish(path, ran)


def read(ran):
    return json.loads(ran.stdout) if ran.returncode == 0 and ran.stdout else []


def r(value):
    if value is None:
        return "NA_real_"
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "c(" + ", ".join(map(r, value)) + ")"
    return repr(value)


def named(pairs):
    pairs = list(pairs)
    return f"stats::setNames(c({', '.join(r(float(v)) for _, v in pairs)}), c({', '.join(r(k) for k, _ in pairs)}))"


def histogram(bins, width):
    """Every bin between the first and the last, named by its lower edge, as in `to_R`."""
    counts = {b["bin"]: b["count"] for b in bins} or {0: 0}
    return named((f"{k * width:.6f}", counts.get(k, 0)) for k in range(min(counts), max(counts) + 1))


def summary(s, stage):
    fields = {k: r(float(s[k])) for k in ("npoints", "nsingle", "nwithheld", "nsynthetic")}
    fields["npoints_per_return"] = named((str(k), v) for k, v in s["npoints_per_return"])
    fields["npoints_per_class"] = named((str(k), v) for k, v in s["npoints_per_class"])
    fields["z_histogram"] = histogram(s["z_histogram"], stage.get("zwbin", 2))
    fields["i_histogram"] = histogram(s["i_histogram"], stage.get("iwbin", 50))
    fields["crs"], fields["epsg"] = r(s["crs"]["wkt"]), f"{s['crs']['epsg']}L"
    fields.update((k, r(float(s[k]))) for k in ("area", "density", "pulse_density"))
    if "metrics" in s:
        columns = ", ".join(f"{r(k)} = as.numeric({r(v)})" for k, v in s["metrics"].items())
        fields["metrics"] = f"data.frame({columns}, check.names = FALSE)"
    return "list(" + ", ".join(f"{k} = {v}" for k, v in fields.items()) + ")"


def source(result, stages):
    """R gives a list named by stage; the JSON has no name for a matrix."""
    summaries = iter([s for s in stages if s["algoname"] == "summarise"])
    parts = []
    for element in result:
        if isinstance(element, list):
            rows = [v for row in element for v in row]
            parts.append(f"load_matrix = matrix({r(rows)}, 4, 4, byrow = TRUE)")
            continue
        ((name, value),) = element.items()
        parts.append(f"{name} = " + (summary(value, next(summaries)) if name == "summary" else r(value)))
    return "list(" + ",\n".join(parts) + ")\n"


if __name__ == "__main__":
    status, result, told = of_r(sys.argv[1], sys.argv[3]) if len(sys.argv) > 3 else run(sys.argv[1])
    sys.stderr.write(told)
    if status == 0:
        with open(sys.argv[2], "w") as out:
            out.write(source(result, json.load(open(sys.argv[1]))["pipeline"]))
    sys.exit(status)
