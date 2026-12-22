//! Car profile: which OSM ways a car may use, in which direction, and how
//! fast; which nodes block the way or cost time to pass.
//!
//! The rules follow the car profile of OSRM (`profiles/car.lua`, v26.11) so
//! that comparisons with it stay meaningful, with these deliberate
//! differences (see `docs/DECISIONS.md`, D12):
//! - ways reserved to some users (`private`, `delivery`, `customers`,
//!   `residents`, ...) are excluded, where OSRM allows them at the start or
//!   end of a route; `destination` is allowed;
//! - French zone limits (`FR:zone30`, `FR:zone20`) are understood;
//! - unknown highway types need an explicit `motorcar` / `motor_vehicle`
//!   permission (OSRM also accepts a plain `access=yes`);
//! - so do ferries: OSRM takes every ferry not closed to cars, most of
//!   them passenger boats.
//!
//! Vehicle dimensions are OSRM's (2.0 m high, 1.9 m wide, 4.8 m long,
//! 2 t): ways and height barriers below them are closed.

use crate::turns::RestrictionKind;

/// OSM tags of one element, as `(key, value)` pairs.
#[derive(Debug, Clone, Copy)]
pub struct Tags<'a, 'b>(pub &'b [(&'a str, &'a str)]);

impl<'a> Tags<'a, '_> {
    /// Value of `key`.
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.0.iter().find(|(k, _)| *k == key).map(|&(_, v)| v)
    }

    /// Value of `prefix:suffix`, without building the key.
    fn get2(&self, prefix: &str, suffix: &str) -> Option<&'a str> {
        self.0
            .iter()
            .find(|(k, _)| {
                k.strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix(':'))
                    == Some(suffix)
            })
            .map(|&(_, v)| v)
    }

    fn is(&self, key: &str, value: &str) -> bool {
        self.get(key) == Some(value)
    }
}

/// What a drivable way means for a car.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WayRules {
    /// Speeds in km/h, per direction relative to the order of the way's
    /// nodes. `None` means the direction is closed to cars.
    pub forward_kmh: Option<f64>,
    /// See [`Self::forward_kmh`].
    pub backward_kmh: Option<f64>,
    /// `junction=roundabout`: turns between roundabout legs cross no
    /// oncoming traffic.
    pub roundabout: bool,
    /// A ferry or a car shuttle train (`route=ferry`, `route=shuttle_train`):
    /// routes cross it, but neither start nor end on it.
    pub ferry: bool,
    /// Time from one end of the way to the other (`duration`), in seconds.
    /// When set, it replaces the speeds: the time is spread along the way
    /// by length.
    pub duration_s: Option<f64>,
}

/// What a node means for a car.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NodeRules {
    /// The node cannot be passed (bollard, block, closed access...).
    pub blocked: bool,
    /// Time lost when entering the node while moving along the way.
    pub penalty_forward_ms: u32,
    /// Time lost when entering the node while moving against the way.
    pub penalty_backward_ms: u32,
}

/// Effective speed is this share of the legal limit (OSRM: `speed_reduction`).
const SPEED_REDUCTION: f64 = 0.8;
/// Speed on ways of an unknown highway type that explicitly allow cars.
const DEFAULT_SPEED_KMH: f64 = 10.0;
/// Speeds on a ferry and on a car shuttle train with no usable `duration`
/// (OSRM: `route_speeds`).
const FERRY_KMH: f64 = 5.0;
const SHUTTLE_TRAIN_KMH: f64 = 10.0;
/// Speed on a movable bridge (`bridge=movable`) with no usable `maxspeed`,
/// for the time lost when it opens (OSRM: `bridge_speeds`). OSRM also
/// opens both directions of such a bridge, one-way or not: we do not.
const MOVABLE_BRIDGE_KMH: f64 = 5.0;

/// Vehicle dimensions, as in OSRM's car profile.
const VEHICLE_HEIGHT_M: f64 = 2.0;
const VEHICLE_WIDTH_M: f64 = 1.9;
const VEHICLE_LENGTH_M: f64 = 4.8;
const VEHICLE_WEIGHT_KG: f64 = 2000.0;

const ACCESS_HIERARCHY: [&str; 4] = ["motorcar", "motor_vehicle", "vehicle", "access"];
const ONEWAY_KEYS: [&str; 3] = ["motorcar", "motor_vehicle", "vehicle"];

/// Access values that let a car through.
const ACCESS_ALLOWED: [&str; 8] = [
    "yes",
    "motorcar",
    "motor_vehicle",
    "vehicle",
    "permissive",
    "designated",
    "hov",
    "destination",
];

/// Access values that close a way or a node to cars. OSRM treats `private`,
/// `delivery`, `customers`, `permit`, `residents` as allowed at the ends of
/// a route only; we exclude them (D12).
const ACCESS_BLOCKED: [&str; 20] = [
    "no",
    "agricultural",
    "forestry",
    "emergency",
    "psv",
    "taxi",
    "share_taxi",
    "minibus",
    "bus",
    "foot",
    "emergency_vehicle",
    "restricted",
    "military",
    "official",
    "customers",
    "private",
    "delivery",
    "permit",
    "residents",
    "unknown",
];

