#!/usr/bin/env python3
"""Keeps what a car routing engine reads from an OSM extract.

    data/tools/pyosmium/bin/python -I scripts/filter_roads.py <in.osm.pbf> <out.osm.pbf>

Kept: ways of the highway types cars use (those of the speed tables of
OSRM's car profile and of routefr's), ways of any other highway type that
carry an access tag (either profile may open them to cars: a track with
motor_vehicle=yes), ferries and shuttle trains, relations whose type starts
with `restriction`, and every node those use, with its tags (barriers,
traffic signals). Neither profile routes on anything else, so both find the
same routes on the result. OSRM's extraction holds every way and node of
the file, though, and on France, even with all highways (footways and paths
included), that does not fit in the 12.5 GB Docker has: filtered, it does.

Needs pyosmium (PyPI package `osmium`), installed apart from the system:

    python3 -m venv data/tools/pyosmium
    data/tools/pyosmium/bin/pip install --no-deps --only-binary=:all: osmium==4.4.0
"""

import sys

import osmium


ROUTES = {"ferry", "shuttle_train"}
CAR_HIGHWAYS = {
    "motorway", "motorway_link", "trunk", "trunk_link", "primary", "primary_link",
    "secondary", "secondary_link", "tertiary", "tertiary_link", "unclassified",
    "residential", "living_street", "service", "winter_road", "ice_road",
}
# Access tags both profiles read, and their variants (`motor_vehicle:forward`).
ACCESS = ("access", "vehicle", "motor_vehicle", "motorcar")


def wanted(tags) -> bool:
    if tags.get("route") in ROUTES:
        return True
    highway = tags.get("highway")
    if highway is None:
        return False
    return highway in CAR_HIGHWAYS or any(tag.k.startswith(ACCESS) for tag in tags)


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    source, target = sys.argv[1], sys.argv[2]
    ways = restrictions = 0
    # remove_tags=False: the nodes added because a way uses them keep their
    # tags, which say where barriers and traffic signals are.
    with osmium.BackReferenceWriter(target, ref_src=source, overwrite=True, remove_tags=False) as w:
        objects = osmium.FileProcessor(source, osmium.osm.WAY | osmium.osm.RELATION)
        for obj in objects.with_filter(osmium.filter.KeyFilter("highway", "route", "type")):
            if obj.is_way():
                if wanted(obj.tags):
                    w.add_way(obj)
                    ways += 1
            elif obj.tags.get("type", "").startswith("restriction"):
                w.add_relation(obj)
                restrictions += 1
    print(f"{ways} ways, {restrictions} restrictions kept", file=sys.stderr)


if __name__ == "__main__":
    main()
