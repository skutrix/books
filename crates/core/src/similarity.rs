//! Turning text into a vector so that documents can be found by likeness, not only by exact words.
//!
//! The vector here is built from the text's three-letter runs. It needs no model and no network,
//! and it finds what matters in bookkeeping: the same vendor written differently ("MICROSOFT#G",
//! "Microsoft Corporation"), a misspelling, a name broken by a bad PDF. It does not know that
//! "hosting" and "servers" are related; an `Embedder` backed by a language model can replace it.

use crate::docfacts::squeeze;

pub const DIMENSIONS: usize = 512;

/// Maps text to a vector of unit length.
pub trait Embedder: Sync {
    /// Stored beside each vector, so that vectors from another embedder are rebuilt rather than compared.
    fn name(&self) -> &'static str;
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Three-letter runs, hashed into a fixed number of slots.
pub struct Trigrams;

pub static DEFAULT: &dyn Embedder = &Trigrams;

fn slot(a: char, b: char, c: char) -> usize {
    // FNV-1a: stable across runs and machines, unlike the standard hasher.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for ch in [a, b, c] {
        for byte in (ch as u32).to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    (hash % DIMENSIONS as u64) as usize
}

impl Embedder for Trigrams {
    fn name(&self) -> &'static str {
        "trigrams-512"
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        let mut counts = vec![0f32; DIMENSIONS];
        // Each word on its own, so that runs do not span unrelated words.
        for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let letters: Vec<char> = format!(" {} ", squeeze(word)).chars().collect();
            for run in letters.windows(3) {
                counts[slot(run[0], run[1], run[2])] += 1.0;
            }
        }
        // A word repeated a hundred times should not drown the rest.
        for count in counts.iter_mut().filter(|c| **c > 0.0) {
            *count = 1.0 + count.ln();
        }
        let length = counts.iter().map(|c| c * c).sum::<f32>().sqrt();
        if length > 0.0 {
            for count in &mut counts {
                *count /= length;
            }
        }
        counts
    }
}

/// How alike two unit vectors are, from 0 to 1.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>().clamp(0.0, 1.0)
}

pub fn to_bytes(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_vendor_written_differently_is_close() {
        let e = Trigrams;
        let invoice = e.embed("Microsoft Corporation One Microsoft Way Redmond Invoice Azure usage charges");
        let bank_line = e.embed("00000007 MICROSOFT#G*****0003 ONE MICROSOFT WAY MSBILL.INFO");
        let other = e.embed("510000 FASTLY 475 BRANNAN STREET SAN FRANCISCO");
        assert!(cosine(&invoice, &bank_line) > cosine(&invoice, &other) + 0.2, "{} vs {}", cosine(&invoice, &bank_line), cosine(&invoice, &other));
        assert!(cosine(&e.embed("Cloudfare"), &e.embed("Cloudflare")) > 0.6);
        assert!((cosine(&invoice, &invoice) - 1.0).abs() < 1e-4);
        assert_eq!(cosine(&e.embed(""), &invoice), 0.0);
    }

    #[test]
    fn vectors_survive_storage() {
        let v = Trigrams.embed("Google Cloud");
        assert_eq!(from_bytes(&to_bytes(&v)), v);
        assert_eq!(v.len(), DIMENSIONS);
    }
}
