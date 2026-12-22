//! The address index file, little-endian:
//!
//! | part | type |
//! |---|---|
//! | magic number `RTFRGEOC` | 8 bytes |
//! | format version (1) | u32 |
//! | each array of [`Geocoder`], in the order of `write_to`: its length, then its values | u64, then values |
//! | checksum of everything before (see `routefr_core::checksum`) | u64 |
//!
//! Strings are two arrays: the offsets (u32) and the bytes. The index is
//! checked when loaded, so that no lookup can fail on a file that loaded.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use routefr_core::checksum::{Checksum, HashingWriter};

use crate::index::{Geocoder, Grid, Strings};
use crate::text;

const MAGIC: &[u8; 8] = b"RTFRGEOC";
const VERSION: u32 = 1;

#[derive(Debug)]
/// Why an index file could not be read.
pub enum FormatError {
    /// The file could not be read.
    Io(io::Error),
    /// The file does not start like an index file.
    NotAnIndexFile,
    /// The file is an index of another version of the format: rebuild it.
    UnsupportedVersion(u32),
    /// The file ends too early.
    Truncated,
    /// The file is damaged: its checksum does not match.
    ChecksumMismatch,
    /// The file holds an inconsistent index.
    Invalid(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::NotAnIndexFile => write!(f, "not a routefr address index"),
            Self::UnsupportedVersion(v) => write!(
                f,
                "address index format version {v}, this build reads version {VERSION}: build the index again"
            ),
            Self::Truncated => write!(f, "address index is truncated"),
            Self::ChecksumMismatch => write!(f, "address index is corrupted (checksum mismatch)"),
            Self::Invalid(reason) => write!(f, "inconsistent address index: {reason}"),
        }
    }
}

impl std::error::Error for FormatError {}

impl From<io::Error> for FormatError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Values written as fixed-size little-endian bytes.
trait Value: Sized + Copy {
    const SIZE: usize;
    fn put(self, out: &mut Vec<u8>);
    fn take(bytes: &[u8]) -> Self;
}

macro_rules! value {
    ($($t:ty),*) => {$(
        impl Value for $t {
            const SIZE: usize = size_of::<$t>();
            fn put(self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn take(bytes: &[u8]) -> Self {
                <$t>::from_le_bytes(bytes.try_into().expect("size checked"))
            }
        }
    )*};
}

value!(u8, u16, u32, i32, u64, f32);

fn write_array<T: Value>(w: &mut impl Write, values: &[T]) -> io::Result<()> {
    w.write_all(&(values.len() as u64).to_le_bytes())?;
    let mut buf = Vec::with_capacity((1 << 16) * T::SIZE);
    for chunk in values.chunks(1 << 16) {
        buf.clear();
        for &v in chunk {
            v.put(&mut buf);
        }
        w.write_all(&buf)?;
    }
    Ok(())
}

fn write_strings(w: &mut impl Write, s: &Strings) -> io::Result<()> {
    write_array(w, &s.first)?;
    write_array(w, &s.bytes)
}

struct Reader<R> {
    inner: R,
    hash: Checksum,
    /// Bytes left before the checksum.
    left: u64,
    buf: Vec<u8>,
}

impl<R: Read> Reader<R> {
    fn read(&mut self, len: usize) -> Result<&[u8], FormatError> {
        if len as u64 > self.left {
            return Err(FormatError::Truncated);
        }
        self.buf.resize(len, 0);
        self.inner.read_exact(&mut self.buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                FormatError::Truncated
            } else {
                FormatError::Io(e)
            }
        })?;
        self.hash.update(&self.buf);
        self.left -= len as u64;
        Ok(&self.buf)
    }

    fn value<T: Value>(&mut self) -> Result<T, FormatError> {
        Ok(T::take(self.read(T::SIZE)?))
    }

    fn array<T: Value>(&mut self) -> Result<Vec<T>, FormatError> {
        const CHUNK: usize = 1 << 16;
        let count = self.value::<u64>()?;
        if count
            .checked_mul(T::SIZE as u64)
            .is_none_or(|size| size > self.left)
        {
            return Err(FormatError::Truncated);
        }
        let count = count as usize;
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let n = (count - out.len()).min(CHUNK);
            let bytes = self.read(n * T::SIZE)?;
            out.extend(bytes.chunks_exact(T::SIZE).map(T::take));
        }
        Ok(out)
    }

    fn strings(&mut self) -> Result<Strings, FormatError> {
        let first = self.array()?;
        let bytes = self.array()?;
        if first.is_empty() {
            return Err(FormatError::Invalid("string offsets missing".into()));
        }
        Ok(Strings { first, bytes })
    }
}

