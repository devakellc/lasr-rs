"""Runs a pipeline through the C interface by `ctypes`, as a module of Python could
(P6c-2). $LASR is the shared library. The rules are in docs/c-interface.md."""
import json
import os
import sys
from collections import namedtuple
from ctypes import CDLL, POINTER, byref, c_char_p, c_int32, c_uint32, c_void_p

QUIET, EVENT, ENDED = range(3)
Ran = namedtuple("Ran", "kind result error")

# CDLL lets go of the lock of the interpreter while a function runs.
library = CDLL(os.environ["LASR"])
for name, gives, *takes in (
    ("lasr_pipeline_from_file", c_void_p, c_char_p),
    ("lasr_pipeline_free", None, c_void_p),
    ("lasr_run_start", c_void_p, c_void_p, c_char_p),
    ("lasr_run_next", c_int32, c_void_p, c_uint32, POINTER(c_char_p)),
    ("lasr_run_stop", None, c_void_p),
    ("lasr_run_kind", c_int32, c_void_p),
    ("lasr_run_result", c_char_p, c_void_p),
    ("lasr_run_error", c_char_p, c_void_p),
    ("lasr_run_free", None, c_void_p),
):
    function = getattr(library, name)
    function.restype, function.argtypes = gives, takes


def told(event):
    """What `lasr run` prints of an event that is no progress."""
    return event["text"] if event["kind"] == "text" else f"{event['kind']}: {event['text']}"


def show_event(event):
    """A line of progress that is written over, and what is told on lines of their own."""
    if event["kind"] == "progress":
        end = "\n" if event["is_last"] else ""
        sys.stderr.write(f"\r{int(event['percent']):3} %, chunk {event['chunks']} of {event['of']}{end}")
    else:
        sys.stderr.write(told(event) + "\n")
    sys.stderr.flush()


def run_pipeline(path, options=None, show=show_event):
    """`show` gets each event, a dict with its `kind`. Ctrl-C comes between two calls of
    the library, as `KeyboardInterrupt`: the run is stopped then, and has ended and
    removed what it had begun when the caller sees it."""
    pipeline = library.lasr_pipeline_from_file(os.fsencode(path))
    run = library.lasr_run_start(pipeline, options and json.dumps(options).encode())
    try:
        library.lasr_pipeline_free(pipeline)
        event = c_char_p()
        while (came := library.lasr_run_next(run, 100, byref(event))) != ENDED:
            if came == EVENT:
                show(json.loads(event.value))
        result, error = library.lasr_run_result(run), library.lasr_run_error(run)
        return Ran(library.lasr_run_kind(run), result and result.decode(), error and error.decode())
    finally:
        library.lasr_run_free(run)
