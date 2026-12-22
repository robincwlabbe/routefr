//! Reading the Base Adresse Nationale in the addok format of
//! adresse.data.gouv.fr: one JSON object per line and per municipality,
//! street or locality, the house numbers of a street inside it.

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};

use flate2::read::MultiGzDecoder;
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};

/// What a line of the BAN describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocKind {
    /// A street (a `voie`).
    Street = 0,
    /// A locality without streets (a `lieu-dit`).
    Locality = 1,
    /// A municipality (a `commune`).
    Municipality = 2,
}

impl DocKind {
    /// The kind stored as `v` in an index file.
    pub fn from_u8(v: u8) -> Option<Self> {
        [Self::Street, Self::Locality, Self::Municipality]
            .get(usize::from(v))
            .copied()
    }

    /// The name of the kind in the BAN (`street`, `locality`, `municipality`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Street => "street",
            Self::Locality => "locality",
            Self::Municipality => "municipality",
        }
    }
}

/// A house number of a street.
#[derive(Debug, Clone, PartialEq)]
pub struct Number {
    /// The number, without its suffix.
    pub number: u32,
    /// What follows the digits, as written (`bis`, `B`, ` bat a`).
    pub suffix: String,
    /// Longitude, in degrees.
    pub lon: f64,
    /// Latitude, in degrees.
    pub lat: f64,
}

/// A municipality, street or locality of the BAN.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Street, locality or municipality.
    pub kind: DocKind,
    /// The BAN interoperability key (`06088_2290`), or the INSEE code of a
    /// municipality.
    pub id: String,
    /// Name of the street, locality or municipality.
    pub name: String,
    /// None for a few overseas places.
    pub postcodes: Vec<String>,
    /// INSEE code and name of the municipality.
    pub citycode: String,
    /// Name of the municipality.
    pub city: String,
    /// Other names of the municipality: the former municipality the entry
    /// belonged to, if any.
    pub other_cities: Vec<String>,
    /// Former municipality (`commune déléguée`), if any.
    pub oldcity: Option<String>,
    /// Department number, department and region.
    pub context: String,
    /// Between 0 and 1, from the BAN.
    pub importance: f32,
    /// Longitude of the entry, in degrees.
    pub lon: f64,
    /// Latitude of the entry, in degrees.
    pub lat: f64,
    /// House numbers of a street, in BAN order.
    pub numbers: Vec<Number>,
}

#[derive(Debug)]
/// Why the BAN could not be read.
pub enum ReadError {
    /// The file could not be read.
    Io(io::Error),
    /// A line is not JSON.
    Json {
        /// Line number, from 1.
        line: u64,
        /// What the JSON parser found.
        error: serde_json::Error,
    },
    /// A line is JSON but not a BAN entry.
    Invalid {
        /// Line number, from 1.
        line: u64,
        /// What is wrong with it.
        reason: String,
    },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Json { line, error } => write!(f, "line {line}: {error}"),
            Self::Invalid { line, reason } => write!(f, "line {line}: {reason}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A string or a list of strings: the BAN writes both for the same field.
#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s],
            Self::Many(v) => v,
        }
    }
}

#[derive(Deserialize)]
struct Point {
    lon: f64,
    lat: f64,
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    name: String,
    #[serde(default)]
    postcode: Option<OneOrMany>,
    citycode: OneOrMany,
    city: OneOrMany,
    #[serde(default)]
    oldcity: Option<OneOrMany>,
    #[serde(default)]
    context: String,
    #[serde(default)]
    importance: f64,
    lon: f64,
    lat: f64,
    #[serde(default, deserialize_with = "numbers")]
    housenumbers: Vec<(String, Point)>,
}

/// The `housenumbers` object, kept in its order without building a map.
fn numbers<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, Point)>, D::Error> {
    struct Numbers;
    impl<'de> Visitor<'de> for Numbers {
        type Value = Vec<(String, Point)>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an object of house numbers")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some(entry) = map.next_entry()? {
                out.push(entry);
            }
            Ok(out)
        }
    }
    d.deserialize_any(Numbers)
}

