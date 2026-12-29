"""Stages put together, as pylasr has them."""

from __future__ import annotations

import json
import os
import secrets
import tempfile
from collections.abc import Callable, Iterable, Sequence
from typing import Any, NamedTuple

from ._run import Event, PipelineError, StrPath, describe, plan, run, to_text

Stage = dict[str, Any]


def paths(files: StrPath | Iterable[StrPath]) -> list[str]:
    several = [files] if isinstance(files, (str, os.PathLike)) else files
    return [os.fspath(file) for file in several]


class Pipeline:
    """Stages, one after the other, and how to run them. `+` puts two together; the result
    has the options of the first. An index gives one stage of it as a pipeline, from the end
    when it is negative."""

    def __init__(self, stages: Iterable[Stage] = ()) -> None:
        self._stages = list(stages)
        self._files: list[str] = []
        self._noprocess: list[bool] = []
        self._processing: dict[str, Any] = {
            "ncores": [1, 0],
            "strategy": "concurrent-points",
            "buffer": 0,
            "progress": False,
            "chunk": 0,
            "independent_files": False,
            "verbose": False,
            "profile_file": "",
            "progress_file": "",
            "log_file": "",
        }

    def _copy(self) -> Pipeline:
        copy = Pipeline(self._stages)
        copy._files, copy._noprocess = list(self._files), list(self._noprocess)
        copy._processing = dict(self._processing)
        return copy

    def __add__(self, other: Pipeline) -> Pipeline:
        if not isinstance(other, Pipeline):
            return NotImplemented
        copy = self._copy()
        copy._stages += other._stages
        return copy

    def __iadd__(self, other: Pipeline) -> Pipeline:  # noqa: PYI034
        if not isinstance(other, Pipeline):
            return NotImplemented
        self._stages += other._stages
        return self

    def __getitem__(self, index: int) -> Pipeline:
        return Pipeline([self._stages[index]])

    def __len__(self) -> int:
        return len(self._stages)

    def __repr__(self) -> str:
        return f"<lasrust.Pipeline: {' + '.join(s['algoname'] for s in self._stages) or 'empty'}>"

    def to_string(self) -> str:
        """The stages with their keys."""
        line = "-----------\n"
        texts = []
        for stage in self._stages:
            keys = (f"  {k} : {v}\n" for k, v in stage.items() if k not in ("algoname", "uid"))
            texts.append(f"{line}{stage['algoname']} (uid:{stage['uid']})\n{''.join(keys)}")
        return "".join(texts) + line

    def set_files(self, files: StrPath | Iterable[StrPath]) -> None:
        """The sources: files, directories, virtual point clouds and EPT datasets, here or on
        a server."""
        self._files = paths(files)

    def set_sequential_strategy(self) -> None:
        """One thread."""
        self._processing |= {"ncores": [1, 0], "strategy": "sequential"}

    def set_concurrent_points_strategy(self, ncores: int) -> None:
        """So many threads, 0 for all. How they are shared out is up to the engine: this is the
        same as `set_concurrent_files_strategy`."""
        self._processing |= {"ncores": [ncores, 0], "strategy": "concurrent-points"}

    def set_concurrent_files_strategy(self, ncores: int) -> None:
        """So many threads, 0 for all."""
        self._processing |= {"ncores": [ncores, 0], "strategy": "concurrent-files"}

    def set_nested_strategy(self, ncores1: int, ncores2: int) -> None:
        """As many threads as the product of the two."""
        self._processing |= {"ncores": [ncores1, ncores2], "strategy": "nested"}

    def set_buffer(self, buffer: float) -> None:
        """A buffer around each chunk, wider than what the stages ask for."""
        self._processing["buffer"] = buffer

    def set_chunk(self, chunk: float) -> None:
        """Squares of this side instead of files; 0 for files."""
        self._processing["chunk"] = chunk

    def set_independent_files(self, independent_files: bool) -> None:
        """Each file by itself, without its neighbours."""
        self._processing["independent_files"] = independent_files

    def set_noprocess(self, noprocess: Sequence[bool]) -> None:
        """For each file whether it only gives points to the buffers of the others."""
        self._noprocess = list(noprocess)

    def set_progress(self, progress: bool) -> None:
        """Whether `execute` shows a line of progress on standard error."""
        self._processing["progress"] = progress

    def set_verbose(self, verbose: bool) -> None:
        """Has no effect; pylasr has it."""
        self._processing["verbose"] = verbose

    def set_profile_file(self, path: StrPath) -> None:
        """A file with the times of each stage for each chunk."""
        self._processing["profile_file"] = os.fspath(path)

    def set_progress_file(self, path: StrPath) -> None:
        """A file that holds the percentage done."""
        self._processing["progress_file"] = os.fspath(path)

    def set_log_file(self, path: StrPath) -> None:
        """A file with the options of the run and a line for each chunk."""
        self._processing["log_file"] = os.fspath(path)

    def set_checkpoint(self, path: StrPath, resume: bool = False) -> None:
        """A file that notes which chunks are done; with `resume` a run goes on with it."""
        self._processing |= {"checkpoint": os.fspath(path), "resume": resume}

    def has_reader(self) -> bool:
        """Whether a stage reads the points. Without one, all points are read."""
        return any(stage["algoname"] == "reader" for stage in self._stages)

    def has_catalog(self) -> bool:
        """Whether a stage names the sources. `execute` adds one."""
        return any(stage["algoname"] == "build_catalog" for stage in self._stages)

    def to_dict(self) -> dict[str, Any]:
        """The JSON of the pipeline, as `lasrust.run` and the command line take it. The
        function of a `callback` is in it as it is."""
        stages = list(self._stages)
        if not self.has_reader():
            stages.insert(0, new_stage("reader"))
        if self._files and not self.has_catalog():
            catalog = new_stage("build_catalog", files=self._files)
            for key in ("buffer", "chunk", "independent_files"):
                catalog[key] = self._processing[key]
            if self._noprocess:
                catalog["noprocess"] = self._noprocess
            stages.insert(0, catalog)
        return {"processing": dict(self._processing), "pipeline": stages}

    def write_json(self, path: StrPath = "") -> str:
        """Writes the JSON to a file, a new one for temporary files without a name, and gives
        the name."""
        text = to_text(self.to_dict(), indent=2)
        name = os.fspath(path)
        if not name:
            number, name = tempfile.mkstemp(prefix="lasrust-pipeline-", suffix=".json")
            os.close(number)
        with open(name, "w", encoding="utf-8") as file:
            file.write(text)
        return name

    def _on(self, files: StrPath | Iterable[StrPath] | None) -> dict[str, Any]:
        copy = self._copy()
        if files is not None:
            copy.set_files(files)
        return copy.to_dict()

    def execute(
        self,
        files: StrPath | Iterable[StrPath] | None = None,
        *,
        threads: int | None = None,
        memory: int | str | None = None,
        io_concurrency: int | None = None,
        temp_dir: StrPath | None = None,
        allow_missing: bool | None = None,
        keep_going: bool | None = None,
        keep_partial: bool | None = None,
        progress: bool | None = None,
        on_event: Callable[[Event], object] | None = None,
    ) -> dict[str, Any]:
        """Runs the pipeline on these files, or on those of `set_files`. The options, what it
        returns and what it raises are those of `lasrust.run`; `progress` goes before
        `set_progress`."""
        return run(
            self._on(files),
            threads=threads,
            memory=memory,
            io_concurrency=io_concurrency,
            temp_dir=temp_dir,
            allow_missing=allow_missing,
            keep_going=keep_going,
            keep_partial=keep_partial,
            progress=self._processing["progress"] if progress is None else progress,
            on_event=on_event,
        )

    def plan(self, files: StrPath | Iterable[StrPath] | None = None) -> dict[str, Any]:
        """What `execute` would read, and in which chunks, without a run."""
        return plan(self._on(files))


