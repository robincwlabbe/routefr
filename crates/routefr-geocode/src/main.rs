//! `routefr-geocode`: builds the address index from the BAN, searches it,
//! and measures how often it finds addresses back, typos included.

use std::process::ExitCode;
use std::time::Instant;

use routefr_geocode::{Geocoder, Kind, in_metropolitan_france, read_ban, text};

const USAGE: &str = "usage:
  routefr-geocode import <adresses-addok.ndjson[.gz]> <out.geocode>
  routefr-geocode search <index.geocode> <address> [--limit N] [--autocomplete]
  routefr-geocode reverse <index.geocode> <lon,lat> [--limit N]
  routefr-geocode check <index.geocode> [--count N] [--seed S]";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["import", input, output] => import(input, output),
        ["search", index, query, options @ ..] => search(index, query, options),
        ["reverse", index, point, options @ ..] => reverse(index, point, options),
        ["check", index, options @ ..] => check(index, options),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Reads `--name value` options; `flags` take no value.
fn options<'a>(
    args: &[&'a str],
    names: &[&str],
    flags: &[&str],
) -> Result<Vec<(&'a str, Option<&'a str>)>> {
    let mut out = Vec::new();
    let mut rest = args;
    while let Some((&first, tail)) = rest.split_first() {
        if flags.contains(&first) {
            out.push((first, None));
            rest = tail;
        } else if names.contains(&first) {
            let value = tail
                .first()
                .ok_or_else(|| format!("{first} needs a value\n{USAGE}"))?;
            out.push((first, Some(*value)));
            rest = &tail[1..];
        } else {
            return Err(format!("unexpected argument {first:?}\n{USAGE}").into());
        }
    }
    Ok(out)
}

fn load(path: &str) -> Result<Geocoder> {
    let start = Instant::now();
    let g = Geocoder::load(path).map_err(|e| format!("{path}: {e}"))?;
    eprintln!(
        "index {path} loaded in {:.2} s",
        start.elapsed().as_secs_f64()
    );
    Ok(g)
}

fn import(input: &str, output: &str) -> Result<()> {
    let start = Instant::now();
    let entries = read_ban(input, in_metropolitan_france).map_err(|e| format!("{input}: {e}"))?;
    let read = start.elapsed();
    let numbers: usize = entries.iter().map(|e| e.numbers.len()).sum();
    eprintln!(
        "read {} entries and {numbers} house numbers in {:.1} s (overseas departments left out)",
        entries.len(),
        read.as_secs_f64()
    );
    let start = Instant::now();
    let g = Geocoder::build(entries)?;
    let built = start.elapsed();
    let start = Instant::now();
    g.save(output)?;
    let s = g.stats();
    eprintln!(
        "built in {:.1} s, written in {:.1} s: {} municipalities, {} streets, {} localities, {} house numbers, {} words; {:.1} MB",
        built.as_secs_f64(),
        start.elapsed().as_secs_f64(),
        s.municipalities,
        s.streets,
        s.localities,
        s.numbers,
        s.words,
        std::fs::metadata(output)?.len() as f64 / 1e6
    );
    Ok(())
}

fn print_place(g: &Geocoder, found: &routefr_geocode::Found, distance: Option<f64>) {
    let p = g.place(found);
    let distance = distance.map_or(String::new(), |d| format!(" {d:.0} m"));
    println!(
        "{:.3} {:<12} {:.6},{:.6}{distance}  {}  [{}]",
        p.score,
        p.kind.name(),
        p.lon,
        p.lat,
        p.label,
        p.id
    );
}

fn search(index: &str, query: &str, args: &[&str]) -> Result<()> {
    let mut limit = 5;
    let mut autocomplete = false;
    for (name, value) in options(args, &["--limit"], &["--autocomplete"])? {
        match (name, value) {
            ("--limit", Some(v)) => limit = v.parse()?,
            _ => autocomplete = true,
        }
    }
    let g = load(index)?;
    let start = Instant::now();
    let found = g.search(query, limit, autocomplete);
    eprintln!("searched in {:.2} ms", start.elapsed().as_secs_f64() * 1e3);
    for f in &found {
        print_place(&g, f, None);
    }
    Ok(())
}

