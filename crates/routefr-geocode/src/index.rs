//! The address index (D24): the municipalities, streets and localities of
//! the BAN, in decreasing importance, with their house numbers; an inverted
//! index from words to entries, typos found through deletion keys; and a
//! grid of house numbers for reverse geocoding.
//!
//! A search reads the house number off the start of the query, looks up
//! each other word (exactly, then within one or two typos), starts from the
//! entries of the rarest word and keeps those holding the next rarest ones,
//! then scores what is left:
//!
//! - 0.6 × the share of the query found in the entry, each word weighted by
//!   its rarity (inverse document frequency) and by how well it matched,
//!   each word of the query matching its own word of the entry;
//! - 0.2 × the share of the entry's name found in the query, weighted the
//!   same way (`Rue de Paris` before `Rue de Paris Prolongée`), half of it
//!   for the name's neighboring words that are neighbors in the query
//!   (`route de Nice, Colomars` before `route de Colomars, Nice`);
//! - 0.1 × the importance the BAN gives the entry;
//! - 0.1 if the house number asked for is in the street (half with another
//!   suffix), or if none was asked.

use std::collections::HashMap;
use std::fmt;

use crate::ban::{DocKind, Entry};
use crate::text::{self, Query};

const W_QUERY: f64 = 0.6;
const W_NAME: f64 = 0.2;
const W_IMPORTANCE: f64 = 0.1;
const W_NUMBER: f64 = 0.1;

/// Weight of a query word found nowhere in the BAN.
const UNKNOWN_WEIGHT: f64 = 2.0;
/// Match quality of a word one typo away, two typos away, and of a word
/// the query word begins (at most).
const ONE_TYPO: f32 = 0.8;
const TWO_TYPOS: f32 = 0.6;
const PREFIX: f32 = 0.9;
/// Most fuzzy and prefix variants of one query word, the most frequent kept.
const MAX_FUZZY: usize = 32;
const MAX_PREFIX: usize = 16;
/// Most entries a search starts from, the most important kept.
const MAX_SEED: usize = 50_000;
/// Below this many candidates, the remaining words only score.
const SMALL: usize = 128;
/// Rarest words tried as starting points.
const MAX_SEEDS: usize = 3;

/// Grid cell of the reverse index, in 1e-7 degrees (0.01°: 1.1 km north to
/// south, 0.7 km east to west at 50° N).
const CELL_E7: i32 = 100_000;
/// Reverse geocoding looks this far, in meters.
pub const MAX_REVERSE_M: f64 = 5_000.0;
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Strings stored back to back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Strings {
    /// Start of each string, then the end of the last.
    pub(crate) first: Vec<u32>,
    pub(crate) bytes: Vec<u8>,
}

impl Default for Strings {
    fn default() -> Self {
        Self {
            first: vec![0],
            bytes: Vec::new(),
        }
    }
}

impl Strings {
    pub(crate) fn len(&self) -> usize {
        self.first.len() - 1
    }

    fn push(&mut self, s: &str) -> u32 {
        self.bytes.extend_from_slice(s.as_bytes());
        self.first.push(self.bytes.len() as u32);
        (self.len() - 1) as u32
    }

    pub(crate) fn get(&self, i: u32) -> &str {
        let i = i as usize;
        let bytes = &self.bytes[self.first[i] as usize..self.first[i + 1] as usize];
        std::str::from_utf8(bytes).expect("strings are checked when built or loaded")
    }

    fn get_bytes(&self, i: u32) -> &[u8] {
        let i = i as usize;
        &self.bytes[self.first[i] as usize..self.first[i + 1] as usize]
    }

    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        check_offsets(&self.first, self.bytes.len(), what)?;
        for i in 0..self.len() {
            if std::str::from_utf8(self.get_bytes(i as u32)).is_err() {
                return Err(format!("{what} {i} is not UTF-8"));
            }
        }
        Ok(())
    }
}

/// Offsets that start at 0, never decrease and end at `total`.
pub(crate) fn check_offsets(first: &[u32], total: usize, what: &str) -> Result<(), String> {
    if first.first() != Some(&0)
        || first.last().map(|&l| l as usize) != Some(total)
        || first.windows(2).any(|w| w[0] > w[1])
    {
        return Err(format!("{what}: offsets out of order"));
    }
    Ok(())
}

/// House numbers in a grid of cells, for reverse geocoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grid {
    pub(crate) min_lon_e7: i32,
    pub(crate) min_lat_e7: i32,
    pub(crate) cols: u32,
    pub(crate) rows: u32,
    /// Start of each cell's points, row by row, then the end.
    pub(crate) first: Vec<u32>,
    /// Points: a house number below the number count, else the entry
    /// `point - number count` (a street or locality without numbers).
    pub(crate) points: Vec<u32>,
}

/// Result kind, as in the BAN API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A house number.
    Housenumber,
    /// A street, without a house number.
    Street,
    /// A locality.
    Locality,
    /// A municipality.
    Municipality,
}

impl Kind {
    /// The name of the kind in the BAN API (`housenumber`, `street`…).
    pub fn name(self) -> &'static str {
        match self {
            Self::Housenumber => "housenumber",
            Self::Street => "street",
            Self::Locality => "locality",
            Self::Municipality => "municipality",
        }
    }
}

/// A result: an entry, the house number found in it, and a score from 0 to
/// 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// The entry (street, locality or municipality).
    pub doc: u32,
    /// The house number found in the entry, if any.
    pub number: Option<u32>,
    /// Which of the entry's postcodes to show: the one in the query, if any.
    pub postcode: usize,
    /// How well the entry matches the query, from 0 to 1.
    pub score: f64,
}

/// A result spelled out, with the fields of the BAN API.
#[derive(Debug, Clone, PartialEq)]
pub struct Place<'a> {
    /// Kind of the result.
    pub kind: Kind,
    /// Full label: number, street, postcode and municipality.
    pub label: String,
    /// Name: the street with its number, the locality or the municipality.
    pub name: String,
    /// The house number with its suffix, as written (`12bis`).
    pub housenumber: Option<String>,
    /// The street of a house number.
    pub street: Option<&'a str>,
    /// The postcode shown: the one asked for, or the first.
    pub postcode: Option<String>,
    /// INSEE code of the municipality.
    pub citycode: &'a str,
    /// Name of the municipality.
    pub city: &'a str,
    /// Former municipality (`commune déléguée`), if any.
    pub oldcity: Option<&'a str>,
    /// Department number, department and region.
    pub context: &'a str,
    /// BAN interoperability key of the street or locality, INSEE code of a
    /// municipality.
    pub id: &'a str,
    /// Longitude, in degrees.
    pub lon: f64,
    /// Latitude, in degrees.
    pub lat: f64,
    /// Importance from the BAN, from 0 to 1.
    pub importance: f32,
    /// How well the result matches the query, from 0 to 1.
    pub score: f64,
}

#[derive(Debug)]
/// Why an index could not be built.
pub enum BuildError {
    /// More entries of some kind than the index can number.
    TooLarge(&'static str),
    /// An entry has a postcode that is not five digits.
    BadPostcode {
        /// The entry's id.
        id: String,
        /// The postcode.
        postcode: String,
    },
    /// The index is inconsistent (a damaged file).
    Invalid(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge(what) => write!(f, "too many {what} for the index"),
            Self::BadPostcode { id, postcode } => write!(f, "{id}: postcode {postcode:?}"),
            Self::Invalid(reason) => write!(f, "inconsistent index: {reason}"),
        }
    }
}

impl std::error::Error for BuildError {}