/// Default speed (km/h) of each highway type, used when there is no
/// usable `maxspeed`. Values from OSRM.
fn highway_speed_kmh(highway: &str) -> Option<f64> {
    Some(match highway {
        "motorway" => 90.0,
        "motorway_link" => 45.0,
        "trunk" => 85.0,
        "trunk_link" => 40.0,
        "primary" => 65.0,
        "primary_link" => 30.0,
        "secondary" => 55.0,
        "secondary_link" => 25.0,
        "tertiary" => 40.0,
        "tertiary_link" => 20.0,
        "unclassified" | "residential" => 25.0,
        "living_street" => 10.0,
        "service" => 15.0,
        _ => return None,
    })
}

/// Upper bound (km/h) set by the surface, track type or smoothness.
fn surface_cap_kmh(tags: Tags) -> f64 {
    let surface = match tags.get("surface") {
        Some("cement" | "compacted" | "fine_gravel") => 80.0,
        Some("paving_stones" | "metal" | "bricks") => 60.0,
        Some(
            "grass" | "wood" | "sett" | "grass_paver" | "gravel" | "unpaved" | "ground" | "dirt"
            | "pebblestone" | "tartan",
        ) => 40.0,
        Some("cobblestone" | "clay" | "snow") => 30.0,
        Some("earth" | "stone" | "rocky" | "sand" | "ice") => 20.0,
        Some("laterite") => 15.0,
        Some("mud") => 10.0,
        _ => f64::INFINITY,
    };
    let tracktype = match tags.get("tracktype") {
        Some("grade1") => 60.0,
        Some("grade2") => 40.0,
        Some("grade3") => 30.0,
        Some("grade4") => 25.0,
        Some("grade5") => 20.0,
        _ => f64::INFINITY,
    };
    let smoothness = match tags.get("smoothness") {
        Some("intermediate") => 80.0,
        Some("bad") => 40.0,
        Some("very_bad") => 20.0,
        Some("horrible") => 10.0,
        Some("very_horrible") => 5.0,
        Some("impassable") => 0.0,
        _ => f64::INFINITY,
    };
    surface.min(tracktype).min(smoothness)
}

/// Parses a `maxspeed` value into km/h. `None` for values that set no
/// number (`none`, `signals`, `walk`, unknown zones).
pub fn parse_maxspeed(value: &str) -> Option<f64> {
    let value = value.trim();
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let n: f64 = value[..digits].parse().ok()?;
        let unit = value[digits..].to_ascii_lowercase();
        let n = if unit.contains("mph") || unit.contains("mp/h") {
            n * 1.609_344
        } else if unit.contains("knot") {
            n * 1.852
        } else {
            n
        };
        return (n > 0.0).then_some(n);
    }
    let value = value.to_ascii_lowercase();
    match value.as_str() {
        "fr:rural" => return Some(80.0),
        "fr:zone30" | "fr:zone:30" => return Some(30.0),
        "fr:zone20" | "fr:zone:20" => return Some(20.0),
        _ => {}
    }
    // Generic `CC:type` values (OSRM `maxspeed_table_default`).
    let (country, kind) = value.split_once(':')?;
    if country.len() != 2 {
        return None;
    }
    match kind {
        "urban" => Some(50.0),
        "rural" => Some(90.0),
        "trunk" => Some(110.0),
        "motorway" => Some(130.0),
        _ => None,
    }
}

/// First decimal number in `s` (`.` as separator), as OSRM's `%d+%.?%d*`.
fn first_number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let rest = &s[start..];
    let int_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let mut len = int_len;
    if rest[int_len..].starts_with('.') {
        len += 1 + rest[int_len + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
    }
    rest[..len].trim_end_matches('.').parse().ok()
}

/// Parses a length in meters: `2.5`, `2,5 m`, or feet and inches (`6'6"`).
pub fn parse_meters(value: &str) -> Option<f64> {
    let value = value.replace(',', ".");
    let n = first_number(&value)?;
    Some(match value.find('\'') {
        Some(i) => {
            let inches = value[i..]
                .find(|c: char| c.is_ascii_digit())
                .map_or(0.0, |j| {
                    let digits: String = value[i + j..]
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    digits.parse().unwrap_or(0.0)
                });
            (n * 12.0 + inches) * 0.0254
        }
        None => n,
    })
}

/// Parses a weight in kilograms: metric tons by default, `kg` or `lbs`.
pub fn parse_kilograms(value: &str) -> Option<f64> {
    let value = value.replace(',', ".");
    let n = first_number(&value)?;
    Some(if value.contains("lbs") {
        n * 0.453_592_37
    } else if value.contains("kg") {
        n
    } else {
        n * 1000.0
    })
}

