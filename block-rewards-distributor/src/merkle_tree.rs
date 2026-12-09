//! Sorted-hash merkle tree used for reward-distribution merkle roots and proofs.
//!
//! Vendored from the `solana-merkle-tree` crate as patched by jito-solana up to
//! v4.5.0-beta.0 (`MerkleTree::new(items, /* sorted_hashes */ true)`). Upstream v4.5.0-rc.1
//! dropped the sorted-hash variant, but the on-chain reward-distribution program verifies
//! proofs with sorted (order-independent) intermediate hashing, so the roots and proofs
//! produced here must stay byte-identical to the previous implementation.
#![allow(clippy::arithmetic_side_effects)]

use {solana_hash::Hash, solana_sha256_hasher::hashv};

// We need to discern between leaf and intermediate nodes to prevent trivial second
// pre-image attacks.
// https://flawed.net.nz/2018/02/21/attacking-merkle-trees-with-a-second-preimage-attack
const LEAF_PREFIX: &[u8] = &[0];
const INTERMEDIATE_PREFIX: &[u8] = &[1];

macro_rules! hash_leaf {
    {$d:ident} => {
        hashv(&[LEAF_PREFIX, $d])
    }
}

macro_rules! hash_intermediate {
    {$l:ident, $r:ident} => {
        hashv(&[INTERMEDIATE_PREFIX, $l.as_ref(), $r.as_ref()])
    }
}

#[derive(Default, Debug, Eq, Hash, PartialEq)]
pub struct MerkleTree {
    leaf_count: usize,
    nodes: Vec<Hash>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ProofEntry<'a>(&'a Hash, Option<&'a Hash>, Option<&'a Hash>);

impl<'a> ProofEntry<'a> {
    pub fn new(
        target: &'a Hash,
        left_sibling: Option<&'a Hash>,
        right_sibling: Option<&'a Hash>,
    ) -> Self {
        assert!(left_sibling.is_none() ^ right_sibling.is_none());
        Self(target, left_sibling, right_sibling)
    }

    pub fn get_left_sibling(&self) -> Option<&'a Hash> {
        self.1
    }

    pub fn get_right_sibling(&self) -> Option<&'a Hash> {
        self.2
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Proof<'a>(Vec<ProofEntry<'a>>);

impl<'a> Proof<'a> {
    pub fn push(&mut self, entry: ProofEntry<'a>) {
        self.0.push(entry)
    }

    pub fn get_proof_entries(self) -> Vec<ProofEntry<'a>> {
        self.0
    }
}

impl MerkleTree {
    #[inline]
    fn next_level_len(level_len: usize) -> usize {
        if level_len == 1 {
            0
        } else {
            level_len.div_ceil(2)
        }
    }

    /// Approximate `log2` of a positive normal `f32`. Vendored verbatim from the `fast_math`
    /// crate (v0.1.1, `log2_raw`, itself derived from rust-lang/rust#83349) to drop the
    /// dependency while keeping byte-identical output. Only valid for normal positive floats,
    /// which is guaranteed by the `leaf_count > 0` guard at the sole call site.
    fn log2_raw(x: f32) -> f32 {
        let bits = x.to_bits();
        let sign = (bits >> 31) & 1;
        let exp = (bits >> 23) & 0xFF;
        let signif = bits & 0x007F_FFFF;
        debug_assert!(sign == 0 && (1..=254).contains(&exp));
        let high_bit = (signif >> 22) & 1;
        let add_exp = (exp + high_bit) as i32 - 127;
        let normalised = f32::from_bits(((0x7F ^ high_bit) << 23) | signif) - 1.0;
        const A: f32 = -0.6296735;
        const B: f32 = 1.466967;
        add_exp as f32 + normalised * (B + A * normalised)
    }