fn reverse(index: &str, point: &str, args: &[&str]) -> Result<()> {
    let mut limit = 1;
    for (_, value) in options(args, &["--limit"], &[])? {
        limit = value.unwrap_or_default().parse()?;
    }
    let (lon, lat) = point.split_once(',').ok_or("the point is lon,lat")?;
    let g = load(index)?;
    let start = Instant::now();
    let found = g.reverse(lon.trim().parse()?, lat.trim().parse()?, limit);
    eprintln!("searched in {:.3} ms", start.elapsed().as_secs_f64() * 1e3);
    for (f, d) in &found {
        print_place(&g, f, Some(*d));
    }
    Ok(())
}

/// Small deterministic generator (xorshift64*), for repeatable samples.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Abbreviations people write, applied to whole words of a name.
const SHORT: &[(&str, &str)] = &[
    ("Avenue", "av"),
    ("Boulevard", "bd"),
    ("Chemin", "ch"),
    ("Impasse", "imp"),
    ("Place", "pl"),
    ("Route", "rte"),
    ("Rue", "r"),
    ("Saint", "St"),
    ("Sainte", "Ste"),
];

/// One typo in a word of five letters or more: a letter replaced, dropped,
/// doubled or swapped with the next. `None` if there is no such word.
fn typo(text: &str, rng: &mut Random) -> Option<String> {
    let words: Vec<&str> = text.split(' ').collect();
    let long: Vec<usize> = (0..words.len())
        .filter(|&i| words[i].chars().filter(|c| c.is_alphabetic()).count() >= 5)
        .collect();
    if long.is_empty() {
        return None;
    }
    let at = long[rng.below(long.len())];
    let mut chars: Vec<char> = words[at].chars().collect();
    let letters: Vec<usize> = (0..chars.len())
        .filter(|&i| chars[i].is_alphabetic())
        .collect();
    let i = letters[rng.below(letters.len())];
    match rng.below(4) {
        0 => {
            let c = (b'a' + rng.below(26) as u8) as char;
            chars[i] = if chars[i] == c { 'e' } else { c };
        }
        1 => {
            chars.remove(i);
        }
        2 => chars.insert(i, chars[i]),
        _ => {
            let j = if i + 1 < chars.len() { i + 1 } else { i - 1 };
            chars.swap(i, j);
        }
    }
    let mut out: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
    out[at] = chars.into_iter().collect();
    Some(out.join(" "))
}