/// Parses a `maxheight` value. Values meaning "the usual height" (`default`,
/// `none`, ...) give 4.5 m, as in OSRM.
fn parse_max_height(value: &str) -> Option<f64> {
    if matches!(value, "default" | "none" | "no-sign" | "unsigned") {
        Some(4.5)
    } else {
        parse_meters(value)
    }
}

/// Whether the vehicle exceeds a physical or legal size limit of the way,
/// in one direction.
fn exceeds_way_limits(tags: Tags, direction: &str) -> bool {
    let limit = |keys: &[&str], parse: fn(&str) -> Option<f64>| {
        directional(tags, keys, direction).and_then(parse)
    };
    limit(&["maxheight:physical", "maxheight"], parse_max_height)
        .is_some_and(|h| h < VEHICLE_HEIGHT_M)
        || limit(
            &["maxwidth:physical", "maxwidth", "width", "est_width"],
            parse_meters,
        )
        .is_some_and(|w| w <= VEHICLE_WIDTH_M)
        || limit(&["maxlength"], parse_meters).is_some_and(|l| l < VEHICLE_LENGTH_M)
        || limit(&["maxweightrating", "maxweight"], parse_kilograms)
            .is_some_and(|w| w < VEHICLE_WEIGHT_KG)
}

/// Value of a tag looked up in hierarchy order, for one direction: for each
/// key, `key:forward` (or `:backward`) first, then `key` itself.
fn directional<'a>(tags: Tags<'a, '_>, keys: &[&str], direction: &str) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| tags.get2(key, direction).or_else(|| tags.get(key)))
}

/// Reduces a list value such as `private;delivery` to its most permissive
/// part, as OSRM does.
fn resolve_access(value: &str) -> &str {
    if !value.contains(';') {
        return value;
    }
    let rank = |v: &str| {
        if ACCESS_ALLOWED.contains(&v) {
            2
        } else if ACCESS_BLOCKED.contains(&v) {
            0
        } else {
            1
        }
    };
    value
        .split(';')
        .map(str::trim)
        .max_by_key(|v| rank(v))
        .unwrap_or(value)
}

fn is_blocked_access(value: Option<&str>) -> bool {
    value.is_some_and(|v| ACCESS_BLOCKED.contains(&resolve_access(v)))
}

/// Whether a way is closed whatever its type: an area, impassable,
/// reversible, under construction.
fn is_closed(tags: Tags) -> bool {
    tags.is("area", "yes")
        || tags.is("impassable", "yes")
        || tags.is("status", "impassable")
        || tags.is("oneway", "reversible")
        || tags
            .get("construction")
            .is_some_and(|c| !matches!(c, "no" | "widening" | "minor"))
}

/// Directions (forward, backward) the one-way rules allow; `implied` if the
/// way is one-way unless tagged otherwise.
fn oneway_directions(tags: Tags, implied: bool) -> (bool, bool) {
    let oneway = ONEWAY_KEYS
        .iter()
        .find_map(|k| tags.get2("oneway", k))
        .or_else(|| tags.get("oneway"));
    match oneway {
        Some("-1") => (false, true),
        Some("yes" | "1" | "true") => (true, false),
        Some("no") => (true, true),
        _ => (true, !implied),
    }
}

/// Whether the vehicle may use the way in direction `direction`
/// (`forward` or `backward`) by an explicit `motorcar` or `motor_vehicle`
/// permission.
fn explicitly_open(tags: Tags, direction: &str) -> bool {
    directional(tags, &ACCESS_HIERARCHY[..2], direction)
        .map(resolve_access)
        .is_some_and(|v| ACCESS_ALLOWED.contains(&v))
}

/// Parses a `duration` value, in seconds: minutes (`25`), `hh:mm`,
/// `hh:mm:ss`, or ISO 8601 (`PT1H30M`), the forms OSRM reads. At least
/// 1 s, as in OSRM.
pub fn parse_duration_s(value: &str) -> Option<f64> {
    let value = value.trim();
    let seconds = if let Some(iso) = value.strip_prefix('P') {
        parse_iso_duration_s(iso)?
    } else {
        let number = |s: &str| -> Option<u64> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        };
        let below_60 = |s: &str| number(s).filter(|&x| x < 60);
        let parts: Vec<&str> = value.split(':').collect();
        let seconds = match parts[..] {
            [m] => number(m)? * 60,
            [h, m] => number(h)? * 3600 + below_60(m)? * 60,
            [h, m, s] => number(h)? * 3600 + below_60(m)? * 60 + below_60(s)?,
            _ => return None,
        };
        seconds as f64
    };
    Some(seconds.max(1.0))
}

