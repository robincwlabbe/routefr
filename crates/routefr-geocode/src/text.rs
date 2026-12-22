//! Text shared by the index and the queries: words without accents or case,
//! abbreviations spelled out, house numbers read off the start of a query,
//! and the edit distance that tolerates typos.

/// Abbreviations of addresses, replaced by the full word in the index and
/// in queries alike. Words that are also names are left out: `lot` (the
/// department), `mal`, `gal`.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("av", "avenue"),
    ("ave", "avenue"),
    ("bd", "boulevard"),
    ("bld", "boulevard"),
    ("blvd", "boulevard"),
    ("boul", "boulevard"),
    ("carr", "carrefour"),
    ("cdt", "commandant"),
    ("ch", "chemin"),
    ("chem", "chemin"),
    ("crs", "cours"),
    ("dr", "docteur"),
    ("esp", "esplanade"),
    ("fbg", "faubourg"),
    ("fg", "faubourg"),
    ("gen", "general"),
    ("imp", "impasse"),
    ("mte", "montee"),
    ("pdt", "president"),
    ("pl", "place"),
    ("prom", "promenade"),
    ("r", "rue"),
    ("res", "residence"),
    ("rte", "route"),
    ("sq", "square"),
    ("st", "saint"),
    ("ste", "sainte"),
];

/// Words that may come before `France` in a name (`Avenue de France`,
/// `Île-de-France`): there, `France` is kept.
const BEFORE_FRANCE: &[&str] = &["d", "de", "des", "du", "en", "l", "la", "le"];

/// Endings of ordinals, which are not house number suffixes.
const ORDINALS: &[&str] = &["em", "eme", "er", "ere", "nd", "nde"];

/// Words that follow a house number: these and single letters (`12 bis`,
/// `3 b`), but `r`: `12 r de la Paix` is a street. Attached to the number,
/// any letters do (`2120qua`) but the ends of ordinals (`1er`).
const SUFFIXES: &[&str] = &["bis", "qua", "quater", "quinquies", "ter"];

/// Lower case without accents, for one character.
fn fold(c: char, out: &mut String) {
    let plain = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ğ' => 'g',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' => 's',
        'ť' | 'ţ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        'æ' => return out.push_str("ae"),
        'œ' => return out.push_str("oe"),
        'ß' => return out.push_str("ss"),
        c => c,
    };
    out.push(plain);
}

/// The words of `text` as written: lower case, without accents, split at
/// anything that is not a letter or a digit (`d'Azur` gives `d`, `azur`).
pub fn raw_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            fold(c, &mut word);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// A word with its abbreviation spelled out.
pub fn expand(word: String) -> String {
    match ABBREVIATIONS.binary_search_by(|(short, _)| short.cmp(&word.as_str())) {
        Ok(i) => ABBREVIATIONS[i].1.to_owned(),
        Err(_) => word,
    }
}

/// The words of `text` as the index stores them.
pub fn words(text: &str) -> Vec<String> {
    raw_words(text).into_iter().map(expand).collect()
}

/// A house number suffix as compared: lower case, without accents or
/// spaces (`Bis`, `BIS` and `bis` are the same suffix).
pub fn suffix_key(suffix: &str) -> String {
    raw_words(suffix).concat()
}

/// Whether the word is made of ASCII digits only.
pub fn is_number(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

/// A query: its house number, if it starts with one, and its other words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// The number and its suffix key (see [`suffix_key`]).
    pub number: Option<(u32, String)>,
    /// The other words, folded and with abbreviations expanded.
    pub words: Vec<String>,
}

impl Query {
    /// Reads a free-text query (see [`Query::readings`]), taking a first
    /// word of five digits for a house number.
    pub fn parse(text: &str) -> Self {
        Self::readings(text).swap_remove(0)
    }