/// What an index holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Municipalities.
    pub municipalities: usize,
    /// Streets.
    pub streets: usize,
    /// Localities.
    pub localities: usize,
    /// House numbers.
    pub numbers: usize,
    /// Distinct words.
    pub words: usize,
}

/// The address index. Entries ("docs") are numbered in decreasing
/// importance, so that the start of a word's entry list holds its most
/// important entries.
#[derive(Debug, Clone, PartialEq)]
pub struct Geocoder {
    pub(crate) kinds: Vec<u8>,
    pub(crate) importance: Vec<f32>,
    pub(crate) lon_e7: Vec<i32>,
    pub(crate) lat_e7: Vec<i32>,
    pub(crate) names: Strings,
    pub(crate) ids: Strings,
    /// Municipality of each entry, in `place_*`.
    pub(crate) place: Vec<u32>,
    /// Former municipality of each entry, in `oldcities`, or `u32::MAX`.
    pub(crate) oldcity: Vec<u32>,
    pub(crate) postcode_first: Vec<u32>,
    pub(crate) postcodes: Vec<u32>,
    /// Words of each entry: its name's, then its municipalities', former
    /// municipality's, postcodes' and department's not already there.
    pub(crate) token_first: Vec<u32>,
    pub(crate) tokens: Vec<u32>,
    pub(crate) name_tokens: Vec<u8>,
    pub(crate) number_first: Vec<u32>,

    pub(crate) place_names: Strings,
    pub(crate) place_codes: Strings,
    pub(crate) place_context: Vec<u32>,
    pub(crate) contexts: Strings,
    pub(crate) oldcities: Strings,

    /// House numbers, street by street, by number then suffix.
    pub(crate) number_value: Vec<u32>,
    pub(crate) number_suffix: Vec<u16>,
    pub(crate) number_lon_e7: Vec<i32>,
    pub(crate) number_lat_e7: Vec<i32>,
    /// Suffixes as written in the BAN; the first is empty.
    pub(crate) suffixes: Strings,
    /// Their keys (see [`text::suffix_key`]); not stored.
    pub(crate) suffix_keys: Vec<String>,

    /// Words, sorted; a word's id is its rank.
    pub(crate) words: Strings,
    pub(crate) posting_first: Vec<u32>,
    pub(crate) postings: Vec<u32>,
    /// Deletion keys: the hash of each word of three letters or more and
    /// of the word missing each letter, sorted, with the word.
    pub(crate) delete_keys: Vec<u64>,
    pub(crate) delete_words: Vec<u32>,

    pub(crate) grid: Grid,
}

/// A query word with the index words it may be, and how well each matches.
struct Term {
    /// Sorted by word.
    variants: Vec<(u32, f32)>,
    weight: f64,
    /// Entries of all variants together.
    postings: usize,
}