/// Draws house numbers at random, writes their address in several ways,
/// and counts how often the first result is that house number.
fn check(index: &str, args: &[&str]) -> Result<()> {
    let mut count = 1000;
    let mut seed = 1;
    for (name, value) in options(args, &["--count", "--seed"], &[])? {
        let value = value.unwrap_or_default();
        match name {
            "--count" => count = value.parse()?,
            _ => seed = value.parse()?,
        }
    }
    let g = load(index)?;
    let mut rng = Random(0x9E37_79B9_7F4A_7C15 ^ seed);
    let numbers = g.stats().numbers;
    if numbers == 0 {
        return Err("the index has no house numbers".into());
    }
    const KINDS: [&str; 7] = [
        "libellé BAN",
        "minuscules, sans accents ni code postal",
        "abrégé (av, bd, St…)",
        "sans commune",
        "une faute dans la voie",
        "une faute dans la voie et une dans la commune",
        "voie seule, sans numéro",
    ];
    let mut hits = [[0usize; 3]; KINDS.len()];
    let mut tried = [0usize; KINDS.len()];
    let mut times: Vec<f64> = Vec::new();
    let mut slowest: Vec<(f64, String)> = Vec::new();
    let mut misses: Vec<String> = Vec::new();
    for _ in 0..count {
        // A house number, then its address as the BAN writes it.
        let target = rng.below(numbers) as u32;
        let found = routefr_geocode::Found {
            doc: g.street_of_number(target),
            number: Some(target),
            postcode: 0,
            score: 0.0,
        };
        let p = g.place(&found);
        let street = p.street.unwrap_or_default();
        let number = p.housenumber.clone().unwrap_or_default();
        let postcode = p.postcode.clone().unwrap_or_default();
        let short: String = street
            .split(' ')
            .map(|w| SHORT.iter().find(|s| s.0 == w).map_or(w, |s| s.1))
            .collect::<Vec<_>>()
            .join(" ");
        let plain = text::raw_words(&format!("{number} {street} {}", p.city)).join(" ");
        let queries: [Option<String>; KINDS.len()] = [
            Some(p.label.clone()),
            Some(plain),
            Some(format!("{number} {short} {postcode} {}", p.city)),
            Some(format!("{number} {street} {postcode}")),
            typo(street, &mut rng).map(|s| format!("{number} {s} {postcode} {}", p.city)),
            typo(street, &mut rng)
                .zip(typo(p.city, &mut rng))
                .map(|(s, c)| format!("{number} {s} {c}")),
            Some(format!("{street} {postcode} {}", p.city)),
        ];
        for (k, query) in queries.iter().enumerate() {
            let Some(query) = query else { continue };
            tried[k] += 1;
            let start = Instant::now();
            let results = g.search(query, 1, false);
            let ms = start.elapsed().as_secs_f64() * 1e3;
            times.push(ms);
            slowest.push((ms, query.clone()));
            if slowest.len() > 64 {
                slowest.sort_by(|a, b| b.0.total_cmp(&a.0));
                slowest.truncate(5);
            }
            let Some(best) = results.first() else {
                misses.push(format!("{} | {query} | nothing", KINDS[k]));
                continue;
            };
            let got = g.place(best);
            let same_street = best.doc == found.doc;
            let exact = if k == KINDS.len() - 1 {
                same_street && got.kind == Kind::Street
            } else {
                same_street && best.number == Some(target)
            };
            let (lon, lat) = if k == KINDS.len() - 1 {
                let street_only = routefr_geocode::Found {
                    number: None,
                    ..found
                };
                let s = g.place(&street_only);
                (s.lon, s.lat)
            } else {
                (p.lon, p.lat)
            };
            let near = routefr_geocode::index::distance(lon, lat, got.lon, got.lat) <= 50.0;
            hits[k][0] += usize::from(exact);
            hits[k][1] += usize::from(near);
            hits[k][2] += usize::from(same_street);
            if !exact && !near && misses.len() < 60 {
                misses.push(format!(
                    "{} | {query} | {} ({:.3})",
                    KINDS[k], got.label, got.score
                ));
            }
        }
    }
    println!("{count} house numbers drawn (seed {seed})\n");
    println!("| requête | essais | trouvée | à moins de 50 m | même voie |");
    println!("|---|---|---|---|---|");
    let pct = |a: usize, b: usize| 100.0 * a as f64 / b.max(1) as f64;
    for k in 0..KINDS.len() {
        println!(
            "| {} | {} | {:.1} % | {:.1} % | {:.1} % |",
            KINDS[k],
            tried[k],
            pct(hits[k][0], tried[k]),
            pct(hits[k][1], tried[k]),
            pct(hits[k][2], tried[k])
        );
    }
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
    println!(
        "\n{} searches: median {:.2} ms, 99th percentile {:.2} ms, max {:.2} ms",
        times.len(),
        at(0.5),
        at(0.99),
        at(1.0)
    );
    slowest.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("slowest:");
    for (ms, q) in slowest.iter().take(5) {
        println!("  {ms:.1} ms | {q}");
    }
    if !misses.is_empty() {
        println!("\nmisses (first {}):", misses.len());
        for m in &misses {
            println!("  {m}");
        }
    }
    Ok(())
}
