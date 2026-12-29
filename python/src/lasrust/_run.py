"""Runs, plans and headers."""

from __future__ import annotations

import json
import os
import sys
import warnings
from collections.abc import Callable, Iterable, Mapping
from ctypes import byref, c_char, c_char_p
from typing import Any, TypeAlias, cast

from ._library import (
    COMPLETED,
    ENDED,
    EVENT,
    KINDS,
    Pipeline,
    Run,
    library,
)

StrPath: TypeAlias = "str | os.PathLike[str]"
Event: TypeAlias = "dict[str, Any]"


class LasrustError(ValueError):
    """What stands in the way of a run, a plan or a look at headers."""


class PipelineError(LasrustError):
    """The JSON is no pipeline. `line` and `column` say where in its text, and `stage` in
    which stage, each from 1, or None."""

    def __init__(self, text: str, line: int | None, column: int | None, stage: int | None):
        super().__init__(text)
        self.line, self.column, self.stage = line, column, stage

    def __reduce__(self) -> tuple[Any, ...]:
        return type(self), (str(self), self.line, self.column, self.stage)


class RunError(LasrustError):
    """A run did not go through. `kind` is "refused" when no point was read, "failed",
    "stopped", or "incomplete": then `result` has what there is."""

    def __init__(self, text: str, kind: str, result: Any = None):
        super().__init__(text)
        self.kind, self.result = kind, result

    def __reduce__(self) -> tuple[Any, ...]:
        return type(self), (str(self), self.kind, self.result)


class LasrustWarning(UserWarning):
    """A warning of a run."""


def _text(value: bytes | None) -> str | None:
    return None if value is None else value.decode()


def _json(value: bytes | None) -> Any:
    return None if value is None else json.loads(value)


def _c_text(value: bytes) -> bytes:
    # C, which sees no length, would take what is before it.
    if b"\0" in value:
        raise ValueError("a zero byte in a name")
    return value


def plain(value: Any) -> Any:
    """What JSON has no word for: paths, and the numbers and arrays of NumPy."""
    if hasattr(value, "tolist"):
        return value.tolist()
    return os.fspath(value)


def _callbacks(pipeline: Any) -> list[Any]:
    """The functions of the stages `callback` of a pipeline, None for one without."""
    stages = pipeline.get("pipeline") if isinstance(pipeline, Mapping) else None
    of = [s for s in stages if isinstance(s, Mapping)] if isinstance(stages, (list, tuple)) else []
    found = [stage.get("fun") for stage in of if stage.get("algoname") == "callback"]
    return [fun if callable(fun) else None for fun in found]


def to_text(pipeline: Mapping[str, Any], **options: Any) -> str:
    """The JSON of a pipeline, which has no word for a function."""
    if any(_callbacks(pipeline)):
        is_callback = [
            isinstance(stage, Mapping) and stage.get("algoname") == "callback"
            for stage in pipeline["pipeline"]
        ]
        stages = [
            {**stage, "fun": None} if is_one else stage
            for stage, is_one in zip(pipeline["pipeline"], is_callback, strict=True)
        ]
        pipeline = {**pipeline, "pipeline": stages}
    return json.dumps(pipeline, allow_nan=False, default=plain, **options)


def _open(pipeline: StrPath | Mapping[str, Any]) -> Pipeline:
    if isinstance(pipeline, Mapping):
        text = to_text(pipeline)
        handle = library.lasrust_pipeline_from_text(text.encode())
    else:
        handle = library.lasrust_pipeline_from_file(_c_text(os.fsencode(pipeline)))
    error = _text(library.lasrust_pipeline_error(handle))
    if error is not None:
        # The library has 0 for what it does not know.
        line = library.lasrust_pipeline_error_line(handle) or None
        column = library.lasrust_pipeline_error_column(handle) or None
        stage = library.lasrust_pipeline_error_stage(handle) or None
        handle.close()
        raise PipelineError(error, line, column, stage)
    return cast(Pipeline, handle)


def _options(**options: Any) -> bytes:
    """By the names of the command line, as the library has them."""
    given = {name.replace("_", "-"): value for name, value in options.items() if value is not None}
    return json.dumps(given, allow_nan=False, default=plain).encode()


