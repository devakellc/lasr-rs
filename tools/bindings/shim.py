"""Runs a pipeline through the C interface by `ctypes`, as a module of Python could
(P6c-2). $LASRUST is the shared library. The rules are in docs/c-interface.md."""
import json
import os
import sys
from collections import namedtuple
from ctypes import CDLL, POINTER, byref, c_char_p, c_int32, c_uint32, c_void_p

QUIET, EVENT, ENDED = range(3)
Ran = namedtuple("Ran", "kind result error")


class Run(c_void_p):
    """A run, which is freed with this object. Ctrl-C can come while the library starts a
    run, before the caller has a name for it: it would go on, and nobody could stop it."""

    def close(self):
        """Stops it if it goes on, waits for its end and frees it. A second call does
        nothing."""
        run, self.value = self.value, None
        library.lasrust_run_free(run)

    __del__ = close


# CDLL lets go of the lock of the interpreter while a function runs.
library = CDLL(os.environ["LASRUST"])
for name, gives, *takes in (
    ("lasrust_pipeline_from_file", c_void_p, c_char_p),
    ("lasrust_pipeline_free", None, c_void_p),
    ("lasrust_run_start", Run, c_void_p, c_char_p),
    ("lasrust_run_next", c_int32, c_void_p, c_uint32, POINTER(c_char_p)),
    ("lasrust_run_stop", None, c_void_p),
    ("lasrust_run_kind", c_int32, c_void_p),
    ("lasrust_run_result", c_char_p, c_void_p),
    ("lasrust_run_error", c_char_p, c_void_p),
    ("lasrust_run_free", None, c_void_p),
):
    function = getattr(library, name)
    function.restype, function.argtypes = gives, takes


def told(event):
    """What `lasrust run` prints of an event that is no progress."""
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
    name = os.fsencode(path)
    if b"\0" in name:  # C, which sees no length, would take what is before it
        raise ValueError("a zero byte in the name of the pipeline")
    options = json.dumps(options or {}).encode()
    run = None  # an empty Run would lose a Ctrl-C that comes while it goes
    try:
        pipeline = library.lasrust_pipeline_from_file(name)
        run = library.lasrust_run_start(pipeline, options)
        library.lasrust_pipeline_free(pipeline)
        event = c_char_p()
        while (came := library.lasrust_run_next(run, 100, byref(event))) != ENDED:
            if came == EVENT:
                show(json.loads(event.value))
        result, error = library.lasrust_run_result(run), library.lasrust_run_error(run)
        return Ran(library.lasrust_run_kind(run), result and result.decode(), error and error.decode())
    finally:
        if run:
            run.close()