/// Parses what follows the `P` of an ISO 8601 duration: weeks and days,
/// then `T` and hours, minutes, seconds. Years and months, whose length
/// varies, are not taken.
fn parse_iso_duration_s(rest: &str) -> Option<f64> {
    let (mut total, mut number, mut time, mut parts) = (0.0, String::new(), false, 0);
    for c in rest.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'T' if !time && number.is_empty() => time = true,
            _ => {
                let unit = match (c, time) {
                    ('W', false) => 604_800.0,
                    ('D', false) => 86_400.0,
                    ('H', true) => 3_600.0,
                    ('M', true) => 60.0,
                    ('S', true) => 1.0,
                    _ => return None,
                };
                total += number.parse::<f64>().ok()? * unit;
                number.clear();
                parts += 1;
            }
        }
    }
    (parts > 0 && number.is_empty()).then_some(total)
}

/// Car rules for a ferry or a car shuttle train (`route` is `ferry` or
/// `shuttle_train`). As in OSRM: the `duration` tag gives the crossing
/// time, otherwise a fixed speed; one-way rules and size limits apply.
/// Unlike OSRM, cars need an explicit `motorcar` or `motor_vehicle`
/// permission: most ferries without one carry passengers only.
fn car_ferry(tags: Tags, route: &str) -> Option<WayRules> {
    if is_closed(tags) {
        return None;
    }
    let (mut forward, mut backward) = oneway_directions(tags, false);
    for (open, dir) in [(&mut forward, "forward"), (&mut backward, "backward")] {
        if !explicitly_open(tags, dir) || exceeds_way_limits(tags, dir) {
            *open = false;
        }
    }
    let speed = if route == "ferry" {
        FERRY_KMH
    } else {
        SHUTTLE_TRAIN_KMH
    };
    (forward || backward).then(|| WayRules {
        forward_kmh: forward.then_some(speed),
        backward_kmh: backward.then_some(speed),
        roundabout: false,
        ferry: true,
        duration_s: tags.get("duration").and_then(parse_duration_s),
    })
}

/// Car rules for a way. `None` if cars cannot use it in either direction.
pub fn car_way(tags: Tags) -> Option<WayRules> {
    if let Some(route @ ("ferry" | "shuttle_train")) = tags.get("route") {
        return car_ferry(tags, route);
    }
    let highway = tags.get("highway")?;
    if matches!(highway, "steps" | "construction" | "proposed")
        || is_closed(tags)
        || (highway == "service" && tags.is("service", "emergency_access"))
    {
        return None;
    }

    // `None` for highway types that are not roads for cars by default.
    let base_speed = highway_speed_kmh(highway);

    // Direction allowed by the one-way rules.
    let implied =
        highway == "motorway" || matches!(tags.get("junction"), Some("roundabout" | "circular"));
    let (mut forward, mut backward) = oneway_directions(tags, implied);

    // Access, per direction.
    for (open, dir) in [(&mut forward, "forward"), (&mut backward, "backward")] {
        if is_blocked_access(directional(tags, &ACCESS_HIERARCHY, dir))
            || exceeds_way_limits(tags, dir)
        {
            *open = false;
        }
        // Unknown highway type: only with an explicit permission for cars.
        if base_speed.is_none() && !explicitly_open(tags, dir) {
            *open = false;
        }
    }

    let cap = surface_cap_kmh(tags);
    let speed = |dir: &str| -> Option<f64> {
        let maxspeed = [
            "maxspeed:advisory",
            "maxspeed",
            "source:maxspeed",
            "maxspeed:type",
        ]
        .iter()
        .find_map(|key| {
            tags.get2(key, dir)
                .or_else(|| tags.get(key))
                .and_then(parse_maxspeed)
        });
        let speed = match maxspeed {
            Some(limit) => limit * SPEED_REDUCTION,
            None if tags.is("bridge", "movable") => MOVABLE_BRIDGE_KMH,
            None => base_speed.unwrap_or(DEFAULT_SPEED_KMH),
        };
        let speed = speed.min(cap);
        (speed > 0.0).then_some(speed)
    };

    let rules = WayRules {
        forward_kmh: if forward { speed("forward") } else { None },
        backward_kmh: if backward { speed("backward") } else { None },
        roundabout: tags.is("junction", "roundabout"),
        ..WayRules::default()
    };
    (rules.forward_kmh.is_some() || rules.backward_kmh.is_some()).then_some(rules)
}

/// Whether a relation is a turn restriction for cars, and of which kind.
/// As in OSRM: `type=restriction`, the value of `restriction:motorcar`,
/// `restriction:motor_vehicle`, `restriction:vehicle` or `restriction`
/// (`no_*` or `only_*`), unless `except` lists one of those vehicles.
/// Conditional restrictions are ignored.
pub fn car_restriction(tags: Tags) -> Option<RestrictionKind> {
    if !tags.is("type", "restriction") {
        return None;
    }
    let value = [
        "restriction:motorcar",
        "restriction:motor_vehicle",
        "restriction:vehicle",
        "restriction",
    ]
    .iter()
    .find_map(|k| tags.get(k))?;
    let exempt = tags.get("except").is_some_and(|except| {
        except
            .split(';')
            .any(|v| matches!(v.trim(), "motorcar" | "motor_vehicle" | "vehicle"))
    });
    if exempt {
        None
    } else if value.starts_with("no_") {
        Some(RestrictionKind::No)
    } else if value.starts_with("only_") {
        Some(RestrictionKind::Only)
    } else {
        None
    }
}

