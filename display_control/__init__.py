"""Display control server and agent."""

import re
from pathlib import Path

DEFAULT_VERSION = "0.1.0-dev"
_SEMVER = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z.-]+)?")


def read_build_version(path: Path = Path(__file__).with_name("build_version.txt")) -> str:
    """Version SemVer écrite dans l'image par le build (Dockerfile, ARG APP_VERSION)."""
    try:
        version = path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return DEFAULT_VERSION
    return version if _SEMVER.fullmatch(version) else DEFAULT_VERSION


__version__ = read_build_version()
RELEASE_LABEL = f"BETA · v{__version__}"