/// Reads one line of the BAN.
pub fn parse_line(line: &str, number: u64) -> Result<Entry, ReadError> {
    let raw: Line = serde_json::from_str(line).map_err(|error| ReadError::Json {
        line: number,
        error,
    })?;
    let invalid = |reason: String| ReadError::Invalid {
        line: number,
        reason,
    };
    let kind = match raw.kind.as_str() {
        "street" => DocKind::Street,
        "locality" => DocKind::Locality,
        "municipality" => DocKind::Municipality,
        other => return Err(invalid(format!("unknown type {other:?}"))),
    };
    // The first code goes with the first name; a few entries have more
    // names than codes (`["Vaunaveys-la-Rochette", "ccvd"]` for one code).
    let codes = raw.citycode.into_vec();
    let mut names = raw.city.into_vec().into_iter();
    let (Some(citycode), Some(city)) = (codes.into_iter().next(), names.next()) else {
        return Err(invalid("no municipality".into()));
    };
    let valid =
        |lon: f64, lat: f64| (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat);
    if !valid(raw.lon, raw.lat) {
        return Err(invalid(format!(
            "position {} {} out of range",
            raw.lon, raw.lat
        )));
    }
    let mut numbers = Vec::with_capacity(raw.housenumbers.len());
    for (key, p) in raw.housenumbers {
        let digits = key.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(number) = key[..digits].parse::<u32>() else {
            return Err(invalid(format!("house number {key:?}")));
        };
        if !valid(p.lon, p.lat) {
            return Err(invalid(format!("house number {key:?} out of range")));
        }
        numbers.push(Number {
            number,
            suffix: key[digits..].to_owned(),
            lon: p.lon,
            lat: p.lat,
        });
    }
    Ok(Entry {
        kind,
        id: raw.id,
        name: raw.name,
        postcodes: raw.postcode.map(OneOrMany::into_vec).unwrap_or_default(),
        citycode,
        city,
        other_cities: names.collect(),
        oldcity: raw.oldcity.and_then(|o| o.into_vec().into_iter().next()),
        context: raw.context,
        importance: raw.importance as f32,
        lon: raw.lon,
        lat: raw.lat,
        numbers,
    })
}

/// Whether a municipality is in metropolitan France or Corsica: the
/// overseas ones (INSEE codes from 97) are left out, as the road graph is.
pub fn in_metropolitan_france(citycode: &str) -> bool {
    !(citycode.starts_with("97") || citycode.starts_with("98"))
}

