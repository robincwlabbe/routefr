"""The Python module on real data: Monaco's roads and the Alpes-Maritimes
addresses by default (ROUTEFR_TEST_GRAPH, ROUTEFR_TEST_GEOCODE to change
them). Tests whose file is missing are skipped.

Run by scripts/check_py.sh.
"""

import os
import threading
import unittest
from pathlib import Path

import numpy as np

import routefr

ROOT = Path(__file__).resolve().parents[3]
GRAPH = Path(os.environ.get("ROUTEFR_TEST_GRAPH", ROOT / "data/graphs/monaco-latest.graph"))
GEOCODE = Path(
    os.environ.get("ROUTEFR_TEST_GEOCODE", ROOT / "data/ban/alpes-maritimes.geocode")
)


def random_points(graph, n, seed):
    """Points over the graph's box."""
    rng = np.random.default_rng(seed)
    lon0, lat0, lon1, lat1 = graph.bbox
    return np.column_stack([rng.uniform(lon0, lon1, n), rng.uniform(lat0, lat1, n)])


@unittest.skipUnless(GRAPH.exists(), f"no {GRAPH}")
class GraphTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.graph = routefr.Graph(GRAPH)

    def test_describes_itself(self):
        g = self.graph
        self.assertGreater(g.nodes, 0)
        self.assertGreater(g.edges, g.nodes)
        self.assertGreaterEqual(g.states, g.edges // 2)
        lon0, lat0, lon1, lat1 = g.bbox
        self.assertLess(lon0, lon1)
        self.assertLess(lat0, lat1)
        self.assertIn("nodes=", repr(g))

    def test_matrix_cells_are_the_routes(self):
        points = random_points(self.graph, 12, 1)
        times, distances = self.graph.matrix(points)
        self.assertEqual(times.dtype, np.uint32)
        self.assertEqual(distances.dtype, np.uint32)
        self.assertEqual(times.shape, (12, 12))
        for i, a in enumerate(points):
            for j, b in enumerate(points):
                route = self.graph.route(tuple(a), tuple(b))
                if route is None:
                    self.assertEqual(times[i, j], routefr.UNREACHABLE)
                    self.assertEqual(distances[i, j], routefr.UNREACHABLE)
                else:
                    self.assertEqual((times[i, j], distances[i, j]),
                                     (route["time_ms"], route["distance_m"]), (i, j))
        self.assertTrue((np.diag(times) == 0).all())

    def test_sources_and_targets(self):
        sources, targets = random_points(self.graph, 5, 2), random_points(self.graph, 7, 3)
        times, distances = self.graph.matrix(sources, targets)
        self.assertEqual(times.shape, (5, 7))
        full, _ = self.graph.matrix(np.vstack([sources, targets]))
        np.testing.assert_array_equal(times, full[:5, 5:])

    def test_threads_change_nothing(self):
        points = random_points(self.graph, 40, 4)
        one = self.graph.matrix(points, threads=1)
        many = self.graph.matrix(points, threads=8)
        np.testing.assert_array_equal(one[0], many[0])
        np.testing.assert_array_equal(one[1], many[1])

    def test_points_in_many_forms(self):
        points = random_points(self.graph, 3, 5)
        expected, _ = self.graph.matrix(points)
        for form in (points.tolist(), tuple(tuple(p) for p in points), list(points), points.T.copy().T):
            got, _ = self.graph.matrix(form)
            np.testing.assert_array_equal(got, expected)

    def test_python_threads_run_together(self):
        points = random_points(self.graph, 30, 6)
        expected, _ = self.graph.matrix(points, threads=1)
        results = []
        workers = [
            threading.Thread(target=lambda: results.append(self.graph.matrix(points, threads=1)[0]))
            for _ in range(4)
        ]
        for w in workers:
            w.start()
        for w in workers:
            w.join()
        self.assertEqual(len(results), 4)
        for r in results:
            np.testing.assert_array_equal(r, expected)

    def test_route_and_snap(self):
        a, b = random_points(self.graph, 2, 7)
        route = self.graph.route(tuple(a), tuple(b))
        self.assertIsNotNone(route)
        self.assertEqual(route["geometry"].shape[1], 2)
        on_road, distances = self.graph.snap([a, b])
        self.assertEqual(on_road.shape, (2, 2))
        np.testing.assert_allclose(route["geometry"][0], on_road[0], atol=1e-6)
        self.assertTrue((distances >= 0).all())

    def test_errors(self):
        lon, lat = self.graph.bbox[:2]
        far = (lon + 5.0, lat + 5.0)
        with self.assertRaisesRegex(ValueError, r"sources\[1\] is .* m from the nearest road"):
            self.graph.matrix([(lon, lat), far])
        with self.assertRaisesRegex(ValueError, r"targets\[0\]"):
            self.graph.matrix([(lon, lat)], [far])
        self.graph.matrix([(lon, lat), far], max_snap_m=float("inf"))
        with self.assertRaisesRegex(ValueError, "not a \\(lon, lat\\) position"):
            self.graph.matrix([(lon, lat), (200.0, 0.0)])
        with self.assertRaisesRegex(ValueError, "shape"):
            self.graph.matrix([1.0, 2.0, 3.0])
        with self.assertRaisesRegex(ValueError, "sources and targets"):
            self.graph.matrix(np.empty((0, 2)))
        with self.assertRaisesRegex(ValueError, "threads"):
            self.graph.matrix([(lon, lat)], threads=0)
        with self.assertRaisesRegex(ValueError, "origin"):
            self.graph.route(far, (lon, lat))
        with self.assertRaises(OSError):
            routefr.Graph(ROOT / "data/no-such.graph")


@unittest.skipUnless(GEOCODE.exists(), f"no {GEOCODE}")
class GeocoderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.geocoder = routefr.Geocoder(GEOCODE)

    def test_reverse_then_search_finds_the_address(self):
        g = self.geocoder
        stats = g.stats
        self.assertGreater(stats["housenumbers"], 0)
        rng = np.random.default_rng(8)
        labels = []
        while len(labels) < 50:
            found = g.reverse(rng.uniform(6.9, 7.4), rng.uniform(43.55, 43.85))
            if found and found[0]["type"] == "housenumber":
                labels.append(found[0])
        queries = [a["label"] for a in labels]
        many = g.search_many(queries)
        self.assertEqual(len(many), len(queries))
        for address, results in zip(labels, many):
            self.assertEqual(results[0]["label"], address["label"])
            self.assertEqual(results, g.search(address["label"], 1))
        positions, scores = g.positions(queries + ["xq zw kv"])
        self.assertEqual(positions.shape, (51, 2))
        np.testing.assert_allclose(positions[:50], [a["position"] for a in labels])
        self.assertTrue((scores[:50] > 0.9).all())

    def test_fields(self):
        best = self.geocoder.search("12 avenue jean medecin nice", 1)[0]
        for field in ("type", "label", "score", "position", "name", "postcode", "citycode",
                      "city", "context", "id", "importance", "housenumber", "street"):
            self.assertIn(field, best)
        near = self.geocoder.reverse(*best["position"], limit=3)
        self.assertEqual(len(near), 3)
        self.assertLessEqual(near[0]["distance_m"], near[1]["distance_m"])

    def test_errors(self):
        with self.assertRaisesRegex(ValueError, "limit"):
            self.geocoder.search("nice", 0)
        with self.assertRaisesRegex(ValueError, "limit"):
            self.geocoder.search_many(["nice"], 51)
        with self.assertRaises(ValueError):
            routefr.Geocoder(GRAPH if GRAPH.exists() else __file__)


if __name__ == "__main__":
    unittest.main()