    fn calculate_vec_capacity(leaf_count: usize) -> usize {
        // See solana-merkle-tree: 2n + log2(n+1) is a safe upper bound on node count.
        if leaf_count > 0 {
            Self::log2_raw(leaf_count as f32) as usize + 2 * leaf_count + 1
        } else {
            0
        }
    }

    /// Builds the tree with sorted intermediate hashing: each parent is
    /// `hash(INTERMEDIATE_PREFIX, min(l, r), max(l, r))`.
    pub fn new<T: AsRef<[u8]>>(items: &[T]) -> Self {
        let cap = MerkleTree::calculate_vec_capacity(items.len());
        let mut mt = MerkleTree {
            leaf_count: items.len(),
            nodes: Vec::with_capacity(cap),
        };

        for item in items {
            let item = item.as_ref();
            let hash = hash_leaf!(item);
            mt.nodes.push(hash);
        }

        let mut level_len = MerkleTree::next_level_len(items.len());
        let mut level_start = items.len();
        let mut prev_level_len = items.len();
        let mut prev_level_start = 0;
        while level_len > 0 {
            for i in 0..level_len {
                let prev_level_idx = 2 * i;
                let lsib = &mt.nodes[prev_level_start + prev_level_idx];
                let rsib = if prev_level_idx + 1 < prev_level_len {
                    &mt.nodes[prev_level_start + prev_level_idx + 1]
                } else {
                    // Duplicate last entry if the level length is odd
                    &mt.nodes[prev_level_start + prev_level_idx]
                };

                // reward-distribution verification uses sorted hashing
                let hash = if lsib <= rsib {
                    hash_intermediate!(lsib, rsib)
                } else {
                    hash_intermediate!(rsib, lsib)
                };
                mt.nodes.push(hash);
            }
            prev_level_start = level_start;
            prev_level_len = level_len;
            level_start += level_len;
            level_len = MerkleTree::next_level_len(level_len);
        }

        mt
    }

    pub fn get_root(&self) -> Option<&Hash> {
        self.nodes.iter().last()
    }

    pub fn find_path(&self, index: usize) -> Option<Proof<'_>> {
        if index >= self.leaf_count {
            return None;
        }

        let mut level_len = self.leaf_count;
        let mut level_start = 0;
        let mut path = Proof::default();
        let mut node_index = index;
        let mut lsib = None;
        let mut rsib = None;
        while level_len > 0 {
            let level = &self.nodes[level_start..(level_start + level_len)];

            let target = &level[node_index];
            if lsib.is_some() || rsib.is_some() {
                path.push(ProofEntry::new(target, lsib, rsib));
            }
            if node_index.is_multiple_of(2) {
                lsib = None;
                rsib = if node_index + 1 < level.len() {
                    Some(&level[node_index + 1])
                } else {
                    Some(&level[node_index])
                };
            } else {
                lsib = Some(&level[node_index - 1]);
                rsib = None;
            }
            node_index /= 2;

            level_start += level_len;
            level_len = MerkleTree::next_level_len(level_len);
        }
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sorted root of two leaves must not depend on their order.
    #[test]
    fn test_sorted_root_is_order_independent() {
        let a = MerkleTree::new(&[b"alpha".as_slice(), b"beta".as_slice()]);
        let b = MerkleTree::new(&[b"beta".as_slice(), b"alpha".as_slice()]);
        assert_eq!(a.get_root(), b.get_root());
    }

    /// Every leaf yields one proof entry per level with exactly one sibling.
    #[test]
    fn test_find_path_entries() {
        let items: Vec<[u8; 1]> = (0u8..5).map(|i| [i]).collect();
        let mt = MerkleTree::new(&items);
        for i in 0..items.len() {
            let entries = mt.find_path(i).unwrap().get_proof_entries();
            assert_eq!(entries.len(), 3);
            for e in entries {
                assert!(e.get_left_sibling().is_some() ^ e.get_right_sibling().is_some());
            }
        }
        assert!(mt.find_path(items.len()).is_none());
    }
}