/// Reads a BAN file (`.ndjson`, or gzipped if its name ends in `.gz`) and
/// keeps the entries whose municipality `keep` accepts. Lines are parsed on
/// every core; the entries come in no particular order.
pub fn read_ban(
    path: impl AsRef<Path>,
    keep: impl Fn(&str) -> bool + Sync,
) -> Result<Vec<Entry>, ReadError> {
    let path = path.as_ref();
    let file = File::open(path)?;
    let input: Box<dyn Read + Send> = if path.extension().is_some_and(|e| e == "gz") {
        Box::new(MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    read_lines(BufReader::with_capacity(1 << 20, input), keep)
}

/// Lines go to the workers in batches, each with the number of its first
/// line; blank lines are skipped there.
fn read_lines(
    mut input: impl BufRead + Send,
    keep: impl Fn(&str) -> bool + Sync,
) -> Result<Vec<Entry>, ReadError> {
    const BATCH: usize = 1024;
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let (batches_in, batches_out) = mpsc::sync_channel::<(u64, Vec<String>)>(2 * workers);
    let batches_out = Arc::new(Mutex::new(batches_out));
    // Set by a worker that met an error: reading stops.
    let failed = AtomicBool::new(false);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let batches = Arc::clone(&batches_out);
                let (keep, failed) = (&keep, &failed);
                s.spawn(move || -> Result<Vec<Entry>, ReadError> {
                    let mut entries = Vec::new();
                    loop {
                        let next = batches
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .recv();
                        let Ok((first, lines)) = next else {
                            return Ok(entries);
                        };
                        for (i, line) in lines.iter().enumerate() {
                            if line.trim().is_empty() {
                                continue;
                            }
                            let entry = parse_line(line, first + i as u64).inspect_err(|_| {
                                failed.store(true, Ordering::Relaxed);
                            })?;
                            if keep(&entry.citycode) {
                                entries.push(entry);
                            }
                        }
                    }
                })
            })
            .collect();
        // The workers hold the only receivers now: if they all stop,
        // sending fails instead of waiting forever.
        drop(batches_out);
        let mut sent = Ok(());
        let mut number = 1;
        let mut batch = Vec::with_capacity(BATCH);
        let mut first = number;
        loop {
            let mut line = String::new();
            match input.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) if failed.load(Ordering::Relaxed) => break,
                Ok(_) => {
                    batch.push(line);
                    number += 1;
                    if batch.len() == BATCH {
                        if batches_in
                            .send((first, std::mem::take(&mut batch)))
                            .is_err()
                        {
                            break;
                        }
                        first = number;
                    }
                }
                Err(e) => {
                    sent = Err(ReadError::Io(e));
                    break;
                }
            }
        }
        if !batch.is_empty() {
            let _ = batches_in.send((first, batch));
        }
        drop(batches_in);
        let mut entries = Vec::new();
        for h in handles {
            entries.extend(h.join().expect("a BAN worker panicked")?);
        }
        sent.map(|()| entries)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUNICIPALITY: &str = r#"{"id": "06001", "banId": "3690717c", "type": "municipality", "name": "Aiglun", "postcode": ["06910"], "citycode": "06001", "x": 1016501.21, "y": 6314674.45, "lon": 6.93806, "lat": 43.860033, "population": 104, "city": "Aiglun", "context": "06, Alpes-Maritimes, Provence-Alpes-Côte d'Azur", "importance": 0.17871}"#;
    const STREET: &str = r#"{"id": "06001_0650", "banId": "5ff45dfe", "name": "Place de la Mairie", "postcode": "06910", "citycode": ["06001"], "oldcitycode": null, "lon": 6.914668, "lat": 43.857636, "x": 1014635.94, "y": 6314314.94, "city": ["Aiglun"], "oldcity": null, "context": "06, Alpes-Maritimes, Provence-Alpes-Côte d'Azur", "type": "street", "importance": 0.29384, "housenumbers": {"1": {"id": "06001_0650_00001", "banId": "2b36db69", "x": 1014655.19, "y": 6314308.44, "lon": 6.914903, "lat": 43.857569}, "2bis": {"id": "06001_0650_00002_bis", "banId": "8149cacf", "x": 1014646.22, "y": 6314309.11, "lon": 6.914792, "lat": 43.857579}}}"#;
    const LOCALITY: &str = r#"{"type": "locality", "importance": 0.30869, "id": "01453_lqve6t", "banId": "138925df", "name": "Chavornay (Chavornay)", "postcode": "01260", "citycode": ["01453", "01097"], "oldcitycode": "01097", "lon": 5.713392, "lat": 45.88102, "x": 910410.02, "y": 6534876.61, "city": ["Arvière-en-Valromey", "Chavornay"], "oldcity": "Chavornay", "context": "01, Ain, Auvergne-Rhône-Alpes"}"#;

    #[test]
    fn reads_the_three_kinds_of_lines() {
        let m = parse_line(MUNICIPALITY, 1).unwrap();
        assert_eq!(m.kind, DocKind::Municipality);
        assert_eq!(m.postcodes, ["06910"]);
        assert_eq!((m.citycode.as_str(), m.city.as_str()), ("06001", "Aiglun"));
        assert!(m.other_cities.is_empty());
        assert!(m.numbers.is_empty());

        let s = parse_line(STREET, 2).unwrap();
        assert_eq!(s.kind, DocKind::Street);
        assert_eq!(s.id, "06001_0650");
        assert_eq!(s.oldcity, None);
        assert_eq!(s.numbers.len(), 2);
        assert_eq!(
            (s.numbers[1].number, s.numbers[1].suffix.as_str()),
            (2, "bis")
        );
        assert_eq!(s.numbers[1].lon, 6.914792);

        let l = parse_line(LOCALITY, 3).unwrap();
        assert_eq!(l.kind, DocKind::Locality);
        assert_eq!(
            (l.citycode.as_str(), l.city.as_str()),
            ("01453", "Arvière-en-Valromey")
        );
        assert_eq!(l.other_cities, ["Chavornay"]);
        assert_eq!(l.oldcity.as_deref(), Some("Chavornay"));
    }

    #[test]
    fn rejects_broken_lines() {
        assert!(matches!(
            parse_line("{", 7),
            Err(ReadError::Json { line: 7, .. })
        ));
        let unknown = MUNICIPALITY.replace("\"municipality\"", "\"planet\"");
        assert!(matches!(
            parse_line(&unknown, 1),
            Err(ReadError::Invalid { .. })
        ));
        let far = STREET.replace("\"lat\": 43.857636", "\"lat\": 143.857636");
        assert!(matches!(
            parse_line(&far, 1),
            Err(ReadError::Invalid { .. })
        ));
    }

    #[test]
    fn tolerates_the_quirks_of_the_ban() {
        // More names than codes, no postcode: both seen in the BAN.
        let more = STREET.replace(r#""city": ["Aiglun"]"#, r#""city": ["Aiglun", "ccvd"]"#);
        assert_eq!(parse_line(&more, 1).unwrap().other_cities, ["ccvd"]);
        let none = MUNICIPALITY.replace(r#""postcode": ["06910"]"#, r#""postcode": null"#);
        assert!(parse_line(&none, 1).unwrap().postcodes.is_empty());
        let nowhere = STREET.replace(r#""citycode": ["06001"]"#, r#""citycode": []"#);
        assert!(matches!(
            parse_line(&nowhere, 1),
            Err(ReadError::Invalid { .. })
        ));
    }

    #[test]
    fn reads_every_line_once_on_all_cores() {
        let mut text = String::new();
        for i in 0..5000 {
            text.push_str(&STREET.replace("06001_0650", &format!("06001_{i:04}")));
            text.push('\n');
            if i % 7 == 0 {
                text.push('\n');
            }
        }
        text.push_str(&MUNICIPALITY.replace("\"06001\"", "\"97101\""));
        let mut entries = read_lines(text.as_bytes(), in_metropolitan_france).unwrap();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(entries.len(), 5000);
        assert!(entries.windows(2).all(|w| w[0].id < w[1].id));

        text.push_str("\nnot json\n");
        // An error stops the reading, wherever it is.
        let long = text.repeat(20);
        assert!(read_lines(long.as_bytes(), |_| true).is_err());
        let error = read_lines(text.as_bytes(), |_| true).unwrap_err();
        assert!(
            matches!(error, ReadError::Json { line, .. } if line == 5000 + 715 + 2),
            "{error}"
        );
    }
}