    /// The ways to read a free-text query. A first word of one to eight
    /// digits, possibly with a suffix attached (`12bis`, `12b`), is a house
    /// number when other words follow; a suffix may also follow it as a
    /// word (`12 bis`, `12 b`); a single letter may also be the street's
    /// (`15 A Loghja`, `1 l'Auseraie`), and both readings are returned then.
    /// Five digits may also be a postcode
    /// (`06000 Nice`, `27011 chemin des Jasmins` in metric numbering): both
    /// readings are returned then, the house number first. `cedex` and the
    /// number after it are dropped, and so is a last word `France` unless
    /// a name needs it (`Avenue de France`).
    pub fn readings(text: &str) -> Vec<Self> {
        let mut raw = raw_words(text);
        while let Some(i) = raw.iter().position(|w| w == "cedex") {
            let end = if raw.get(i + 1).is_some_and(|w| w.len() <= 2 && is_number(w)) {
                i + 2
            } else {
                i + 1
            };
            raw.drain(i..end);
        }
        if raw.len() >= 2
            && raw.last().is_some_and(|w| w == "france")
            && !BEFORE_FRANCE.contains(&raw[raw.len() - 2].as_str())
        {
            raw.pop();
        }
        let plain = |raw: Vec<String>, number| Self {
            number,
            words: raw.into_iter().map(expand).collect(),
        };
        if raw.len() < 2 {
            return vec![plain(raw, None)];
        }
        let first = &raw[0];
        let digits = first.bytes().take_while(u8::is_ascii_digit).count();
        let attached = &first[digits..];
        let letter = |w: &str| w.len() == 1 && w.as_bytes()[0].is_ascii_lowercase();
        let Some(n) = first[..digits]
            .parse::<u32>()
            .ok()
            .filter(|_| (1..=8).contains(&digits))
            .filter(|_| {
                attached.len() <= 8
                    && attached.bytes().all(|b| b.is_ascii_lowercase())
                    && !ORDINALS.contains(&attached)
            })
        else {
            return vec![plain(raw, None)];
        };
        let postcode = (digits == 5 && attached.is_empty()).then(|| plain(raw.clone(), None));
        let next = raw[1].as_str();
        let mut readings = Vec::new();
        if attached.is_empty() && raw.len() >= 3 {
            if SUFFIXES.contains(&next) {
                readings.push(plain(raw[2..].to_vec(), Some((n, next.to_owned()))));
            } else if letter(next) && next != "r" {
                // `12 a rue X` or `15 A Loghja`, `1 l'Auseraie`: both.
                readings.push(plain(raw[2..].to_vec(), Some((n, next.to_owned()))));
                readings.push(plain(raw[1..].to_vec(), Some((n, String::new()))));
            }
        }
        if readings.is_empty() {
            readings.push(plain(raw[1..].to_vec(), Some((n, attached.to_owned()))));
        }
        readings.extend(postcode);
        readings
    }
}

/// Optimal string alignment distance between `a` and `b` (insertions,
/// deletions, substitutions and swaps of two neighbors, each counting 1),
/// if it is at most `max`.
pub fn edit_distance(a: &[u8], b: &[u8], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let n = b.len();
    // Rows i - 2, i - 1 and i of the table.
    let mut before: Vec<usize> = vec![0; n + 1];
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut row = vec![0; n + 1];
    for i in 1..=a.len() {
        row[0] = i;
        let mut best = row[0];
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j] + 1).min(row[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(before[j - 2] + 1);
            }
            row[j] = d;
            best = best.min(d);
        }
        if best > max {
            return None;
        }
        std::mem::swap(&mut before, &mut prev);
        std::mem::swap(&mut prev, &mut row);
    }
    let d = prev[n];
    (d <= max).then_some(d)
}

