"""lasrust processes airborne lidar point clouds: https://github.com/devakellc/lasrust"""

from ._library import library as _library
from ._run import LasrustError, LasrustWarning, PipelineError, RunError, info, plan, run

__version__: str = _library.lasrust_version().decode()

__all__ = [
    "LasrustError",
    "LasrustWarning",
    "PipelineError",
    "RunError",
    "has_remote",
    "info",
    "plan",
    "run",
]


def has_remote() -> bool:
    """Whether http, https and s3 can be read, as in every wheel that is published."""
    return bool(_library.lasrust_has_remote())
