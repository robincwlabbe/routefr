//! Binary matrix file (D6): a small header, then the times, then the
//! distances, as little-endian `u32` arrays that numpy reads directly.
//!
//! | offset | size | content |
//! |---|---|---|
//! | 0 | 8 | signature `RFMATRIX` |
//! | 8 | 4 | format version, `u32` (1) |
//! | 12 | 4 | rows (sources), `u32` |
//! | 16 | 4 | columns (targets), `u32` |
//! | 20 | 4 × rows × columns | times in milliseconds, row by row |
//! | … | 4 × rows × columns | distances in meters, row by row |
//!
//! `u32::MAX` marks a target that cannot be reached. In Python:
//!
//! ```text
//! rows, cols = np.fromfile(path, dtype="<u4", count=2, offset=12)
//! times, distances = np.fromfile(path, dtype="<u4", offset=20).reshape(2, rows, cols)
//! ```

use std::io::{self, Read, Write};

use routefr_core::CostMatrix;

const SIGNATURE: &[u8; 8] = b"RFMATRIX";
const VERSION: u32 = 1;
/// Size of the header, in bytes.
pub const HEADER_LEN: usize = 20;

/// Writes `matrix` in the binary format.
pub fn write_matrix(matrix: &CostMatrix, out: &mut impl Write) -> io::Result<()> {
    let dimension = |n: usize| {
        u32::try_from(n)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "matrix too large"))
    };
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(SIGNATURE);
    header.extend_from_slice(&VERSION.to_le_bytes());
    header.extend_from_slice(&dimension(matrix.rows())?.to_le_bytes());
    header.extend_from_slice(&dimension(matrix.cols())?.to_le_bytes());
    out.write_all(&header)?;
    write_u32s(out, matrix.times_ms())?;
    write_u32s(out, matrix.distances_m())
}

fn write_u32s(out: &mut impl Write, values: impl Iterator<Item = u32>) -> io::Result<()> {
    let mut buffer = Vec::with_capacity(1 << 16);
    for v in values {
        buffer.extend_from_slice(&v.to_le_bytes());
        if buffer.len() >= 1 << 16 {
            out.write_all(&buffer)?;
            buffer.clear();
        }
    }
    out.write_all(&buffer)
}

/// A matrix read back from the binary format: `rows` by `cols`, row-major,
/// `u32::MAX` where unreachable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixFile {
    /// Number of rows: the sources.
    pub rows: usize,
    /// Number of columns: the targets.
    pub cols: usize,
    /// Travel times in milliseconds, row by row.
    pub times_ms: Vec<u32>,
    /// Distances in meters, row by row.
    pub distances_m: Vec<u32>,
}

/// Reads a matrix written by [`write_matrix`].
pub fn read_matrix(input: &mut impl Read) -> io::Result<MatrixFile> {
    let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason.to_string());
    let mut header = [0u8; HEADER_LEN];
    input.read_exact(&mut header)?;
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 bytes"));
    if &header[..8] != SIGNATURE {
        return Err(invalid("not a routefr matrix file"));
    }
    if word(8) != VERSION {
        return Err(invalid("unsupported matrix file version"));
    }
    let (rows, cols) = (word(12) as usize, word(16) as usize);
    let cells = rows
        .checked_mul(cols)
        .ok_or_else(|| invalid("matrix too large"))?;
    let mut read_u32s = || -> io::Result<Vec<u32>> {
        let mut bytes = vec![0u8; cells * 4];
        input.read_exact(&mut bytes)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| u32::from_le_bytes(b))
            .collect())
    };
    let times_ms = read_u32s()?;
    let distances_m = read_u32s()?;
    if input.read(&mut [0u8; 1])? != 0 {
        return Err(invalid("trailing bytes after the matrix"));
    }
    Ok(MatrixFile {
        rows,
        cols,
        times_ms,
        distances_m,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use routefr_core::Cost;

    #[test]
    fn round_trip() {
        let mut m = CostMatrix::new(2, 3);
        m.set(
            0,
            1,
            Some(Cost {
                time_ms: 1234,
                distance_m: 56,
            }),
        );
        m.set(1, 2, Some(Cost::ZERO));
        let mut bytes = Vec::new();
        write_matrix(&m, &mut bytes).unwrap();
        assert_eq!(bytes.len(), HEADER_LEN + 2 * 6 * 4);
        assert_eq!(&bytes[..8], b"RFMATRIX");
        let back = read_matrix(&mut bytes.as_slice()).unwrap();
        let x = u32::MAX;
        assert_eq!((back.rows, back.cols), (2, 3));
        assert_eq!(back.times_ms, [x, 1234, x, x, x, 0]);
        assert_eq!(back.distances_m, [x, 56, x, x, x, 0]);

        let mut short = bytes.clone();
        short.pop();
        assert!(read_matrix(&mut short.as_slice()).is_err());
        let mut long = bytes.clone();
        long.push(0);
        assert!(read_matrix(&mut long.as_slice()).is_err());
        bytes[8] = 2;
        assert!(read_matrix(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn empty_matrix() {
        let mut bytes = Vec::new();
        write_matrix(&CostMatrix::new(0, 4), &mut bytes).unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        let back = read_matrix(&mut bytes.as_slice()).unwrap();
        assert_eq!((back.rows, back.cols, back.times_ms.len()), (0, 4, 0));
    }
}