impl Geocoder {
    /// Writes the index; see the module documentation for the format.
    pub fn write_to(&self, writer: impl Write) -> io::Result<()> {
        let mut w = HashingWriter {
            inner: writer,
            hash: Checksum::new(),
        };
        w.write_all(MAGIC)?;
        w.write_all(&VERSION.to_le_bytes())?;
        let w = &mut w;
        write_array(w, &self.kinds)?;
        write_array(w, &self.importance)?;
        write_array(w, &self.lon_e7)?;
        write_array(w, &self.lat_e7)?;
        write_strings(w, &self.names)?;
        write_strings(w, &self.ids)?;
        write_array(w, &self.place)?;
        write_array(w, &self.oldcity)?;
        write_array(w, &self.postcode_first)?;
        write_array(w, &self.postcodes)?;
        write_array(w, &self.token_first)?;
        write_array(w, &self.tokens)?;
        write_array(w, &self.name_tokens)?;
        write_array(w, &self.number_first)?;
        write_strings(w, &self.place_names)?;
        write_strings(w, &self.place_codes)?;
        write_array(w, &self.place_context)?;
        write_strings(w, &self.contexts)?;
        write_strings(w, &self.oldcities)?;
        write_array(w, &self.number_value)?;
        write_array(w, &self.number_suffix)?;
        write_array(w, &self.number_lon_e7)?;
        write_array(w, &self.number_lat_e7)?;
        write_strings(w, &self.suffixes)?;
        write_strings(w, &self.words)?;
        write_array(w, &self.posting_first)?;
        write_array(w, &self.postings)?;
        write_array(w, &self.delete_keys)?;
        write_array(w, &self.delete_words)?;
        let g = &self.grid;
        write_array(
            w,
            &[g.min_lon_e7 as u32, g.min_lat_e7 as u32, g.cols, g.rows],
        )?;
        write_array(w, &g.first)?;
        write_array(w, &g.points)?;
        let hash = w.hash.finish();
        w.inner.write_all(&hash.to_le_bytes())?;
        w.inner.flush()
    }

