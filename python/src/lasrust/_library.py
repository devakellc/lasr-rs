"""The C interface of the engine by `ctypes`: its rules are in docs/c-interface.md."""

import sys
from ctypes import CDLL, POINTER, c_char_p, c_int32, c_size_t, c_uint32, c_uint64, c_void_p
from pathlib import Path
from typing import Any, ClassVar

QUIET, EVENT, ENDED = range(3)
COMPLETED, INCOMPLETE, REFUSED, FAILED, STOPPED = range(5)
KINDS = {
    INCOMPLETE: "incomplete",
    REFUSED: "refused",
    FAILED: "failed",
    STOPPED: "stopped",
}

_NAMES = {"win32": "lasrust_capi.dll", "darwin": "liblasrust_capi.dylib"}
# CDLL lets go of the lock of the interpreter while a function runs.
library = CDLL(str(Path(__file__).with_name(_NAMES.get(sys.platform, "liblasrust_capi.so"))))


class _Handle(c_void_p):
    """Freed with this object at the latest. Ctrl-C can come while the library makes one,
    before the caller has a name for it: a run would go on, and nobody could stop it."""

    _free: ClassVar[Any]

    def close(self) -> None:
        """May be called twice: the library passes over null."""
        handle, self.value = self.value, None
        self._free(handle)

    __del__ = close


class Pipeline(_Handle):
    _free = library.lasrust_pipeline_free


class Run(_Handle):
    """To close one that goes on stops it, and waits until it has removed what it had
    begun."""

    _free = library.lasrust_run_free


for _name, _gives, *_takes in (
    ("lasrust_version", c_char_p),
    ("lasrust_has_remote", c_int32),
    ("lasrust_pipeline_from_text", Pipeline, c_char_p),
    ("lasrust_pipeline_from_file", Pipeline, c_char_p),
    ("lasrust_pipeline_error", c_char_p, c_void_p),
    ("lasrust_pipeline_error_line", c_uint64, c_void_p),
    ("lasrust_pipeline_error_column", c_uint64, c_void_p),
    ("lasrust_pipeline_error_stage", c_uint64, c_void_p),
    ("lasrust_pipeline_describe", c_char_p, c_void_p),
    ("lasrust_pipeline_free", None, c_void_p),
    ("lasrust_run_start", Run, c_void_p, c_char_p),
    ("lasrust_run_plan", Run, c_void_p, c_char_p),
    ("lasrust_run_info", Run, POINTER(c_char_p), c_size_t),
    ("lasrust_run_next", c_int32, c_void_p, c_uint32, POINTER(c_char_p)),
    ("lasrust_run_column", c_void_p, c_void_p, c_size_t),
    ("lasrust_run_kind", c_int32, c_void_p),
    ("lasrust_run_error", c_char_p, c_void_p),
    ("lasrust_run_result", c_char_p, c_void_p),
    ("lasrust_run_report", c_char_p, c_void_p),
    ("lasrust_run_plan_json", c_char_p, c_void_p),
    ("lasrust_run_info_json", c_char_p, c_void_p),
    ("lasrust_run_free", None, c_void_p),
):
    _function = getattr(library, _name)
    _function.restype, _function.argtypes = _gives, _takes