def new_stage(algoname: str, **keys: Any) -> Stage:
    return {"algoname": algoname, "uid": secrets.token_hex(6), "output": "", "filter": [], **keys}


def create_pipeline() -> Pipeline:
    """An empty pipeline."""
    return Pipeline()


def execute(
    pipeline: Pipeline | StrPath, files: StrPath | Iterable[StrPath] | None = None, **options: Any
) -> dict[str, Any]:
    """Runs a pipeline on files, or the JSON file of one, which names its files itself. The
    options are those of `Pipeline.execute`."""
    if isinstance(pipeline, Pipeline):
        return pipeline.execute(files, **options)
    if files is not None:
        raise TypeError("a JSON file names its files itself")
    return run(pipeline, **options)


class PipelineInfo(NamedTuple):
    """What a pipeline says without a run."""

    #: Whether it takes the points batch by batch, and never holds all those of a chunk.
    streamable: bool
    #: Whether it reads points, and not headers alone.
    read_points: bool
    #: The buffer around each chunk, as far as the pipeline alone tells.
    buffer: float
    #: Every pipeline is.
    parallelizable: bool = True


def pipeline_info(pipeline: Pipeline | StrPath) -> PipelineInfo:
    """What the pipeline, or the JSON file of one, needs. It may name no files."""
    if isinstance(pipeline, Pipeline):
        said = pipeline.to_dict()
        if not pipeline._files and not pipeline.has_catalog():
            # The engine takes no pipeline without a source, and does not look for it here.
            said["processing"]["files"] = ["."]
        needs = describe(said)["needs"]
    else:
        try:
            needs = describe(pipeline)["needs"]
        except PipelineError:
            made = _without_files(pipeline)
            if made is None:
                raise
            needs = describe(made)["needs"]
    return PipelineInfo(needs["streams"], needs["reads_points"], needs["buffer"])


def _without_files(path: StrPath) -> dict[str, Any] | None:
    """What a file holds that names no source, with one; None for any other."""
    try:
        with open(path, encoding="utf-8") as file:
            made = json.load(file)
        if any(stage["algoname"] == "build_catalog" for stage in made["pipeline"]):
            return None
        return {**made, "processing": {"files": ["."], **made.get("processing", {})}}
    except (OSError, ValueError, LookupError, TypeError, AttributeError):
        return None