    /// Reads an index from the bytes of an index file.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::read_from(bytes, bytes.len() as u64)
    }

    /// Reads an index written by [`Geocoder::write_to`] from `reader`,
    /// which holds `len` bytes, in one pass.
    pub fn read_from(reader: impl Read, len: u64) -> Result<Self, FormatError> {
        let mut r = Reader {
            inner: reader,
            hash: Checksum::new(),
            left: len,
            buf: Vec::new(),
        };
        let mut magic = [0; MAGIC.len()];
        if len < MAGIC.len() as u64 || r.inner.read_exact(&mut magic).is_err() || &magic != MAGIC {
            return Err(FormatError::NotAnIndexFile);
        }
        r.hash.update(&magic);
        r.left = len
            .checked_sub((MAGIC.len() + 8) as u64)
            .ok_or(FormatError::Truncated)?;
        let version: u32 = r.value()?;
        if version != VERSION {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let kinds = r.array()?;
        let importance = r.array()?;
        let lon_e7 = r.array()?;
        let lat_e7 = r.array()?;
        let names = r.strings()?;
        let ids = r.strings()?;
        let place = r.array()?;
        let oldcity = r.array()?;
        let postcode_first = r.array()?;
        let postcodes = r.array()?;
        let token_first = r.array()?;
        let tokens = r.array()?;
        let name_tokens = r.array()?;
        let number_first = r.array()?;
        let place_names = r.strings()?;
        let place_codes = r.strings()?;
        let place_context = r.array()?;
        let contexts = r.strings()?;
        let oldcities = r.strings()?;
        let number_value = r.array()?;
        let number_suffix = r.array()?;
        let number_lon_e7 = r.array()?;
        let number_lat_e7 = r.array()?;
        let suffixes = r.strings()?;
        let words = r.strings()?;
        let posting_first = r.array()?;
        let postings = r.array()?;
        let delete_keys = r.array()?;
        let delete_words = r.array()?;
        let header: Vec<u32> = r.array()?;
        let &[min_lon, min_lat, cols, rows] = header.as_slice() else {
            return Err(FormatError::Invalid("grid header".into()));
        };
        let first = r.array()?;
        let points = r.array()?;
        if r.left != 0 {
            return Err(FormatError::Invalid("bytes after the last part".into()));
        }
        let mut stored = [0; 8];
        r.inner
            .read_exact(&mut stored)
            .map_err(|_| FormatError::Truncated)?;
        if u64::from_le_bytes(stored) != r.hash.finish() {
            return Err(FormatError::ChecksumMismatch);
        }
        for (offsets, what) in [
            (&postcode_first, "postcodes"),
            (&token_first, "words of entries"),
            (&number_first, "house numbers"),
            (&posting_first, "postings"),
            (&first, "grid"),
        ] {
            if offsets.is_empty() {
                return Err(FormatError::Invalid(format!("{what}: offsets missing")));
            }
        }
        let mut g = Geocoder {
            kinds,
            importance,
            lon_e7,
            lat_e7,
            names,
            ids,
            place,
            oldcity,
            postcode_first,
            postcodes,
            token_first,
            tokens,
            name_tokens,
            number_first,
            place_names,
            place_codes,
            place_context,
            contexts,
            oldcities,
            number_value,
            number_suffix,
            number_lon_e7,
            number_lat_e7,
            suffixes,
            suffix_keys: Vec::new(),
            words,
            posting_first,
            postings,
            delete_keys,
            delete_words,
            grid: Grid {
                min_lon_e7: min_lon as i32,
                min_lat_e7: min_lat as i32,
                cols,
                rows,
                first,
                points,
            },
        };
        g.suffixes.check("suffix").map_err(FormatError::Invalid)?;
        g.suffix_keys = (0..g.suffixes.len() as u32)
            .map(|s| text::suffix_key(g.suffixes.get(s)))
            .collect();
        g.check().map_err(FormatError::Invalid)?;
        Ok(g)
    }

    /// Writes the index to `path`.
    pub fn save(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.write_to(BufWriter::with_capacity(1 << 20, File::create(path)?))
    }

    /// Reads an index file, checking it entirely.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FormatError> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Self::read_from(BufReader::with_capacity(1 << 20, file), len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::sample;

    #[test]
    fn round_trip_through_bytes() {
        let g = sample();
        let mut bytes = Vec::new();
        g.write_to(&mut bytes).unwrap();
        let back = Geocoder::from_bytes(&bytes).unwrap();
        assert_eq!(back, g);
        assert_eq!(
            back.search("12 avenue jean medecin nice", 1, false),
            g.search("12 avenue jean medecin nice", 1, false)
        );
    }

    #[test]
    fn detects_damaged_files() {
        let mut bytes = Vec::new();
        sample().write_to(&mut bytes).unwrap();
        assert!(matches!(
            Geocoder::from_bytes(b"something else"),
            Err(FormatError::NotAnIndexFile)
        ));
        let mut flipped = bytes.clone();
        flipped[100] ^= 1;
        assert!(matches!(
            Geocoder::from_bytes(&flipped),
            Err(FormatError::ChecksumMismatch | FormatError::Truncated | FormatError::Invalid(_))
        ));
        let mut flipped = bytes.clone();
        let last = flipped.len() - 9;
        flipped[last] ^= 1;
        assert!(matches!(
            Geocoder::from_bytes(&flipped),
            Err(FormatError::ChecksumMismatch)
        ));
        assert!(Geocoder::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(Geocoder::from_bytes(&bytes[..bytes.len() / 2]).is_err());
        let mut newer = bytes.clone();
        newer[8] = 2;
        assert!(matches!(
            Geocoder::from_bytes(&newer),
            Err(FormatError::UnsupportedVersion(2))
        ));
    }
}
