"""lasrust processes airborne lidar point clouds: https://github.com/devakellc/lasrust"""

import os as _os

from . import _stages
from ._library import library as _library
from ._pipeline import Pipeline, PipelineInfo, create_pipeline, execute, pipeline_info
from ._run import LasrustError, LasrustWarning, PipelineError, RunError, plan, run
from ._stages import *

__version__: str = _library.lasrust_version().decode()

__all__ = [
    "LasrustError",
    "LasrustWarning",
    "Pipeline",
    "PipelineError",
    "PipelineInfo",
    "RunError",
    "available_threads",
    "create_pipeline",
    "execute",
    "has_omp_support",
    "has_remote",
    "pipeline_info",
    "plan",
    "run",
]
__all__ += _stages.__all__


def has_remote() -> bool:
    """Whether http, https and s3 can be read, as in every wheel that is published."""
    return bool(_library.lasrust_has_remote())


def has_omp_support() -> bool:
    """Whether a run can have several threads: always. It is for scripts of pylasr."""
    return True


def available_threads() -> int:
    """The number of threads that this machine has for the program."""
    if hasattr(_os, "sched_getaffinity"):
        return len(_os.sched_getaffinity(0))
    return _os.cpu_count() or 1
