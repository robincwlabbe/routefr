//! Reading the roads of an `.osm.pbf` file, in two passes: ways and turn
//! restrictions first (to know which nodes matter), then the positions and
//! tags of those nodes.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use osmpbf::{Element, ElementReader, RelMemberType};

use crate::coord::Coord;
use crate::network::{OsmRoads, RoadWay};
use crate::profile::{NodeRules, Tags, WayRules, car_node, car_restriction, car_way};
use crate::turns::{RestrictionKind, TurnRestriction, Via, restriction_path};

/// A node position packed in a `u64` (latitude in the high half), or
/// [`MISSING`] for a node not in the extract.
fn pack(c: Coord) -> u64 {
    (u64::from(c.lat_e7 as u32) << 32) | u64::from(c.lon_e7 as u32)
}

/// No valid latitude is `i32::MIN` (that would be -214.7 degrees).
const MISSING: u64 = (i32::MIN as u32 as u64) << 32;

fn unpack(p: u64) -> Option<Coord> {
    (p != MISSING).then_some(Coord {
        lat_e7: (p >> 32) as u32 as i32,
        lon_e7: p as u32 as i32,
    })
}

/// A restriction relation as read: OSM ids of its members.
#[derive(Debug, Clone)]
struct RawRestriction {
    id: i64,
    kind: RestrictionKind,
    from: Vec<i64>,
    via_nodes: Vec<i64>,
    via_ways: Vec<i64>,
    to: Vec<i64>,
}

#[derive(Default)]
struct FirstPass {
    ways: Vec<(i64, Vec<i64>, WayRules)>,
    restrictions: Vec<RawRestriction>,
}

impl FirstPass {
    fn merge(mut self, mut other: Self) -> Self {
        self.ways = concat(self.ways, std::mem::take(&mut other.ways));
        self.restrictions = concat(self.restrictions, other.restrictions);
        self
    }
}

