//! Checksum of the files routefr writes: graphs and address indexes.

use std::io::{self, Write};

/// Checksum of a file, to catch damaged files (not tampering): four
/// independent lanes, each mixing in one 8-byte word of every 32 with a
/// multiplication and a rotation (both bijective, so a changed word always
/// changes its lane), folded together with the length at the end. Lanes
/// run in parallel on the processor: memory speed, unlike byte-by-byte
/// FNV-1a.
#[derive(Debug, Clone)]
pub struct Checksum {
    lanes: [u64; 4],
    /// Bytes not yet mixed in: fewer than a block.
    pending: [u8; 32],
    pending_len: usize,
    len: u64,
}

impl Default for Checksum {
    fn default() -> Self {
        Self::new()
    }
}

impl Checksum {
    const PRIME: u64 = 0x9E37_79B9_7F4A_7C15;

    /// A checksum of no bytes yet.
    pub fn new() -> Self {
        Self {
            lanes: [
                0x243F_6A88_85A3_08D3,
                0x1319_8A2E_0370_7344,
                0xA409_3822_299F_31D0,
                0x082E_FA98_EC4E_6C89,
            ],
            pending: [0; 32],
            pending_len: 0,
            len: 0,
        }
    }

    fn mix(lane: u64, word: u64) -> u64 {
        (lane ^ word).wrapping_mul(Self::PRIME).rotate_left(31)
    }

    fn block(&mut self, block: &[u8; 32]) {
        for (lane, word) in self.lanes.iter_mut().zip(block.as_chunks::<8>().0) {
            *lane = Self::mix(*lane, u64::from_le_bytes(*word));
        }
    }

    /// Mixes in the next bytes; how they are split does not matter.
    pub fn update(&mut self, mut bytes: &[u8]) {
        self.len += bytes.len() as u64;
        if self.pending_len > 0 {
            let take = (32 - self.pending_len).min(bytes.len());
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&bytes[..take]);
            self.pending_len += take;
            bytes = &bytes[take..];
            if self.pending_len < 32 {
                return;
            }
            let block = self.pending;
            self.block(&block);
            self.pending_len = 0;
        }
        let (blocks, rest) = bytes.as_chunks::<32>();
        for block in blocks {
            self.block(block);
        }
        self.pending[..rest.len()].copy_from_slice(rest);
        self.pending_len = rest.len();
    }

    /// The checksum of every byte so far.
    pub fn finish(&self) -> u64 {
        let mut last = [0; 32];
        last[..self.pending_len].copy_from_slice(&self.pending[..self.pending_len]);
        let mut lanes = self.lanes;
        for (lane, word) in lanes.iter_mut().zip(last.as_chunks::<8>().0) {
            *lane = Self::mix(*lane, u64::from_le_bytes(*word));
        }
        lanes
            .iter()
            .fold(self.len, |hash, &lane| Self::mix(hash, lane))
    }
}

/// A writer that hashes what it writes.
pub struct HashingWriter<W> {
    /// The writer the bytes go to.
    pub inner: W,
    /// Checksum of the bytes written so far.
    pub hash: Checksum,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hash.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_ignores_how_bytes_come_but_not_what_they_are() {
        let bytes: Vec<u8> = (0..1000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        let sum = |pieces: &mut dyn Iterator<Item = &[u8]>| {
            let mut c = Checksum::new();
            pieces.for_each(|p| c.update(p));
            c.finish()
        };
        let whole = sum(&mut std::iter::once(&bytes[..]));
        for size in [1, 3, 31, 32, 33, 100, 999] {
            assert_eq!(sum(&mut bytes.chunks(size)), whole, "pieces of {size}");
        }
        for i in [0, 7, 8, 31, 32, 500, 999] {
            let mut changed = bytes.clone();
            changed[i] ^= 0x80;
            assert_ne!(sum(&mut std::iter::once(&changed[..])), whole, "byte {i}");
        }
        assert_ne!(sum(&mut std::iter::once(&bytes[..999])), whole);
        let mut longer = bytes.clone();
        longer.push(0);
        assert_ne!(sum(&mut std::iter::once(&longer[..])), whole);
    }
}
