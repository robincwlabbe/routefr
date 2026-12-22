"""Road graphs and addresses of France for optimization.

Positions are ``(lon, lat)`` in degrees. Times are in milliseconds and
distances in meters, as ``uint32``, with ``UNREACHABLE`` where there is no
route.
"""

from os import PathLike
from typing import Any, TypedDict

import numpy as np
import numpy.typing as npt

__version__: str

UNREACHABLE: int
"""Matrix cells with no route, in both the times and the distances."""

Points = npt.ArrayLike
"""Anything numpy reads as an array of shape ``(n, 2)`` of ``(lon, lat)``."""

class Route(TypedDict):
    time_ms: int
    distance_m: int
    geometry: npt.NDArray[np.float64]
    """Positions ``(lon, lat)`` of the route's shape, shape ``(k, 2)``."""

class Graph:
    """A road graph prepared by ``routefr-osm import``, for matrices and routes.

    Loading takes a few seconds for the whole of France and holds the graph
    in memory (about 6 GB for France). Every method may be called from
    several Python threads at once: the computation runs without the GIL.
    """

    def __init__(self, path: str | PathLike[str]) -> None: ...
    @property
    def nodes(self) -> int:
        """Nodes of the road graph (crossings and dead ends)."""
    @property
    def edges(self) -> int:
        """Directed edges of the road graph."""
    @property
    def states(self) -> int:
        """States of the turn graph, the graph the searches run on."""
    @property
    def bbox(self) -> tuple[float, float, float, float]:
        """``(min lon, min lat, max lon, max lat)`` of the roads."""
    def snap(
        self, points: Points
    ) -> tuple[npt.NDArray[np.float64], npt.NDArray[np.float64]]:
        """Where each point joins the roads as a departure.

        Returns the positions on the road, shape ``(n, 2)``, and the
        distances to them in meters, shape ``(n,)``.
        """
    def matrix(
        self,
        sources: Points,
        targets: Points | None = None,
        *,
        threads: int | None = None,
        max_snap_m: float = 5000.0,
    ) -> tuple[npt.NDArray[np.uint32], npt.NDArray[np.uint32]]:
        """Travel times (ms) and distances (m) from every source to every target.

        Each array has shape ``(len(sources), len(targets))``, with
        ``UNREACHABLE`` where there is no route. Without targets, from the
        sources to themselves. Each cell is the cost of
        ``route(source, target)``. Points more than ``max_snap_m`` meters
        from the roads raise ``ValueError``. ``threads`` defaults to the
        number of cores.
        """
    def route(
        self,
        origin: tuple[float, float],
        destination: tuple[float, float],
        *,
        max_snap_m: float = 5000.0,
    ) -> Route | None:
        """The fastest route between two ``(lon, lat)`` positions, or None."""

class Geocoder:
    """An address index built by ``routefr-geocode import`` from the BAN.

    Results are dicts with the fields of the HTTP API: ``type``
    (``housenumber``, ``street``, ``locality`` or ``municipality``),
    ``label``, ``score`` (0 to 1), ``position`` ``(lon, lat)``, ``name``,
    ``postcode``, ``citycode``, ``city``, ``context``, ``id``,
    ``importance``, and ``housenumber``, ``street``, ``oldcity`` when they
    apply (``distance_m`` for ``reverse``).
    """

    def __init__(self, path: str | PathLike[str]) -> None: ...
    @property
    def stats(self) -> dict[str, int]:
        """``municipalities``, ``streets``, ``localities``, ``housenumbers``, ``words``."""
    def search(
        self, query: str, limit: int = 5, *, autocomplete: bool = False
    ) -> list[dict[str, Any]]:
        """Addresses matching ``query``, the best first (``limit`` 1 to 50)."""
    def search_many(
        self, queries: list[str], limit: int = 1, *, threads: int | None = None
    ) -> list[list[dict[str, Any]]]:
        """``search`` for each query, on ``threads`` threads, in order."""
    def positions(
        self, queries: list[str], *, threads: int | None = None
    ) -> tuple[npt.NDArray[np.float64], npt.NDArray[np.float64]]:
        """The best position of each query, for a matrix.

        Returns positions ``(lon, lat)``, shape ``(n, 2)``, NaN where
        nothing is found, and scores, shape ``(n,)``, 0 where nothing is
        found. A score below 0.5 or so usually means a wrong address.
        """
    def reverse(self, lon: float, lat: float, limit: int = 1) -> list[dict[str, Any]]:
        """The addresses nearest to ``(lon, lat)``, within 5 km, nearest first."""