/// Car rules for a node.
pub fn car_node(tags: Tags) -> NodeRules {
    let mut rules = NodeRules::default();
    let mut add_penalty = |ms: u32, direction: Option<&str>| match direction {
        Some("forward") => rules.penalty_forward_ms += ms,
        Some("backward") => rules.penalty_backward_ms += ms,
        _ => {
            rules.penalty_forward_ms += ms;
            rules.penalty_backward_ms += ms;
        }
    };

    // Obstacles that cost time (OSRM `Obstacles.process_node`).
    let direction = tags.get("direction");
    match tags.get("highway") {
        Some("traffic_signals") => {
            add_penalty(2_000, tags.get("traffic_signals:direction").or(direction));
        }
        // OSRM only charges `stop=minor` when entering from the minor road,
        // which a node-based graph cannot tell: we ignore it.
        Some("stop") if !tags.is("stop", "minor") => add_penalty(2_000, direction),
        Some("give_way") => add_penalty(1_000, direction),
        _ => {}
    }

    // An explicit access tag decides alone; otherwise look at the barrier.
    if let Some(access) = ACCESS_HIERARCHY.iter().find_map(|k| tags.get(k)) {
        rules.blocked = is_blocked_access(Some(access));
    } else if let Some(barrier) = tags.get("barrier") {
        match barrier {
            "gate" | "lift_gate" => add_penalty(60_000, None),
            "height_restrictor" => {
                rules.blocked = tags
                    .get("maxheight")
                    .and_then(parse_max_height)
                    .is_some_and(|h| h < VEHICLE_HEIGHT_M);
            }
            "cattle_grid" | "border_control" | "toll_booth" | "sally_port" | "no" | "entrance"
            | "arch" => {}
            "bollard" if tags.is("bollard", "rising") => {}
            "kerb"
                if matches!(tags.get("kerb"), Some("lowered" | "flush"))
                    || tags.is("highway", "crossing") => {}
            "fence" if matches!(tags.get("sensory"), Some("audible" | "audio")) => {}
            _ => rules.blocked = true,
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    fn way(tags: &[(&str, &str)]) -> Option<WayRules> {
        car_way(Tags(tags))
    }

    fn speeds(forward: Option<f64>, backward: Option<f64>) -> Option<WayRules> {
        Some(WayRules {
            forward_kmh: forward,
            backward_kmh: backward,
            ..WayRules::default()
        })
    }

    fn node(tags: &[(&str, &str)]) -> NodeRules {
        car_node(Tags(tags))
    }

    fn close(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() < 1e-9)
    }

    #[test]
    fn turn_restrictions_for_cars() {
        let r = |tags: &[(&str, &str)]| car_restriction(Tags(tags));
        let base = [("type", "restriction"), ("restriction", "no_left_turn")];
        assert_eq!(r(&base), Some(RestrictionKind::No));
        assert_eq!(
            r(&[("type", "restriction"), ("restriction", "only_straight_on")]),
            Some(RestrictionKind::Only)
        );
        assert_eq!(
            r(&[
                ("type", "restriction"),
                ("restriction:motorcar", "no_u_turn")
            ]),
            Some(RestrictionKind::No)
        );
        // Other vehicles, exemptions, conditions, other relations.
        assert_eq!(
            r(&[("type", "restriction"), ("restriction:hgv", "no_left_turn")]),
            None
        );
        assert_eq!(r(&[base[0], base[1], ("except", "bicycle;motorcar")]), None);
        assert_eq!(
            r(&[base[0], base[1], ("except", "psv")]),
            Some(RestrictionKind::No)
        );
        assert_eq!(
            r(&[
                ("type", "restriction"),
                (
                    "restriction:conditional",
                    "no_left_turn @ (Mo-Fr 07:00-09:00)"
                )
            ]),
            None
        );
        assert_eq!(
            r(&[("type", "route"), ("restriction", "no_left_turn")]),
            None
        );
    }

    #[test]
    fn default_speed_by_highway_type() {
        assert_eq!(
            way(&[("highway", "primary")]),
            speeds(Some(65.0), Some(65.0))
        );
        assert_eq!(
            way(&[("highway", "residential")]),
            speeds(Some(25.0), Some(25.0))
        );
        assert_eq!(
            way(&[("highway", "service")]),
            speeds(Some(15.0), Some(15.0))
        );
        assert_eq!(way(&[("highway", "footway")]), None);
        assert_eq!(way(&[("highway", "cycleway")]), None);
        assert_eq!(way(&[("highway", "steps")]), None);
        assert_eq!(way(&[("building", "yes")]), None);
    }

    #[test]
    fn maxspeed_overrides_the_default_with_a_reduction() {
        let s = way(&[("highway", "residential"), ("maxspeed", "50")]).unwrap();
        assert!(close(s.forward_kmh, 40.0));
        assert!(close(s.backward_kmh, 40.0));
        let s = way(&[("highway", "primary"), ("maxspeed", "FR:urban")]).unwrap();
        assert!(close(s.forward_kmh, 40.0));
        // Advisory speed comes first; forward/backward values win per direction.
        let s = way(&[
            ("highway", "primary"),
            ("maxspeed", "70"),
            ("maxspeed:backward", "50"),
        ])
        .unwrap();
        assert!(close(s.forward_kmh, 56.0));
        assert!(close(s.backward_kmh, 40.0));
        let s = way(&[
            ("highway", "primary"),
            ("maxspeed", "70"),
            ("maxspeed:advisory", "30"),
        ])
        .unwrap();
        assert!(close(s.forward_kmh, 24.0));
        // Unusable values fall back to the highway default.
        let s = way(&[("highway", "motorway"), ("maxspeed", "none")]).unwrap();
        assert!(close(s.forward_kmh, 90.0));
        // source:maxspeed is used when maxspeed is missing.
        let s = way(&[("highway", "tertiary"), ("source:maxspeed", "FR:zone30")]).unwrap();
        assert!(close(s.forward_kmh, 24.0));
    }

    #[test]
    fn movable_bridges_are_slow_unless_a_maxspeed_says_otherwise() {
        let s = way(&[("highway", "secondary"), ("bridge", "movable")]).unwrap();
        assert!(close(s.forward_kmh, 5.0));
        assert!(close(s.backward_kmh, 5.0));
        // As in OSRM, a maxspeed wins over the bridge.
        let s = way(&[
            ("highway", "secondary"),
            ("bridge", "movable"),
            ("maxspeed", "30"),
        ])
        .unwrap();
        assert!(close(s.forward_kmh, 24.0));
        // Other bridges keep the speed of their road; one-way stays one-way.
        let s = way(&[("highway", "secondary"), ("bridge", "yes")]).unwrap();
        assert!(close(s.forward_kmh, 55.0));
        let s = way(&[
            ("highway", "secondary"),
            ("bridge", "movable"),
            ("oneway", "yes"),
        ])
        .unwrap();
        assert!(close(s.forward_kmh, 5.0));
        assert_eq!(s.backward_kmh, None);
    }

    #[test]
    fn ferries_need_an_explicit_permission_for_cars() {
        let ferry = |extra: &[(&'static str, &'static str)]| {
            let mut tags = vec![("route", "ferry")];
            tags.extend_from_slice(extra);
            car_way(Tags(&tags))
        };
        let s = ferry(&[("motorcar", "yes")]).unwrap();
        assert!(s.ferry);
        assert!(close(s.forward_kmh, 5.0));
        assert!(close(s.backward_kmh, 5.0));
        assert_eq!(s.duration_s, None);
        assert!(ferry(&[("motor_vehicle", "designated")]).is_some());
        // No permission, a general one, or a closed one: passengers only.
        assert_eq!(ferry(&[]), None);
        assert_eq!(ferry(&[("access", "yes"), ("foot", "yes")]), None);
        assert_eq!(ferry(&[("vehicle", "yes")]), None);
        assert_eq!(ferry(&[("motor_vehicle", "no")]), None);
        assert_eq!(ferry(&[("motorcar", "no"), ("motor_vehicle", "yes")]), None);
        assert_eq!(ferry(&[("motor_vehicle", "private")]), None);
        // One-way rules, size limits and the duration apply.
        let s = ferry(&[("motorcar", "yes"), ("oneway", "yes")]).unwrap();
        assert_eq!(s.backward_kmh, None);
        assert_eq!(ferry(&[("motorcar", "yes"), ("maxweight", "1.5")]), None);
        let s = ferry(&[("motorcar", "yes"), ("duration", "01:30")]).unwrap();
        assert_eq!(s.duration_s, Some(5400.0));
        // A road tagged as a ferry route is a ferry.
        let s = ferry(&[("highway", "primary"), ("motorcar", "yes")]).unwrap();
        assert!(s.ferry && close(s.forward_kmh, 5.0));
        // Car shuttle trains.
        let s = car_way(Tags(&[
            ("route", "shuttle_train"),
            ("motorcar", "yes"),
            ("duration", "35"),
        ]))
        .unwrap();
        assert!(s.ferry && close(s.forward_kmh, 10.0));
        assert_eq!(s.duration_s, Some(2100.0));
        // Roads are not ferries.
        assert!(!way(&[("highway", "primary")]).unwrap().ferry);
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration_s("25"), Some(1500.0));
        assert_eq!(parse_duration_s("01:05"), Some(3900.0));
        assert_eq!(parse_duration_s("25:00"), Some(90_000.0));
        assert_eq!(parse_duration_s("0:15:30"), Some(930.0));
        assert_eq!(parse_duration_s("PT1H30M"), Some(5400.0));
        assert_eq!(parse_duration_s("PT45S"), Some(45.0));
        assert_eq!(parse_duration_s("P1DT2H"), Some(93_600.0));
        assert_eq!(parse_duration_s("PT0.5H"), Some(1800.0));
        // At least a second.
        assert_eq!(parse_duration_s("0"), Some(1.0));
        for bad in [
            "", "1:75", "1h30", "01:30:", "-5", "P", "PT", "P1H", "PT1D", "PT5",
        ] {
            assert_eq!(parse_duration_s(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_maxspeed_values() {
        assert_eq!(parse_maxspeed("50"), Some(50.0));
        assert_eq!(parse_maxspeed("50 km/h"), Some(50.0));
        assert!(close(parse_maxspeed("30 mph"), 30.0 * 1.609_344));
        assert_eq!(parse_maxspeed("FR:urban"), Some(50.0));
        assert_eq!(parse_maxspeed("FR:rural"), Some(80.0));
        assert_eq!(parse_maxspeed("fr:motorway"), Some(130.0));
        assert_eq!(parse_maxspeed("FR:zone30"), Some(30.0));
        assert_eq!(parse_maxspeed("DE:rural"), Some(90.0));
        assert_eq!(parse_maxspeed("none"), None);
        assert_eq!(parse_maxspeed("walk"), None);
        assert_eq!(parse_maxspeed("signals"), None);
        assert_eq!(parse_maxspeed("0"), None);
        assert_eq!(parse_maxspeed(""), None);
    }

    #[test]
    fn surface_caps_the_speed() {
        let s = way(&[("highway", "primary"), ("surface", "sett")]).unwrap();
        assert!(close(s.forward_kmh, 40.0));
        let s = way(&[("highway", "residential"), ("surface", "sett")]).unwrap();
        assert!(close(s.forward_kmh, 25.0));
        assert_eq!(
            way(&[("highway", "unclassified"), ("smoothness", "impassable")]),
            None
        );
    }

    #[test]
    fn one_way_streets() {
        assert_eq!(
            way(&[("highway", "residential"), ("oneway", "yes")]),
            speeds(Some(25.0), None)
        );
        assert_eq!(
            way(&[("highway", "residential"), ("oneway", "-1")]),
            speeds(None, Some(25.0))
        );
        assert_eq!(
            way(&[("highway", "residential"), ("oneway", "no")]),
            speeds(Some(25.0), Some(25.0))
        );
        // Implied by roundabouts and motorways, unless oneway=no.
        assert_eq!(
            way(&[("highway", "primary"), ("junction", "roundabout")]),
            Some(WayRules {
                roundabout: true,
                ..speeds(Some(65.0), None).unwrap()
            })
        );
        assert_eq!(
            way(&[("highway", "primary"), ("junction", "circular")]),
            speeds(Some(65.0), None)
        );
        assert_eq!(way(&[("highway", "motorway")]), speeds(Some(90.0), None));
        assert_eq!(
            way(&[("highway", "motorway"), ("oneway", "no")]),
            speeds(Some(90.0), Some(90.0))
        );
        // Not implied by motorway links.
        assert_eq!(
            way(&[("highway", "motorway_link")]),
            speeds(Some(45.0), Some(45.0))
        );
        // Vehicle-specific oneway wins; reversible ways are excluded.
        assert_eq!(
            way(&[
                ("highway", "residential"),
                ("oneway", "yes"),
                ("oneway:motor_vehicle", "no")
            ]),
            speeds(Some(25.0), Some(25.0))
        );
        assert_eq!(
            way(&[("highway", "residential"), ("oneway", "reversible")]),
            None
        );
    }

    #[test]
    fn access_restrictions() {
        assert_eq!(
            way(&[("highway", "residential"), ("access", "private")]),
            None
        );
        assert_eq!(
            way(&[("highway", "residential"), ("motor_vehicle", "no")]),
            None
        );
        assert_eq!(way(&[("highway", "service"), ("access", "delivery")]), None);
        assert!(way(&[("highway", "residential"), ("access", "destination")]).is_some());
        // The most specific key wins.
        assert!(
            way(&[
                ("highway", "residential"),
                ("access", "no"),
                ("motor_vehicle", "yes")
            ])
            .is_some()
        );
        assert_eq!(
            way(&[
                ("highway", "residential"),
                ("access", "yes"),
                ("motorcar", "no")
            ]),
            None
        );
        // Lists resolve to their most permissive value.
        assert!(
            way(&[
                ("highway", "residential"),
                ("access", "private;destination")
            ])
            .is_some()
        );
        // Per-direction access.
        assert_eq!(
            way(&[("highway", "residential"), ("motor_vehicle:backward", "no")]),
            speeds(Some(25.0), None)
        );
        // Emergency service roads.
        assert_eq!(
            way(&[("highway", "service"), ("service", "emergency_access")]),
            None
        );
    }

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_meters("2.5"), Some(2.5));
        assert_eq!(parse_meters("2,5 m"), Some(2.5));
        assert_eq!(parse_meters("3"), Some(3.0));
        assert!((parse_meters("6'6\"").unwrap() - 1.9812).abs() < 1e-9);
        assert_eq!(parse_meters("narrow"), None);
        assert_eq!(parse_max_height("default"), Some(4.5));
        assert_eq!(parse_max_height("below_default"), None);
        assert_eq!(parse_kilograms("3.5"), Some(3500.0));
        assert_eq!(parse_kilograms("1500 kg"), Some(1500.0));
        assert!((parse_kilograms("1000 lbs").unwrap() - 453.592_37).abs() < 1e-9);
    }

    #[test]
    fn size_limits_close_ways() {
        let primary = |extra: (&str, &str)| way(&[("highway", "primary"), extra]);
        assert_eq!(primary(("maxwidth", "1.9")), None);
        assert!(primary(("maxwidth", "2")).is_some());
        assert_eq!(primary(("width", "1.5")), None);
        assert_eq!(primary(("maxheight", "1.9")), None);
        assert!(primary(("maxheight", "2")).is_some());
        assert!(primary(("maxheight", "default")).is_some());
        assert_eq!(primary(("maxlength", "4")), None);
        assert_eq!(primary(("maxweight", "1.5")), None);
        assert!(primary(("maxweight", "3.5")).is_some());
        // Per direction.
        assert_eq!(
            way(&[("highway", "primary"), ("maxheight:backward", "1.8")]),
            speeds(Some(65.0), None)
        );
    }

    #[test]
    fn unknown_highway_types_need_explicit_car_access() {
        assert_eq!(way(&[("highway", "track")]), None);
        assert_eq!(way(&[("highway", "pedestrian")]), None);
        assert_eq!(way(&[("highway", "pedestrian"), ("access", "yes")]), None);
        assert_eq!(
            way(&[("highway", "track"), ("motor_vehicle", "yes")]),
            speeds(Some(10.0), Some(10.0))
        );
        assert_eq!(
            way(&[("highway", "track"), ("motor_vehicle", "agricultural")]),
            None
        );
    }

    #[test]
    fn excluded_ways() {
        assert_eq!(way(&[("highway", "construction")]), None);
        assert_eq!(
            way(&[("highway", "primary"), ("construction", "yes")]),
            None
        );
        assert!(way(&[("highway", "primary"), ("construction", "minor")]).is_some());
        assert_eq!(way(&[("highway", "service"), ("area", "yes")]), None);
        assert_eq!(
            way(&[("highway", "primary"), ("status", "impassable")]),
            None
        );
    }

    #[test]
    fn node_barriers() {
        assert!(node(&[("barrier", "bollard")]).blocked);
        assert!(node(&[("barrier", "block")]).blocked);
        assert!(!node(&[("barrier", "bollard"), ("bollard", "rising")]).blocked);
        assert!(!node(&[("barrier", "toll_booth")]).blocked);
        assert!(!node(&[("barrier", "height_restrictor")]).blocked);
        assert!(!node(&[("barrier", "height_restrictor"), ("maxheight", "2.2")]).blocked);
        assert!(node(&[("barrier", "height_restrictor"), ("maxheight", "1.9")]).blocked);
        assert!(!node(&[("barrier", "kerb"), ("kerb", "lowered")]).blocked);
        assert!(!node(&[("barrier", "bollard"), ("motor_vehicle", "yes")]).blocked);
        assert!(node(&[("barrier", "gate"), ("access", "private")]).blocked);
        assert!(node(&[("access", "no")]).blocked);
        assert!(!node(&[("highway", "crossing")]).blocked);
        assert_eq!(node(&[]), NodeRules::default());
    }

    #[test]
    fn node_penalties() {
        let gate = node(&[("barrier", "gate")]);
        assert!(!gate.blocked);
        assert_eq!(
            (gate.penalty_forward_ms, gate.penalty_backward_ms),
            (60_000, 60_000)
        );
        let lights = node(&[("highway", "traffic_signals")]);
        assert_eq!(
            (lights.penalty_forward_ms, lights.penalty_backward_ms),
            (2_000, 2_000)
        );
        let lights = node(&[
            ("highway", "traffic_signals"),
            ("traffic_signals:direction", "backward"),
        ]);
        assert_eq!(
            (lights.penalty_forward_ms, lights.penalty_backward_ms),
            (0, 2_000)
        );
        let stop = node(&[("highway", "stop"), ("direction", "forward")]);
        assert_eq!(
            (stop.penalty_forward_ms, stop.penalty_backward_ms),
            (2_000, 0)
        );
        assert_eq!(
            node(&[("highway", "stop"), ("stop", "minor")]),
            NodeRules::default()
        );
        let give_way = node(&[("highway", "give_way")]);
        assert_eq!(give_way.penalty_forward_ms, 1_000);
    }
}