/// Hash of a byte string, for the deletion keys of fuzzy matching
/// (FNV-1a: stable across runs and machines, as the index file needs).
pub fn key_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `word` with byte `i` removed, hashed.
pub fn deletion_hash(word: &[u8], i: usize) -> u64 {
    let mut b = Vec::with_capacity(word.len());
    b.extend_from_slice(&word[..i]);
    b.extend_from_slice(&word[i + 1..]);
    key_hash(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviations_are_sorted_for_binary_search() {
        assert!(ABBREVIATIONS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn words_lose_case_accents_and_abbreviations() {
        assert_eq!(
            words("Av. Jean-Médecin, 06000 NICE"),
            ["avenue", "jean", "medecin", "06000", "nice"]
        );
        assert_eq!(
            words("Provence-Alpes-Côte d'Azur"),
            ["provence", "alpes", "cote", "d", "azur"]
        );
        assert_eq!(
            words("St-Étienne-du-Rouvray"),
            ["saint", "etienne", "du", "rouvray"]
        );
        assert_eq!(words("Rue de l'Œuvre"), ["rue", "de", "l", "oeuvre"]);
        assert_eq!(words("  "), Vec::<String>::new());
        assert_eq!(suffix_key("Bis"), "bis");
        assert_eq!(suffix_key(" bat A"), "bata");
    }

    #[test]
    fn queries_read_house_numbers() {
        let q = |text: &str| Query::parse(text);
        let number = |n: u32, s: &str| Some((n, s.to_owned()));
        assert_eq!(q("12 av Jean Médecin").number, number(12, ""));
        assert_eq!(q("12 av Jean Médecin").words, ["avenue", "jean", "medecin"]);
        assert_eq!(q("12bis rue X").number, number(12, "bis"));
        assert_eq!(q("12 bis rue X").number, number(12, "bis"));
        assert_eq!(q("12 bis rue X").words, ["rue", "x"]);
        assert_eq!(q("3 B rue X").number, number(3, "b"));
        let both = Query::readings("15 A Loghja");
        assert_eq!(both.len(), 2);
        assert_eq!(
            (both[0].number.clone(), both[0].words.clone()),
            (number(15, "a"), vec!["loghja".to_owned()])
        );
        assert_eq!(
            (both[1].number.clone(), both[1].words.clone()),
            (number(15, ""), vec!["a".to_owned(), "loghja".to_owned()])
        );
        // `r` after a number is the street.
        assert_eq!(q("12 r de la Paix").number, number(12, ""));
        assert_eq!(q("12 r de la Paix").words, ["rue", "de", "la", "paix"]);
        // A lone number and street names are not house numbers.
        assert_eq!(q("12").number, None);
        assert_eq!(q("rue du 8 mai 1945").number, None);
        assert_eq!(q("1er mai").number, None);
        // Metric numbering, and five digits read both ways.
        assert_eq!(q("164216 chemin des Peyroues").number, number(164216, ""));
        let both = Query::readings("06000 Nice");
        assert_eq!(both.len(), 2);
        assert_eq!(
            (both[0].number.clone(), both[0].words.clone()),
            (number(6000, ""), vec!["nice".to_owned()])
        );
        assert_eq!(
            (both[1].number.clone(), both[1].words.clone()),
            (None, vec!["06000".to_owned(), "nice".to_owned()])
        );
        assert_eq!(Query::readings("12 rue X").len(), 1);
        // Noise, but not in names.
        assert_eq!(
            q("12 rue X 06000 Nice cedex 2 France").words,
            ["rue", "x", "06000", "nice"]
        );
        assert_eq!(
            q("Route de France Nice").words,
            ["route", "de", "france", "nice"]
        );
        assert_eq!(q("rue de france").words, ["rue", "de", "france"]);
    }

    #[test]
    fn edit_distance_counts_typos() {
        let d = |a: &str, b: &str, max| edit_distance(a.as_bytes(), b.as_bytes(), max);
        assert_eq!(d("medecin", "medecin", 2), Some(0));
        assert_eq!(d("medecin", "medecn", 2), Some(1));
        assert_eq!(d("medecin", "medicin", 2), Some(1));
        assert_eq!(d("medecin", "meedcin", 2), Some(1));
        assert_eq!(d("medecin", "mdeecni", 2), Some(2));
        assert_eq!(d("medecin", "mdeecni", 1), None);
        assert_eq!(d("nice", "marseille", 2), None);
        assert_eq!(d("", "ab", 2), Some(2));
        // The cutoff never changes a distance within it.
        let words = [
            "boulevard",
            "boulevrad",
            "bulevard",
            "boulevards",
            "blvd",
            "avenue",
        ];
        for a in words {
            for b in words {
                let full = edit_distance(a.as_bytes(), b.as_bytes(), 99).unwrap();
                for max in 0..4 {
                    assert_eq!(d(a, b, max), (full <= max).then_some(full), "{a} {b} {max}");
                }
            }
        }
    }
}