def _follow(
    run: Run, on_event: Callable[[Event], object], callbacks: _Callbacks | None = None
) -> None:
    """Gives the events to `on_event`, on this thread, until the run has ended. Ctrl-C comes
    between two calls of the library."""
    event = c_char_p()
    while (came := library.lasrust_run_next(run, 100, byref(event))) != ENDED:
        if came != EVENT:
            continue
        what = json.loads(event.value or b"null")
        if what["kind"] != "points":
            on_event(what)
        elif callbacks is not None:
            callbacks.call(run, what)


class _Callbacks:
    """The functions of the stages `callback` of a pipeline, and what they gave."""

    def __init__(self, pipeline: StrPath | Mapping[str, Any], opened: Pipeline) -> None:
        said = _json(library.lasrust_pipeline_describe(opened))
        stages = [
            (stage["number"], stage["uid"])
            for stage in said["stages"]
            if stage["stage"] == "callback"
        ]
        functions = _callbacks(pipeline) or [None] * len(stages)
        self._of: dict[str, Callable[[dict[str, Any]], Any]] = {}
        # In the order of the pipeline; for each the values by the place of the chunk.
        self._values: dict[str, dict[int, Any]] = {}
        for (place, uid), fun in zip(stages, functions, strict=True):
            wrong = None
            if fun is None:
                wrong = "it has no function, which JSON cannot hold: make it with lasrust.callback"
            elif uid in self._of:
                wrong = "it is there twice: make a second one with lasrust.callback"
            if wrong is not None:
                text = f"stage {place}, 'callback' ({uid}): {wrong}"
                raise PipelineError(text, None, None, place)
            self._of[uid], self._values[uid] = fun, {}

    def call(self, run: Run, event: Event) -> None:
        uid = event["stage"]
        data = {
            column["name"]: _array(run, index, column["type"], event["points"])
            for index, column in enumerate(event["columns"])
        }
        self._values[uid][event["chunk"]] = self._of[uid](data)

    def put_into(self, data: Any) -> Any:
        """The result of the run with the values of the functions, one for each chunk."""
        if not self._of or data is None:
            return data
        given = iter(self._values.values())
        result = []
        for one in data:
            if "callback" in one:
                values = next(given)
                several = [values[chunk] for chunk in sorted(values)]
                if all(value is None for value in several):
                    continue
                one = {"callback": several}
            result.append(one)
        return result


def _array(run: Run, index: int, name: str, count: int) -> Any:
    """A copy, which outlives the event: of doubles, as in pylasr, so that a difference of two
    classes is not one of unsigned bytes."""
    import numpy

    kind, bits = name[0], int(name[1:])
    dtype = numpy.dtype(f"{kind}{bits // 8}")
    if count == 0:
        return numpy.empty(0)
    address = library.lasrust_run_column(run, index)
    values = (c_char * (count * dtype.itemsize)).from_address(address)
    return numpy.frombuffer(values, dtype).astype(numpy.float64)


def _show_progress(event: Event) -> None:
    end = "\n" if event["is_last"] else ""
    line = f"\r{int(event['percent']):3} %, chunk {event['chunks']} of {event['of']}{end}"
    print(line, end="", file=sys.stderr, flush=True)


def _error(run: Run, result: Any) -> RunError | None:
    kind = library.lasrust_run_kind(run)
    if kind == COMPLETED:
        return None
    text = _text(library.lasrust_run_error(run)) or "the run did not go through"
    return RunError(text, KINDS.get(kind, "failed"), result)