/// Reads the roads usable by cars, and the turn restrictions that apply to
/// cars, from an OSM PBF file.
///
/// The result does not depend on the order in which blocks are decoded:
/// ways and restrictions are sorted by OSM id and nodes are numbered in OSM
/// id order.
pub fn read_roads(path: impl AsRef<Path>) -> Result<OsmRoads, osmpbf::Error> {
    let path = path.as_ref();

    // Pass 1: drivable ways and restriction relations.
    let mut first = ElementReader::from_path(path)?.par_map_reduce(
        |element| {
            let mut out = FirstPass::default();
            match element {
                Element::Way(way) => {
                    let tags: Vec<(&str, &str)> = way.tags().collect();
                    if let Some(rules) = car_way(Tags(&tags)) {
                        out.ways.push((way.id(), way.refs().collect(), rules));
                    }
                }
                Element::Relation(rel) => {
                    let tags: Vec<(&str, &str)> = rel.tags().collect();
                    if let Some(kind) = car_restriction(Tags(&tags)) {
                        let mut r = RawRestriction {
                            id: rel.id(),
                            kind,
                            from: Vec::new(),
                            via_nodes: Vec::new(),
                            via_ways: Vec::new(),
                            to: Vec::new(),
                        };
                        for m in rel.members() {
                            let list = match (m.role(), &m.member_type) {
                                (Ok("from"), RelMemberType::Way) => &mut r.from,
                                (Ok("to"), RelMemberType::Way) => &mut r.to,
                                (Ok("via"), RelMemberType::Node) => &mut r.via_nodes,
                                (Ok("via"), RelMemberType::Way) => &mut r.via_ways,
                                // A from or to member that is not a way:
                                // the restriction cannot be used.
                                (Ok("from" | "to"), _) => &mut r.via_nodes,
                                _ => continue,
                            };
                            list.push(m.member_id);
                        }
                        out.restrictions.push(r);
                    }
                }
                _ => {}
            }
            out
        },
        FirstPass::default,
        FirstPass::merge,
    )?;
    first.ways.sort_unstable_by_key(|w| w.0);
    first.restrictions.sort_unstable_by_key(|r| r.id);

    let mut node_ids: Vec<i64> = first
        .ways
        .iter()
        .flat_map(|w| w.1.iter().copied())
        .collect();
    node_ids.sort_unstable();
    node_ids.dedup();

    // Pass 2: positions and rules of the nodes used by those ways. Positions
    // go straight into their slot; only nodes with rules of their own are
    // collected, so no list of every node is ever built.
    let index = |id: i64| node_ids.binary_search(&id).ok();
    let packed: Vec<AtomicU64> = (0..node_ids.len())
        .map(|_| AtomicU64::new(MISSING))
        .collect();
    let place = |id: i64, coord: Coord, tags: &mut dyn Iterator<Item = (&str, &str)>| {
        let Some(i) = index(id) else {
            return Vec::new();
        };
        packed[i].store(pack(coord), Ordering::Relaxed);
        let tags: Vec<(&str, &str)> = tags.collect();
        if tags.is_empty() {
            return Vec::new();
        }
        let rules = car_node(Tags(&tags));
        if rules == NodeRules::default() {
            Vec::new()
        } else {
            vec![(i as u32, rules)]
        }
    };
    let ruled: Vec<(u32, NodeRules)> = ElementReader::from_path(path)?.par_map_reduce(
        |element| match element {
            Element::DenseNode(node) => {
                let coord = Coord {
                    lat_e7: node.decimicro_lat(),
                    lon_e7: node.decimicro_lon(),
                };
                place(node.id(), coord, &mut node.tags())
            }
            Element::Node(node) => {
                let coord = Coord {
                    lat_e7: node.decimicro_lat(),
                    lon_e7: node.decimicro_lon(),
                };
                place(node.id(), coord, &mut node.tags())
            }
            _ => Vec::new(),
        },
        Vec::new,
        concat,
    )?;

    let coords: Vec<Option<Coord>> = packed.into_iter().map(|p| unpack(p.into_inner())).collect();
    let mut node_rules = vec![NodeRules::default(); node_ids.len()];
    for (i, rules) in ruled {
        node_rules[i as usize] = rules;
    }

    // Restrictions as node paths, on drivable ways only.
    let way_nodes = |id: i64| -> Option<&[i64]> {
        let i = first.ways.binary_search_by_key(&id, |w| w.0).ok()?;
        Some(&first.ways[i].1)
    };
    let mut restrictions = Vec::new();
    let mut skipped_restrictions = 0;
    for r in &first.restrictions {
        let resolved = resolve(r, way_nodes).and_then(|path| {
            path.iter()
                .map(|&id| index(id).map(|i| i as u32))
                .collect::<Option<Vec<u32>>>()
        });
        match resolved {
            Some(nodes) => restrictions.push(TurnRestriction {
                kind: r.kind,
                nodes,
            }),
            None => skipped_restrictions += 1,
        }
    }

    let ways = first
        .ways
        .into_iter()
        .map(|(_, refs, rules)| RoadWay {
            nodes: refs
                .iter()
                .map(|&id| index(id).expect("every way node was collected") as u32)
                .collect(),
            rules,
        })
        .collect();

    Ok(OsmRoads {
        coords,
        node_rules,
        ways,
        restrictions,
        skipped_restrictions,
    })
}

/// Node path of a restriction (OSM ids), if its members are one from way,
/// one to way, and either one via node or via ways, all drivable and
/// fitting together.
fn resolve<'a>(
    r: &RawRestriction,
    way_nodes: impl Fn(i64) -> Option<&'a [i64]>,
) -> Option<Vec<i64>> {
    let (&[from], &[to]) = (r.from.as_slice(), r.to.as_slice()) else {
        return None;
    };
    let (from, to) = (way_nodes(from)?, way_nodes(to)?);
    match (r.via_nodes.as_slice(), r.via_ways.is_empty()) {
        (&[v], true) => restriction_path(from, Via::Node(v), to),
        (&[], false) => {
            let via: Vec<&[i64]> = r
                .via_ways
                .iter()
                .map(|&id| way_nodes(id))
                .collect::<Option<_>>()?;
            restriction_path(from, Via::Ways(&via), to)
        }
        _ => None,
    }
}

fn concat<T>(mut a: Vec<T>, mut b: Vec<T>) -> Vec<T> {
    if a.len() < b.len() {
        std::mem::swap(&mut a, &mut b);
    }
    a.append(&mut b);
    a
}