impl Term {
    fn quality(&self, word: u32) -> f32 {
        match self.variants.binary_search_by_key(&word, |v| v.0) {
            Ok(i) => self.variants[i].1,
            Err(_) => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Scored {
    score: f64,
    number: Option<u32>,
    /// Every word matched exactly, and the house number too.
    complete: bool,
}

fn e7(degrees: f64) -> i32 {
    (degrees * 1e7).round() as i32
}

fn degrees(e7: i32) -> f64 {
    f64::from(e7) / 1e7
}

/// Distance in meters between two nearby points (equirectangular).
pub fn distance(lon1: f64, lat1: f64, lon2: f64, lat2: f64) -> f64 {
    distance_m(lon1, lat1, lon2, lat2)
}

fn distance_m(lon1: f64, lat1: f64, lon2: f64, lat2: f64) -> f64 {
    let mean = ((lat1 + lat2) / 2.0).to_radians();
    let dx = (lon2 - lon1).to_radians() * mean.cos();
    let dy = (lat2 - lat1).to_radians();
    EARTH_RADIUS_M * dx.hypot(dy)
}

fn postcode_value(id: &str, postcode: &str) -> Result<u32, BuildError> {
    if postcode.len() == 5 && text::is_number(postcode) {
        Ok(postcode.parse().expect("five digits"))
    } else {
        Err(BuildError::BadPostcode {
            id: id.to_owned(),
            postcode: postcode.to_owned(),
        })
    }
}

fn count(len: usize, what: &'static str) -> Result<u32, BuildError> {
    u32::try_from(len).map_err(|_| BuildError::TooLarge(what))
}

impl Geocoder {
    /// Builds the index of `entries`.
    pub fn build(mut entries: Vec<Entry>) -> Result<Self, BuildError> {
        entries.sort_by(|a, b| {
            b.importance
                .total_cmp(&a.importance)
                .then(a.kind.cmp(&b.kind))
                .then_with(|| a.id.cmp(&b.id))
        });
        count(entries.len(), "entries")?;
        let n = entries.len();
        let mut g = Self {
            kinds: Vec::with_capacity(n),
            importance: Vec::with_capacity(n),
            lon_e7: Vec::with_capacity(n),
            lat_e7: Vec::with_capacity(n),
            names: Strings::default(),
            ids: Strings::default(),
            place: Vec::with_capacity(n),
            oldcity: Vec::with_capacity(n),
            postcode_first: vec![0],
            postcodes: Vec::with_capacity(n),
            token_first: vec![0],
            tokens: Vec::new(),
            name_tokens: Vec::with_capacity(n),
            number_first: vec![0],
            place_names: Strings::default(),
            place_codes: Strings::default(),
            place_context: Vec::new(),
            contexts: Strings::default(),
            oldcities: Strings::default(),
            number_value: Vec::new(),
            number_suffix: Vec::new(),
            number_lon_e7: Vec::new(),
            number_lat_e7: Vec::new(),
            suffixes: Strings::default(),
            suffix_keys: Vec::new(),
            words: Strings::default(),
            posting_first: Vec::new(),
            postings: Vec::new(),
            delete_keys: Vec::new(),
            delete_words: Vec::new(),
            grid: Grid {
                min_lon_e7: 0,
                min_lat_e7: 0,
                cols: 0,
                rows: 0,
                first: vec![0],
                points: Vec::new(),
            },
        };
        let mut places: HashMap<(String, String), u32> = HashMap::new();
        let mut contexts: HashMap<String, u32> = HashMap::new();
        let mut oldcities: HashMap<String, u32> = HashMap::new();
        let mut suffixes: HashMap<String, u16> = HashMap::new();
        suffixes.insert(String::new(), 0);
        g.suffixes.push("");
        // Words get temporary ids in order of appearance, renumbered once
        // sorted.
        let mut vocabulary: HashMap<String, u32> = HashMap::new();
        let mut doc_words: Vec<u32> = Vec::new();
        let mut numbers: Vec<(u32, String, u16, i32, i32)> = Vec::new();
        for entry in entries {
            g.kinds.push(entry.kind as u8);
            g.importance.push(entry.importance);
            g.lon_e7.push(e7(entry.lon));
            g.lat_e7.push(e7(entry.lat));
            g.names.push(&entry.name);
            g.ids.push(&entry.id);
            let (code, city) = (&entry.citycode, &entry.city);
            let next = places.len() as u32;
            let place = *places
                .entry((code.clone(), city.clone()))
                .or_insert_with(|| {
                    let next_context = contexts.len() as u32;
                    let context = *contexts
                        .entry(entry.context.clone())
                        .or_insert(next_context);
                    if context == next_context {
                        g.contexts.push(&entry.context);
                    }
                    g.place_names.push(city);
                    g.place_codes.push(code);
                    g.place_context.push(context);
                    next
                });
            g.place.push(place);
            g.oldcity.push(match &entry.oldcity {
                None => u32::MAX,
                Some(old) => {
                    let next = oldcities.len() as u32;
                    let id = *oldcities.entry(old.clone()).or_insert(next);
                    if id == next {
                        g.oldcities.push(old);
                    }
                    id
                }
            });
            for p in &entry.postcodes {
                g.postcodes.push(postcode_value(&entry.id, p)?);
            }
            g.postcode_first
                .push(count(g.postcodes.len(), "postcodes")?);

            doc_words.clear();
            // The name's words, all of them (`Rue du Moulin du Pont` has
            // two `du`), then the town's and postcodes' once. A word may be
            // in both: a query naming the town twice (`Route de Castellar,
            // Castellar`) needs both. The department is left out: `Haut`
            // of `Haut-Rhin` made `Traubach-le-Bas` a `Traubach-le-Haut`.
            let mut id = |word: String| {
                let next = vocabulary.len() as u32;
                *vocabulary.entry(word).or_insert(next)
            };
            for w in text::words(&entry.name)
                .into_iter()
                .take(usize::from(u8::MAX))
            {
                doc_words.push(id(w));
            }
            let name_count = doc_words.len();
            g.name_tokens.push(name_count as u8);
            let others = std::iter::once(entry.city.as_str())
                .chain(entry.other_cities.iter().map(String::as_str))
                .chain(entry.oldcity.as_deref())
                .chain(entry.postcodes.iter().map(String::as_str));
            for text in others {
                for w in text::words(text) {
                    let w = id(w);
                    if !doc_words[name_count..].contains(&w) {
                        doc_words.push(w);
                    }
                }
            }
            g.tokens.extend_from_slice(&doc_words);
            g.token_first
                .push(count(g.tokens.len(), "words of entries")?);

            numbers.clear();
            for number in entry.numbers {
                let next = suffixes.len();
                let suffix = match suffixes.get(&number.suffix) {
                    Some(&s) => s,
                    None => {
                        let s =
                            u16::try_from(next).map_err(|_| BuildError::TooLarge("suffixes"))?;
                        g.suffixes.push(&number.suffix);
                        suffixes.insert(number.suffix.clone(), s);
                        s
                    }
                };
                numbers.push((
                    number.number,
                    text::suffix_key(&number.suffix),
                    suffix,
                    e7(number.lon),
                    e7(number.lat),
                ));
            }
            numbers.sort_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
            for (value, _, suffix, lon, lat) in numbers.drain(..) {
                g.number_value.push(value);
                g.number_suffix.push(suffix);
                g.number_lon_e7.push(lon);
                g.number_lat_e7.push(lat);
            }
            g.number_first
                .push(count(g.number_value.len(), "house numbers")?);
        }

        // Words in order, and the entries of each.
        let mut sorted: Vec<(String, u32)> = vocabulary.into_iter().collect();
        sorted.sort_unstable();
        let mut rank = vec![0u32; sorted.len()];
        for (r, (word, temporary)) in sorted.iter().enumerate() {
            rank[*temporary as usize] = r as u32;
            g.words.push(word);
        }
        for t in &mut g.tokens {
            *t = rank[*t as usize];
        }
        // A word in both the name and the town counts once for its entry.
        let unique = |tokens: &[u32]| {
            let mut u = tokens.to_vec();
            u.sort_unstable();
            u.dedup();
            u
        };
        let mut sizes = vec![0u32; sorted.len()];
        for doc in 0..n {
            for t in unique(&g.tokens[g.token_first[doc] as usize..g.token_first[doc + 1] as usize])
            {
                sizes[t as usize] += 1;
            }
        }
        g.posting_first = Vec::with_capacity(sizes.len() + 1);
        g.posting_first.push(0);
        let mut total = 0u32;
        for s in &sizes {
            total += s;
            g.posting_first.push(total);
        }
        let mut next: Vec<u32> = g.posting_first[..sizes.len()].to_vec();
        g.postings = vec![0; total as usize];
        for doc in 0..n {
            for t in unique(&g.tokens[g.token_first[doc] as usize..g.token_first[doc + 1] as usize])
            {
                g.postings[next[t as usize] as usize] = doc as u32;
                next[t as usize] += 1;
            }
        }

        // Deletion keys.
        let mut keys: Vec<(u64, u32)> = Vec::new();
        let mut word_keys: Vec<u64> = Vec::new();
        for w in 0..g.words.len() as u32 {
            let bytes = g.words.get_bytes(w);
            if bytes.len() < 3 || text::is_number(g.words.get(w)) {
                continue;
            }
            word_keys.clear();
            word_keys.push(text::key_hash(bytes));
            word_keys.extend((0..bytes.len()).map(|i| text::deletion_hash(bytes, i)));
            word_keys.sort_unstable();
            word_keys.dedup();
            keys.extend(word_keys.iter().map(|&k| (k, w)));
        }
        keys.sort_unstable();
        (g.delete_keys, g.delete_words) = keys.into_iter().unzip();

        g.suffix_keys = (0..g.suffixes.len() as u32)
            .map(|s| text::suffix_key(g.suffixes.get(s)))
            .collect();
        g.grid = g.build_grid()?;
        g.check().map_err(BuildError::Invalid)?;
        Ok(g)
    }

    /// Every house number, and every street or locality without one.
    fn build_grid(&self) -> Result<Grid, BuildError> {
        let numbers = self.number_value.len();
        let mut points: Vec<(i32, i32, u32)> = (0..numbers)
            .map(|i| (self.number_lon_e7[i], self.number_lat_e7[i], i as u32))
            .collect();
        for doc in 0..self.num_docs() {
            let kind = DocKind::from_u8(self.kinds[doc]);
            if kind != Some(DocKind::Municipality) && self.numbers_of(doc as u32).is_empty() {
                points.push((
                    self.lon_e7[doc],
                    self.lat_e7[doc],
                    count(numbers + doc, "points")?,
                ));
            }
        }
        if points.is_empty() {
            return Ok(Grid {
                min_lon_e7: 0,
                min_lat_e7: 0,
                cols: 0,
                rows: 0,
                first: vec![0],
                points: Vec::new(),
            });
        }
        let min_lon = points.iter().map(|p| p.0).min().expect("points");
        let min_lat = points.iter().map(|p| p.1).min().expect("points");
        let max_lon = points.iter().map(|p| p.0).max().expect("points");
        let max_lat = points.iter().map(|p| p.1).max().expect("points");
        let cols = ((i64::from(max_lon) - i64::from(min_lon)) / i64::from(CELL_E7) + 1) as u32;
        let rows = ((i64::from(max_lat) - i64::from(min_lat)) / i64::from(CELL_E7) + 1) as u32;
        let cells = u64::from(cols) * u64::from(rows);
        if cells > 50_000_000 {
            return Err(BuildError::TooLarge("grid cells (points spread too far)"));
        }
        let cell = |p: &(i32, i32, u32)| {
            let x = (i64::from(p.0) - i64::from(min_lon)) / i64::from(CELL_E7);
            let y = (i64::from(p.1) - i64::from(min_lat)) / i64::from(CELL_E7);
            (y * i64::from(cols) + x) as usize
        };
        let mut first = vec![0u32; cells as usize + 1];
        for p in &points {
            first[cell(p) + 1] += 1;
        }
        for i in 1..first.len() {
            first[i] += first[i - 1];
        }
        let mut next = first.clone();
        let mut ordered = vec![0u32; points.len()];
        for p in &points {
            let c = cell(p);
            ordered[next[c] as usize] = p.2;
            next[c] += 1;
        }
        Ok(Grid {
            min_lon_e7: min_lon,
            min_lat_e7: min_lat,
            cols,
            rows,
            first,
            points: ordered,
        })
    }

    /// Checks that every reference stays in range, so that no lookup can
    /// fail on an index that passed.
    pub(crate) fn check(&self) -> Result<(), String> {
        let n = self.kinds.len();
        for (len, what) in [
            (self.importance.len(), "importances"),
            (self.lon_e7.len(), "longitudes"),
            (self.lat_e7.len(), "latitudes"),
            (self.names.len(), "names"),
            (self.ids.len(), "ids"),
            (self.place.len(), "municipalities of entries"),
            (self.oldcity.len(), "former municipalities of entries"),
            (self.name_tokens.len(), "name word counts"),
            (self.postcode_first.len() - 1, "postcode lists"),
            (self.token_first.len() - 1, "word lists"),
            (self.number_first.len() - 1, "number lists"),
        ] {
            if len != n {
                return Err(format!("{len} {what} for {n} entries"));
            }
        }
        if self.kinds.iter().any(|&k| DocKind::from_u8(k).is_none()) {
            return Err("unknown entry kind".into());
        }
        if self.importance.iter().any(|i| !i.is_finite()) {
            return Err("importance not finite".into());
        }
        self.names.check("name")?;
        self.ids.check("id")?;
        self.place_names.check("municipality")?;
        self.place_codes.check("municipality code")?;
        self.contexts.check("context")?;
        self.oldcities.check("former municipality")?;
        self.suffixes.check("suffix")?;
        self.words.check("word")?;
        check_offsets(&self.postcode_first, self.postcodes.len(), "postcodes")?;
        check_offsets(&self.token_first, self.tokens.len(), "words of entries")?;
        check_offsets(&self.number_first, self.number_value.len(), "house numbers")?;
        check_offsets(&self.posting_first, self.postings.len(), "postings")?;
        let places = self.place_names.len();
        if self.place_codes.len() != places || self.place_context.len() != places {
            return Err("municipality tables differ in length".into());
        }
        if self.place.iter().any(|&p| p as usize >= places)
            || self
                .place_context
                .iter()
                .any(|&c| c as usize >= self.contexts.len())
            || self
                .oldcity
                .iter()
                .any(|&o| o != u32::MAX && o as usize >= self.oldcities.len())
        {
            return Err("municipality out of range".into());
        }
        if (0..n).any(|d| usize::from(self.name_tokens[d]) > self.doc_tokens(d as u32).len()) {
            return Err("more name words than words".into());
        }
        let words = self.words.len();
        if self.posting_first.len() != words + 1 {
            return Err("postings and words differ in length".into());
        }
        if self.tokens.iter().any(|&t| t as usize >= words)
            || self.delete_words.iter().any(|&w| w as usize >= words)
        {
            return Err("word out of range".into());
        }
        if (1..words).any(|w| self.words.get_bytes(w as u32 - 1) >= self.words.get_bytes(w as u32))
        {
            return Err("words out of order".into());
        }
        for w in 0..words {
            let list = self.postings_of(w as u32);
            if list.windows(2).any(|p| p[0] >= p[1])
                || list.last().is_some_and(|&d| d as usize >= n)
            {
                return Err(format!("entries of word {w} out of order"));
            }
        }
        if self.delete_keys.len() != self.delete_words.len()
            || self.delete_keys.windows(2).any(|k| k[0] > k[1])
        {
            return Err("deletion keys out of order".into());
        }
        let numbers = self.number_value.len();
        if self.number_suffix.len() != numbers
            || self.number_lon_e7.len() != numbers
            || self.number_lat_e7.len() != numbers
        {
            return Err("house number tables differ in length".into());
        }
        if self
            .number_suffix
            .iter()
            .any(|&s| usize::from(s) >= self.suffixes.len())
            || self.suffixes.len() == 0
            || !self.suffixes.get(0).is_empty()
        {
            return Err("suffix out of range".into());
        }
        if self.suffix_keys.len() != self.suffixes.len() {
            return Err("suffix keys missing".into());
        }
        for doc in 0..n as u32 {
            let range = self.number_range(doc);
            let ordered = range.clone().skip(1).all(|i| {
                (
                    self.number_value[i - 1],
                    &self.suffix_keys[usize::from(self.number_suffix[i - 1])],
                ) <= (
                    self.number_value[i],
                    &self.suffix_keys[usize::from(self.number_suffix[i])],
                )
            });
            if !ordered {
                return Err(format!("house numbers of entry {doc} out of order"));
            }
        }
        let grid = &self.grid;
        let cells = u64::from(grid.cols) * u64::from(grid.rows);
        if grid.first.len() as u64 != cells + 1 {
            return Err("grid size".into());
        }
        check_offsets(&grid.first, grid.points.len(), "grid")?;
        if grid.points.iter().any(|&p| p as usize >= numbers + n) {
            return Err("grid point out of range".into());
        }
        Ok(())
    }

    /// Number of entries: municipalities, streets and localities.
    pub fn num_docs(&self) -> usize {
        self.kinds.len()
    }

    /// What the index holds.
    pub fn stats(&self) -> Stats {
        let of = |k: DocKind| self.kinds.iter().filter(|&&x| x == k as u8).count();
        Stats {
            municipalities: of(DocKind::Municipality),
            streets: of(DocKind::Street),
            localities: of(DocKind::Locality),
            numbers: self.number_value.len(),
            words: self.words.len(),
        }
    }

    fn doc_tokens(&self, doc: u32) -> &[u32] {
        let d = doc as usize;
        &self.tokens[self.token_first[d] as usize..self.token_first[d + 1] as usize]
    }

    fn postings_of(&self, word: u32) -> &[u32] {
        let w = word as usize;
        &self.postings[self.posting_first[w] as usize..self.posting_first[w + 1] as usize]
    }

    fn doc_postcodes(&self, doc: u32) -> &[u32] {
        let d = doc as usize;
        &self.postcodes[self.postcode_first[d] as usize..self.postcode_first[d + 1] as usize]
    }

    fn number_range(&self, doc: u32) -> std::ops::Range<usize> {
        let d = doc as usize;
        self.number_first[d] as usize..self.number_first[d + 1] as usize
    }

    fn numbers_of(&self, doc: u32) -> &[u32] {
        &self.number_value[self.number_range(doc)]
    }

    fn idf(&self, word: u32) -> f64 {
        let df = self.postings_of(word).len().max(1) as f64;
        (1.0 + self.num_docs() as f64 / df).ln()
    }

    fn word_id(&self, word: &str) -> Option<u32> {
        let (mut lo, mut hi) = (0, self.words.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.words.get_bytes(mid as u32).cmp(word.as_bytes()) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid as u32),
            }
        }
        None
    }

    /// Words within one typo of `word` (two if it has eight letters or
    /// more), the most frequent first.
    fn fuzzy_variants(&self, word: &str, out: &mut Vec<(u32, f32)>) {
        let bytes = word.as_bytes();
        let max = match bytes.len() {
            0..=3 => return,
            4..=7 => 1,
            _ => 2,
        };
        let mut keys = vec![text::key_hash(bytes)];
        let mut shorter = Vec::with_capacity(bytes.len());
        for i in 0..bytes.len() {
            keys.push(text::deletion_hash(bytes, i));
            if max == 2 {
                shorter.clear();
                shorter.extend_from_slice(&bytes[..i]);
                shorter.extend_from_slice(&bytes[i + 1..]);
                keys.extend((i..shorter.len()).map(|j| text::deletion_hash(&shorter, j)));
            }
        }
        keys.sort_unstable();
        keys.dedup();
        let mut found: Vec<(u32, f32)> = Vec::new();
        for key in keys {
            let start = self.delete_keys.partition_point(|&k| k < key);
            let end = start + self.delete_keys[start..].partition_point(|&k| k == key);
            for &w in &self.delete_words[start..end] {
                if let Some(d) = text::edit_distance(bytes, self.words.get_bytes(w), max)
                    && d > 0
                {
                    found.push((w, if d == 1 { ONE_TYPO } else { TWO_TYPOS }));
                }
            }
        }
        found.sort_unstable_by_key(|v| v.0);
        found.dedup_by_key(|v| v.0);
        found.sort_by(|a, b| {
            b.1.total_cmp(&a.1).then_with(|| {
                self.postings_of(b.0)
                    .len()
                    .cmp(&self.postings_of(a.0).len())
            })
        });
        found.truncate(MAX_FUZZY);
        out.extend(found);
    }

    /// Words that `word` begins, the most frequent first.
    fn prefix_variants(&self, word: &str, out: &mut Vec<(u32, f32)>) {
        let bytes = word.as_bytes();
        let n = self.words.len() as u32;
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.words.get_bytes(mid) < bytes {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut found: Vec<(u32, usize)> = (lo..n)
            .take_while(|&w| self.words.get_bytes(w).starts_with(bytes))
            .filter(|&w| self.words.get_bytes(w).len() > bytes.len())
            .map(|w| (w, self.postings_of(w).len()))
            .collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        found.truncate(MAX_PREFIX);
        out.extend(found.into_iter().map(|(w, _)| {
            let share = bytes.len() as f32 / self.words.get_bytes(w).len() as f32;
            (w, PREFIX * (0.6 + 0.4 * share))
        }));
    }

    fn terms(&self, words: &[String], fuzzy: bool, autocomplete: bool) -> Vec<Term> {
        words
            .iter()
            .enumerate()
            .map(|(i, word)| {
                let exact = self.word_id(word);
                let mut variants: Vec<(u32, f32)> = exact.map(|w| (w, 1.0)).into_iter().collect();
                if !text::is_number(word) {
                    if fuzzy {
                        self.fuzzy_variants(word, &mut variants);
                    }
                    if autocomplete && i + 1 == words.len() && word.len() >= 3 {
                        self.prefix_variants(word, &mut variants);
                    }
                }
                variants.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
                variants.dedup_by_key(|v| v.0);
                let df = |w: u32| self.postings_of(w).len();
                let weight = match exact {
                    Some(w) => self.idf(w),
                    None => variants
                        .iter()
                        .max_by_key(|v| df(v.0))
                        .map_or(UNKNOWN_WEIGHT, |v| self.idf(v.0)),
                };
                let postings = variants.iter().map(|v| df(v.0)).sum();
                Term {
                    variants,
                    weight,
                    postings,
                }
            })
            .collect()
    }

    /// The entries of a term, the most important first, at most
    /// [`MAX_SEED`].
    fn seed_docs(&self, term: &Term) -> Vec<u32> {
        let mut docs: Vec<u32> = Vec::new();
        for &(w, _) in &term.variants {
            let list = self.postings_of(w);
            docs.extend_from_slice(&list[..list.len().min(MAX_SEED)]);
        }
        docs.sort_unstable();
        docs.dedup();
        docs.truncate(MAX_SEED);
        docs
    }

    fn has(&self, doc: u32, term: &Term) -> bool {
        self.doc_tokens(doc).iter().any(|&w| term.quality(w) > 0.0)
    }

    /// The house number `number` with suffix key `suffix` in a street: 1
    /// and its index if found; 0.9 for the same suffix abbreviated (`12 b`
    /// for `12bis`); 0.5 and the same number's first if only the suffix
    /// differs; else 0.
    fn find_number(&self, doc: u32, number: u32, suffix: &str) -> (f64, Option<u32>) {
        let range = self.number_range(doc);
        let values = &self.number_value[range.clone()];
        let start = values.partition_point(|&v| v < number);
        let end = start + values[start..].partition_point(|&v| v == number);
        if start == end {
            return (0.0, None);
        }
        let full = |s: &str| {
            match s {
                "b" => "bis",
                "t" => "ter",
                "q" | "qua" | "quat" => "quater",
                s => s,
            }
            .to_owned()
        };
        let mut best = (0.5, Some((range.start + start) as u32));
        for i in start..end {
            let k = range.start + i;
            let key = &self.suffix_keys[usize::from(self.number_suffix[k])];
            if key == suffix {
                return (1.0, Some(k as u32));
            }
            if best.0 < 0.9 && full(key) == full(suffix) {
                best = (0.9, Some(k as u32));
            }
        }
        best
    }

    /// Scores an entry; `by_weight` lists the terms, heaviest first.
    fn score(&self, doc: u32, terms: &[Term], by_weight: &[usize], query: &Query) -> Scored {
        let tokens = self.doc_tokens(doc);
        let name = &tokens[..usize::from(self.name_tokens[doc as usize])];
        // Each query word takes its own word of the entry, the heaviest
        // first; words past the 128th may serve twice.
        let mut used = 0u128;
        let (mut found, mut total) = (0.0, 0.0);
        let mut complete = true;
        for &t in by_weight {
            let term = &terms[t];
            let mut best = (0.0f32, None);
            for (j, &w) in tokens.iter().enumerate() {
                if j < 128 && used & (1 << j) != 0 {
                    continue;
                }
                let q = term.quality(w);
                if q > best.0 {
                    best = (q, Some(j));
                }
            }
            if let Some(j) = best.1
                && j < 128
            {
                used |= 1 << j;
            }
            found += term.weight * f64::from(best.0);
            total += term.weight;
            complete &= best.0 == 1.0;
        }
        let query_share = if total > 0.0 { found / total } else { 0.0 };
        let (mut found, mut total) = (0.0, 0.0);
        for &w in name {
            let idf = self.idf(w);
            let q = terms.iter().map(|t| t.quality(w)).fold(0.0f32, f32::max);
            found += idf * f64::from(q);
            total += idf;
        }
        let mut name_share = if total > 0.0 { found / total } else { 0.0 };
        // Neighbors in the name that are neighbors in the query: `route de
        // Nice, Colomars` is not `route de Colomars, Nice`.
        if name.len() >= 2 {
            let follows = |a: u32, b: u32| {
                terms
                    .windows(2)
                    .any(|p| p[0].quality(a) > 0.0 && p[1].quality(b) > 0.0)
            };
            let pairs = name.windows(2).filter(|p| follows(p[0], p[1])).count();
            name_share = 0.5 * name_share + 0.5 * pairs as f64 / (name.len() - 1) as f64;
        }
        let (number_score, number) = match &query.number {
            None => (1.0, None),
            Some((n, suffix)) => self.find_number(doc, *n, suffix),
        };
        complete &= number_score == 1.0;
        Scored {
            score: W_QUERY * query_share
                + W_NAME * name_share
                + W_IMPORTANCE * f64::from(self.importance[doc as usize]).clamp(0.0, 1.0)
                + W_NUMBER * number_score,
            number,
            complete,
        }
    }

    /// Scores the candidates of up to [`MAX_SEEDS`] starting words.
    fn collect(&self, terms: &[Term], query: &Query, best: &mut HashMap<u32, Scored>) {
        let mut order: Vec<usize> = (0..terms.len())
            .filter(|&t| !terms[t].variants.is_empty())
            .collect();
        order.sort_by_key(|&t| (terms[t].postings, t));
        let mut by_weight: Vec<usize> = (0..terms.len()).collect();
        by_weight.sort_by(|&a, &b| terms[b].weight.total_cmp(&terms[a].weight).then(a.cmp(&b)));
        for &seed in order.iter().take(MAX_SEEDS) {
            let mut docs = self.seed_docs(&terms[seed]);
            for &t in &order {
                if docs.len() <= SMALL {
                    break;
                }
                if t == seed {
                    continue;
                }
                let kept: Vec<u32> = docs
                    .iter()
                    .copied()
                    .filter(|&d| self.has(d, &terms[t]))
                    .collect();
                if !kept.is_empty() {
                    docs = kept;
                }
            }
            for doc in docs {
                let s = self.score(doc, terms, &by_weight, query);
                best.entry(doc)
                    .and_modify(|b| {
                        if s.score > b.score {
                            *b = s;
                        }
                    })
                    .or_insert(s);
            }
            if best.values().any(|s| s.complete) {
                return;
            }
        }
    }

    /// Geocodes a free-text address: the `limit` best entries, best first.
    /// With `autocomplete`, the last word may be the start of a word.
    pub fn search(&self, text: &str, limit: usize, autocomplete: bool) -> Vec<Found> {
        let readings = Query::readings(text);
        if readings[0].words.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut best: HashMap<u32, Scored> = HashMap::new();
        for fuzzy in [false, true] {
            for query in &readings {
                let terms = self.terms(&query.words, fuzzy, autocomplete);
                self.collect(&terms, query, &mut best);
            }
            if best.values().any(|s| s.complete) {
                break;
            }
        }
        let mut results: Vec<(u32, Scored)> = best.into_iter().collect();
        results.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then(a.0.cmp(&b.0)));
        results.truncate(limit);
        let asked: Vec<u32> = readings
            .iter()
            .flat_map(|q| &q.words)
            .filter(|w| w.len() == 5 && text::is_number(w))
            .map(|w| w.parse().expect("five digits"))
            .collect();
        results
            .into_iter()
            .map(|(doc, s)| Found {
                doc,
                number: s.number,
                postcode: self
                    .doc_postcodes(doc)
                    .iter()
                    .position(|p| asked.contains(p))
                    .unwrap_or(0),
                score: s.score,
            })
            .collect()
    }

    /// The street that holds house number `number` (an index below the
    /// house number count).
    pub fn street_of_number(&self, number: u32) -> u32 {
        self.street_of(number)
    }

    fn street_of(&self, number: u32) -> u32 {
        (self.number_first.partition_point(|&f| f <= number) - 1) as u32
    }

    fn point(&self, p: u32) -> (Found, f64, f64) {
        let numbers = self.number_value.len() as u32;
        if p < numbers {
            let i = p as usize;
            let found = Found {
                doc: self.street_of(p),
                number: Some(p),
                postcode: 0,
                score: 0.0,
            };
            (
                found,
                degrees(self.number_lon_e7[i]),
                degrees(self.number_lat_e7[i]),
            )
        } else {
            let doc = p - numbers;
            let found = Found {
                doc,
                number: None,
                postcode: 0,
                score: 0.0,
            };
            let d = doc as usize;
            (found, degrees(self.lon_e7[d]), degrees(self.lat_e7[d]))
        }
    }

    /// The `limit` house numbers (or streets and localities without
    /// numbers) nearest to a position, within [`MAX_REVERSE_M`], nearest
    /// first, with their distance in meters. The score falls from 1 at the
    /// position to 0 at [`MAX_REVERSE_M`].
    pub fn reverse(&self, lon: f64, lat: f64, limit: usize) -> Vec<(Found, f64)> {
        let grid = &self.grid;
        if limit == 0 || grid.points.is_empty() || !lon.is_finite() || !lat.is_finite() {
            return Vec::new();
        }
        // Smallest side of a cell, in meters: the east-west side at the
        // grid's latitude farthest from the equator.
        let top = degrees(grid.min_lat_e7) + f64::from(grid.rows) * degrees(CELL_E7);
        let far = degrees(grid.min_lat_e7).abs().max(top.abs()).min(89.0);
        let cell_m = degrees(CELL_E7).to_radians() * EARTH_RADIUS_M;
        let side_m = cell_m * far.to_radians().cos();
        let rings = (MAX_REVERSE_M / side_m).ceil() as i64 + 1;
        let cx = ((lon * 1e7).floor() as i64 - i64::from(grid.min_lon_e7))
            .div_euclid(i64::from(CELL_E7));
        let cy = ((lat * 1e7).floor() as i64 - i64::from(grid.min_lat_e7))
            .div_euclid(i64::from(CELL_E7));
        let mut best: Vec<(f64, u32)> = Vec::with_capacity(limit + 1);
        let visit = |x: i64, y: i64, best: &mut Vec<(f64, u32)>| {
            if x < 0 || y < 0 || x >= i64::from(grid.cols) || y >= i64::from(grid.rows) {
                return;
            }
            let c = (y * i64::from(grid.cols) + x) as usize;
            for &p in &grid.points[grid.first[c] as usize..grid.first[c + 1] as usize] {
                let (_, plon, plat) = self.point(p);
                let d = distance_m(lon, lat, plon, plat);
                if d > MAX_REVERSE_M || (best.len() == limit && d >= best[limit - 1].0) {
                    continue;
                }
                let at = best.partition_point(|b| (b.0, b.1) < (d, p));
                best.insert(at, (d, p));
                best.truncate(limit);
            }
        };
        for r in 0..=rings {
            if r == 0 {
                visit(cx, cy, &mut best);
            } else {
                for x in cx - r..=cx + r {
                    visit(x, cy - r, &mut best);
                    visit(x, cy + r, &mut best);
                }
                for y in cy - r + 1..cy + r {
                    visit(cx - r, y, &mut best);
                    visit(cx + r, y, &mut best);
                }
            }
            if best.len() == limit && best[limit - 1].0 <= r as f64 * side_m {
                break;
            }
        }
        best.into_iter()
            .map(|(d, p)| {
                let (mut found, _, _) = self.point(p);
                found.score = (1.0 - d / MAX_REVERSE_M).max(0.0);
                (found, d)
            })
            .collect()
    }

    /// The fields of a result.
    pub fn place(&self, found: &Found) -> Place<'_> {
        let d = found.doc as usize;
        let kind = match (found.number, DocKind::from_u8(self.kinds[d])) {
            (Some(_), _) => Kind::Housenumber,
            (None, Some(DocKind::Street)) => Kind::Street,
            (None, Some(DocKind::Locality)) => Kind::Locality,
            (None, _) => Kind::Municipality,
        };
        let name = self.names.get(found.doc);
        let place = self.place[d];
        let city = self.place_names.get(place);
        let postcode = self
            .doc_postcodes(found.doc)
            .get(found.postcode)
            .or(self.doc_postcodes(found.doc).first())
            .map(|p| format!("{p:05}"));
        let housenumber = found.number.map(|i| {
            let i = i as usize;
            format!(
                "{}{}",
                self.number_value[i],
                self.suffixes.get(u32::from(self.number_suffix[i]))
            )
        });
        let (lon, lat) = match found.number {
            Some(i) => (
                self.number_lon_e7[i as usize],
                self.number_lat_e7[i as usize],
            ),
            None => (self.lon_e7[d], self.lat_e7[d]),
        };
        let full_name = match &housenumber {
            Some(h) => format!("{h} {name}"),
            None => name.to_owned(),
        };
        let label = match (kind, &postcode) {
            (Kind::Municipality, _) => full_name.clone(),
            (_, Some(p)) => format!("{full_name} {p} {city}"),
            (_, None) => format!("{full_name} {city}"),
        };
        Place {
            kind,
            label,
            name: full_name,
            housenumber,
            street: matches!(kind, Kind::Housenumber | Kind::Street).then_some(name),
            postcode,
            citycode: self.place_codes.get(place),
            city,
            oldcity: (self.oldcity[d] != u32::MAX).then(|| self.oldcities.get(self.oldcity[d])),
            context: self.contexts.get(self.place_context[place as usize]),
            id: self.ids.get(found.doc),
            lon: degrees(lon),
            lat: degrees(lat),
            importance: self.importance[d],
            score: found.score,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ban::Number;

    pub(crate) fn entry(
        kind: DocKind,
        (id, name): (&str, &str),
        postcode: &str,
        city: (&str, &str),
        importance: f32,
        at: (f64, f64),
        numbers: &[(&str, f64, f64)],
    ) -> Entry {
        Entry {
            kind,
            id: id.to_owned(),
            name: name.to_owned(),
            postcodes: vec![postcode.to_owned()],
            citycode: city.0.to_owned(),
            city: city.1.to_owned(),
            other_cities: Vec::new(),
            oldcity: None,
            context: "06, Alpes-Maritimes, Provence-Alpes-Côte d'Azur".to_owned(),
            importance,
            lon: at.0,
            lat: at.1,
            numbers: numbers
                .iter()
                .map(|&(key, lon, lat)| {
                    let digits = key.bytes().take_while(u8::is_ascii_digit).count();
                    Number {
                        number: key[..digits].parse().unwrap(),
                        suffix: key[digits..].to_owned(),
                        lon,
                        lat,
                    }
                })
                .collect(),
        }
    }

    const NICE: (&str, &str) = ("06088", "Nice");
    const CANNES: (&str, &str) = ("06029", "Cannes");
    const ANTIBES: (&str, &str) = ("06004", "Antibes");

    pub(crate) fn sample() -> Geocoder {
        use DocKind::*;
        let mut nice = entry(
            Municipality,
            ("06088", "Nice"),
            "06000",
            NICE,
            0.9,
            (7.26, 43.70),
            &[],
        );
        nice.postcodes = vec![
            "06000".into(),
            "06100".into(),
            "06200".into(),
            "06300".into(),
        ];
        let mut old = entry(
            Locality,
            ("06004_x1", "La Brague"),
            "06600",
            ANTIBES,
            0.3,
            (7.12, 43.62),
            &[],
        );
        old.oldcity = Some("Biot".into());
        old.other_cities.push("Biot".into());
        Geocoder::build(vec![
            nice,
            entry(
                Municipality,
                ("06029", "Cannes"),
                "06400",
                CANNES,
                0.7,
                (7.01, 43.55),
                &[],
            ),
            entry(
                Street,
                ("06088_2290", "Avenue Jean Médecin"),
                "06000",
                NICE,
                0.5,
                (7.2680, 43.7030),
                &[
                    ("1", 7.2690, 43.7010),
                    ("12", 7.2681, 43.7031),
                    ("12bis", 7.2682, 43.7032),
                    ("14", 7.2683, 43.7034),
                ],
            ),
            entry(
                Street,
                ("06029_0100", "Avenue Jean Médecin"),
                "06400",
                CANNES,
                0.3,
                (7.0100, 43.5500),
                &[("12", 7.0101, 43.5501)],
            ),
            entry(
                Street,
                ("06088_0001", "Rue de Paris"),
                "06000",
                NICE,
                0.4,
                (7.2650, 43.7050),
                &[("3", 7.2651, 43.7051)],
            ),
            entry(
                Street,
                ("06088_0002", "Rue de Paris Prolongée"),
                "06000",
                NICE,
                0.4,
                (7.2660, 43.7060),
                &[("3", 7.2661, 43.7061)],
            ),
            entry(
                Street,
                ("06088_0003", "Boulevard Saint-Roch"),
                "06300",
                NICE,
                0.4,
                (7.2800, 43.7100),
                &[("5", 7.2801, 43.7101)],
            ),
            entry(
                Street,
                ("06029_0200", "Rue de Nice"),
                "06400",
                CANNES,
                0.3,
                (7.02, 43.552),
                &[],
            ),
            entry(
                Street,
                ("06046_0001", "Route de Nice"),
                "06670",
                ("06046", "Colomars"),
                0.2,
                (7.22, 43.76),
                &[("22", 7.221, 43.761)],
            ),
            entry(
                Street,
                ("06088_0004", "Route de Colomars"),
                "06200",
                NICE,
                0.45,
                (7.21, 43.72),
                &[("22", 7.211, 43.721)],
            ),
            entry(
                Street,
                ("06038_0001", "Route de Castellar"),
                "06500",
                ("06038", "Castellar"),
                0.2,
                (7.48, 43.80),
                &[],
            ),
            entry(
                Street,
                ("06083_0001", "Route de Castellar"),
                "06500",
                ("06083", "Menton"),
                0.5,
                (7.50, 43.78),
                &[],
            ),
            entry(
                Street,
                ("06083_0002", "Chemin des Peyroues"),
                "06500",
                ("06083", "Menton"),
                0.3,
                (7.49, 43.77),
                &[("164216", 7.491, 43.771)],
            ),
            entry(
                Street,
                ("06088_0006", "Rue du Moulin du Pont"),
                "06000",
                NICE,
                0.2,
                (7.23, 43.71),
                &[("2", 7.231, 43.711)],
            ),
            entry(
                Street,
                ("06088_0007", "Moulin du Pont"),
                "06000",
                NICE,
                0.4,
                (7.24, 43.72),
                &[("2", 7.241, 43.721)],
            ),
            entry(
                Street,
                ("06088_0008", "A Loghja"),
                "06000",
                NICE,
                0.2,
                (7.25, 43.73),
                &[("15", 7.251, 43.731)],
            ),
            entry(
                Street,
                ("06088_0005", "Rue de France"),
                "06000",
                NICE,
                0.3,
                (7.25, 43.70),
                &[],
            ),
            old,
        ])
        .unwrap()
    }

    fn top(g: &Geocoder, q: &str) -> (String, Kind) {
        let found = g.search(q, 5, false);
        let p = g.place(found.first().unwrap_or_else(|| panic!("nothing for {q:?}")));
        (p.label, p.kind)
    }

    #[test]
    fn finds_house_numbers_streets_and_municipalities() {
        let g = sample();
        let label = |q: &str| top(&g, q).0;
        assert_eq!(
            label("12 avenue Jean Médecin 06000 Nice"),
            "12 Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(
            label("12 bis av jean medecin nice"),
            "12bis Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(
            label("12 avenue Jean Médecin Cannes"),
            "12 Avenue Jean Médecin 06400 Cannes"
        );
        assert_eq!(
            label("12 avenue jean medecin 06400"),
            "12 Avenue Jean Médecin 06400 Cannes"
        );
        // Without a town, the more important street.
        assert_eq!(
            label("avenue jean medecin"),
            "Avenue Jean Médecin 06000 Nice"
        );
        // A number the street lacks: the street.
        assert_eq!(
            top(&g, "99 avenue jean medecin nice"),
            ("Avenue Jean Médecin 06000 Nice".into(), Kind::Street)
        );
        // A suffix the street lacks: the same number.
        assert_eq!(
            label("14 ter avenue jean medecin nice"),
            "14 Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(top(&g, "Nice"), ("Nice".into(), Kind::Municipality));
        assert_eq!(label("rue de paris nice"), "Rue de Paris 06000 Nice");
        assert_eq!(label("rue de nice"), "Rue de Nice 06400 Cannes");
        assert_eq!(
            label("5 bd st roch nice"),
            "5 Boulevard Saint-Roch 06300 Nice"
        );
        // Word order, the town named twice, metric numbers, France.
        assert_eq!(
            label("22 route de nice colomars"),
            "22 Route de Nice 06670 Colomars"
        );
        assert_eq!(
            label("22 route de colomars nice"),
            "22 Route de Colomars 06200 Nice"
        );
        assert_eq!(
            label("route de castellar 06500 castellar"),
            "Route de Castellar 06500 Castellar"
        );
        assert_eq!(
            label("route de castellar menton"),
            "Route de Castellar 06500 Menton"
        );
        assert_eq!(
            label("164216 chemin des peyroues menton"),
            "164216 Chemin des Peyroues 06500 Menton"
        );
        assert_eq!(
            label("rue de france 06000 nice"),
            "Rue de France 06000 Nice"
        );
        assert_eq!(label("06000 nice"), "Nice");
        assert_eq!(
            label("2 rue du moulin du pont nice"),
            "2 Rue du Moulin du Pont 06000 Nice"
        );
        assert_eq!(
            label("2 moulin du pont nice"),
            "2 Moulin du Pont 06000 Nice"
        );
        assert_eq!(label("15 A Loghja Nice"), "15 A Loghja 06000 Nice");
        assert_eq!(
            label("12 b avenue jean medecin nice"),
            "12bis Avenue Jean Médecin 06000 Nice"
        );
        // A former municipality is searched too.
        assert_eq!(label("la brague biot"), "La Brague 06600 Antibes");
        assert!(g.search("quelque chose d'introuvable", 5, false).is_empty());
        assert!(g.search("", 5, false).is_empty());
    }

    #[test]
    fn tolerates_typos() {
        let g = sample();
        let label = |q: &str| top(&g, q).0;
        assert_eq!(
            label("12 avenue jean medcin nice"),
            "12 Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(
            label("12 avenue jaen medecin nice"),
            "12 Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(
            label("12 avneue jean medecin nicee"),
            "12 Avenue Jean Médecin 06000 Nice"
        );
        assert_eq!(
            label("5 boulevrad saint roch nice"),
            "5 Boulevard Saint-Roch 06300 Nice"
        );
        // Two typos in a long word.
        assert_eq!(
            label("5 bouelvrad saint roch nice"),
            "5 Boulevard Saint-Roch 06300 Nice"
        );
        // Postcodes are exact: a near one does not count.
        let found = g.search("rue de paris 06001", 1, false);
        assert!(found[0].score < 0.9);
    }

    #[test]
    fn completes_the_last_word_on_request() {
        let g = sample();
        assert!(
            g.search("avenue jean med", 5, false)
                .iter()
                .all(|f| f.score < 0.75)
        );
        let found = g.search("avenue jean med", 5, true);
        assert_eq!(g.place(&found[0]).label, "Avenue Jean Médecin 06000 Nice");
    }

    #[test]
    fn shows_the_postcode_asked_for() {
        let g = sample();
        let found = g.search("nice 06300", 1, false);
        let p = g.place(&found[0]);
        assert_eq!(
            (p.kind, p.postcode.as_deref()),
            (Kind::Municipality, Some("06300"))
        );
        let found = g.search("nice", 1, false);
        assert_eq!(g.place(&found[0]).postcode.as_deref(), Some("06000"));
    }

    #[test]
    fn places_carry_the_ban_fields() {
        let g = sample();
        let found = g.search("12bis avenue jean medecin nice", 1, false);
        let p = g.place(&found[0]);
        assert_eq!(p.kind, Kind::Housenumber);
        assert_eq!(p.name, "12bis Avenue Jean Médecin");
        assert_eq!(p.housenumber.as_deref(), Some("12bis"));
        assert_eq!(p.street, Some("Avenue Jean Médecin"));
        assert_eq!((p.citycode, p.city, p.id), ("06088", "Nice", "06088_2290"));
        assert_eq!(p.context, "06, Alpes-Maritimes, Provence-Alpes-Côte d'Azur");
        assert_eq!((p.lon, p.lat), (7.2682, 43.7032));
        assert!(p.score > 0.9 && p.score <= 1.0, "{}", p.score);
        let found = g.search("la brague", 1, false);
        assert_eq!(g.place(&found[0]).oldcity, Some("Biot"));
    }

    /// Reverse geocoding agrees with a scan of every point.
    #[test]
    fn reverse_finds_the_nearest_points() {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut entries = Vec::new();
        for s in 0..60 {
            let (lon, lat) = (6.9 + 0.5 * next(), 43.5 + 0.3 * next());
            let numbers: Vec<(String, f64, f64)> = (0..(s % 5) * 7)
                .map(|k| {
                    (
                        format!("{}", k + 1),
                        lon + 0.01 * (next() - 0.5),
                        lat + 0.01 * (next() - 0.5),
                    )
                })
                .collect();
            let numbers: Vec<(&str, f64, f64)> = numbers
                .iter()
                .map(|(k, a, b)| (k.as_str(), *a, *b))
                .collect();
            entries.push(entry(
                DocKind::Street,
                (&format!("06088_{s:04}"), &format!("Rue {s}")),
                "06000",
                NICE,
                0.3,
                (lon, lat),
                &numbers,
            ));
        }
        let g = Geocoder::build(entries).unwrap();
        let all: Vec<u32> = (0..(g.number_value.len() + g.num_docs()) as u32)
            .filter(|&p| {
                p < g.number_value.len() as u32
                    || g.numbers_of(p - g.number_value.len() as u32).is_empty()
            })
            .collect();
        assert_eq!(all.len(), g.grid.points.len());
        for _ in 0..300 {
            let (lon, lat) = (6.85 + 0.6 * next(), 43.45 + 0.4 * next());
            let mut expected: Vec<f64> = all
                .iter()
                .map(|&p| {
                    let (_, plon, plat) = g.point(p);
                    distance_m(lon, lat, plon, plat)
                })
                .filter(|&d| d <= MAX_REVERSE_M)
                .collect();
            expected.sort_by(f64::total_cmp);
            expected.truncate(3);
            let got: Vec<f64> = g.reverse(lon, lat, 3).iter().map(|r| r.1).collect();
            assert_eq!(got, expected, "at {lon} {lat}");
        }
        assert!(g.reverse(2.35, 48.85, 1).is_empty());
        assert!(g.reverse(f64::NAN, 48.85, 1).is_empty());
    }

    #[test]
    fn reverse_names_the_house_number() {
        let g = sample();
        let r = g.reverse(7.26812, 43.70311, 1);
        let p = g.place(&r[0].0);
        assert_eq!(
            (p.kind, p.label.as_str()),
            (Kind::Housenumber, "12 Avenue Jean Médecin 06000 Nice")
        );
        assert!(r[0].1 < 5.0);
        // A street without numbers is a point of its own.
        let r = g.reverse(7.02, 43.552, 1);
        assert_eq!(g.place(&r[0].0).label, "Rue de Nice 06400 Cannes");
    }
}