def run(
    pipeline: StrPath | Mapping[str, Any],
    *,
    threads: int | None = None,
    memory: int | str | None = None,
    io_concurrency: int | None = None,
    temp_dir: StrPath | None = None,
    allow_missing: bool | None = None,
    keep_going: bool | None = None,
    keep_partial: bool | None = None,
    checkpoint: StrPath | None = None,
    resume: bool | None = None,
    result: StrPath | None = None,
    report: StrPath | None = None,
    progress: bool = False,
    on_event: Callable[[Event], object] | None = None,
) -> dict[str, Any]:
    """Runs a pipeline: the name of a JSON file, or what such a file holds as a dict.

    Args:
        threads: Threads that compute, 0 for all, in place of what the pipeline says.
        memory: The memory to plan with, in bytes or as "4G".
        io_concurrency: The most requests to servers at once.
        temp_dir: The directory of scratch files, in place of that of the outputs.
        allow_missing: Go on without parts of an EPT or COPC dataset that are missing.
        keep_going: Go on after a chunk that failed.
        keep_partial: Keep incomplete outputs after a failure.
        checkpoint: A file that notes which chunks are done.
        resume: Go on with the checkpoint of a run that was stopped.
        result: A file for the result, beside what is returned.
        report: A file for the report, beside what is returned.
        progress: Show a line of progress on standard error.
        on_event: Gets each event as a dict with its `kind`: "progress", "text",
            "warning" or "error"; pass over others. It is called on this thread, and an
            exception from it stops the run. Without it texts of stages are printed, and
            warnings are Python's, of the class LasrustWarning.

    Returns:
        A dict: `success`, `data` with what the stages return, `report`, and
        `json_config`, the name of the pipeline's file or None. `success` is False only
        with `keep_going`, when chunks failed.

    Raises:
        PipelineError: The JSON is no pipeline.
        RunError: The run did not go through.
        KeyboardInterrupt: Ctrl-C, after the run has ended and removed what it had begun.
    """
    options = _options(
        threads=threads,
        memory=memory,
        io_concurrency=io_concurrency,
        temp_dir=temp_dir,
        allow_missing=allow_missing,
        keep_going=keep_going,
        keep_partial=keep_partial,
        checkpoint=checkpoint,
        resume=resume,
        result=result,
        report=report,
    )

    def told(event: Event) -> None:
        kind = event["kind"]
        if progress and kind == "progress":
            _show_progress(event)
        if on_event is not None:
            on_event(event)
        elif kind == "text":
            print(event["text"], flush=True)
        # Of an error the exception says enough, unless there is none.
        elif kind == "warning" or kind == "error" and keep_going:
            warnings.warn(event["text"], LasrustWarning, stacklevel=4)

    handle: Run | None = None  # an empty Run would lose a Ctrl-C that comes while it starts
    opened = _open(pipeline)
    try:
        callbacks = _Callbacks(pipeline, opened)
        handle = library.lasrust_run_start(opened, options)
        _follow(handle, told, callbacks)
        data = callbacks.put_into(_json(library.lasrust_run_result(handle)))
        error = _error(handle, data)
        if error is not None and not (error.kind == "incomplete" and keep_going):
            raise error
        return {
            "success": error is None,
            "json_config": None if isinstance(pipeline, Mapping) else os.fspath(pipeline),
            "data": data,
            "report": _json(library.lasrust_run_report(handle)),
        }
    finally:
        if handle is not None:
            handle.close()
        opened.close()


def plan(
    pipeline: StrPath | Mapping[str, Any],
    *,
    threads: int | None = None,
    memory: int | str | None = None,
    io_concurrency: int | None = None,
) -> dict[str, Any]:
    """What a run of the pipeline would read, and in which chunks, as a dict. It reads
    headers and no points."""
    options = _options(threads=threads, memory=memory, io_concurrency=io_concurrency)
    handle: Run | None = None
    opened = _open(pipeline)
    try:
        handle = library.lasrust_run_plan(opened, options)
        _follow(handle, lambda event: None)
        if (error := _error(handle, None)) is not None:
            raise error
        planned: dict[str, Any] = _json(library.lasrust_run_plan_json(handle))
        return planned
    finally:
        if handle is not None:
            handle.close()
        opened.close()


def describe(pipeline: StrPath | Mapping[str, Any]) -> dict[str, Any]:
    """The stages of a pipeline, what it needs and its warnings: pipeline.schema.json."""
    opened = _open(pipeline)
    try:
        said: dict[str, Any] = _json(library.lasrust_pipeline_describe(opened))
        return said
    finally:
        opened.close()


def headers(sources: StrPath | Iterable[StrPath]) -> dict[str, Any]:
    """What the headers of files, directories, virtual point clouds and EPT datasets say,
    here or on a server, as a dict. When one cannot be read it raises a RunError whose
    `result` has the others."""
    several = [sources] if isinstance(sources, (str, os.PathLike)) else sources
    names = [_c_text(os.fsencode(source)) for source in several]
    handle: Run | None = None
    try:
        handle = library.lasrust_run_info((c_char_p * len(names))(*names), len(names))
        _follow(handle, lambda event: None)
        said: dict[str, Any] = _json(library.lasrust_run_info_json(handle))
        if (error := _error(handle, said)) is not None:
            if said is None:
                raise error
            reasons = [one["error"] for one in said["unreadable"]]
            raise RunError("\n".join([f"{error}:", *reasons]), error.kind, said)
        return said
    finally:
        if handle is not None:
            handle.close()
