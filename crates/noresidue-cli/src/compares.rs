//! New inputs from the values a target compares. If a value that is in the input
//! was compared with another, the other is put in its place. If the length of the
//! input was, the input gets the other length.

use crate::fuzz::{inject, MAX_INPUT};
use noresidue_core::{RunLimits, Vm, VmError};
use std::collections::BTreeSet;

/// `struct` and `COMPARES` in `targets/compares.c`.
const HEADER: usize = 8;
const RECORD: usize = 24;
const MAX_RECORDS: usize = 1000;

/// Values such as 0 are everywhere, so not every place can be tried.
const MAX_PLACES: usize = 8;
const MAX_PATCHES: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Compare {
    size: usize,
    a: u64,
    b: u64,
}

/// A change to an input. Kept instead of the changed input, because there are
/// thousands for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Patch {
    /// The first `len` of `bytes`; the others are 0.
    Replace { at: usize, len: usize, bytes: [u8; 8] },
    Resize(usize),
}

impl Patch {
    pub fn apply(self, input: &[u8]) -> Vec<u8> {
        let mut input = input.to_vec();
        match self {
            Self::Replace { at, len, bytes } => input[at..at + len].copy_from_slice(&bytes[..len]),
            Self::Resize(len) => input.resize(len, 0),
        }
        input
    }
}

/// Runs an input once more and records its comparisons in the guest's table at
/// `table`. Leaves the VM reset.
pub fn learn(
    vm: &mut Vm,
    table: u64,
    input: &[u8],
    limits: RunLimits,
) -> Result<BTreeSet<Patch>, VmError> {
    vm.write_guest_mem(table, &1u32.to_le_bytes())?;
    inject(vm, input)?;
    vm.run(limits)?;
    let mut bytes = vec![0; HEADER + MAX_RECORDS * RECORD];
    vm.read_guest_mem(table, &mut bytes)?;
    vm.restore_snapshot()?;

    let (header, records) = bytes.split_at(HEADER);
    let count = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let records = records.as_chunks::<RECORD>().0.iter().take(count);
    let compares: BTreeSet<Compare> = records
        .map(|record| {
            let [size, a, b] = std::array::from_fn(|n| {
                u64::from_le_bytes(record.as_chunks().0[n])
            });
            // The guest may have overwritten its table.
            Compare { size: size.clamp(1, 8) as usize, a, b }
        })
        .collect();
    Ok(patches(input, &compares))
}

fn patches(input: &[u8], compares: &BTreeSet<Compare>) -> BTreeSet<Patch> {
    let mut patches = BTreeSet::new();
    // Large values first: they are the hardest to guess.
    for &Compare { size, a, b } in compares.iter().rev() {
        for (old, new) in [(a, b), (b, a)] {
            if old == input.len() as u64 && new < MAX_INPUT as u64 {
                patches.extend([new, new + 1].map(|len| Patch::Resize(len as usize)));
            }
            // The program may have widened a smaller value from the input.
            for width in [1, 2, 4, 8].into_iter().filter(|&width| width <= size).chain([size]) {
                let fits = |value: u64| width == 8 || value >> (8 * width) == 0;
                if !fits(old) || !fits(new) {
                    continue;
                }
                // Next to it, for the comparisons with < and >.
                for new in [new, new.wrapping_add(1), new.wrapping_sub(1)] {
                    for big_endian in [false, true] {
                        let bytes = |value: u64| {
                            let mut bytes = value.to_le_bytes();
                            bytes[width..].fill(0);
                            if big_endian {
                                bytes[..width].reverse();
                            }
                            bytes
                        };
                        let (old, new) = (bytes(old), bytes(new));
                        let places = input.windows(width).enumerate();
                        let places = places.filter(|(_, window)| *window == &old[..width]);
                        for (at, _) in places.take(MAX_PLACES) {
                            if patches.len() >= MAX_PATCHES {
                                return patches;
                            }
                            patches.insert(Patch::Replace { at, len: width, bytes: new });
                        }
                    }
                }
            }
        }
    }
    patches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variants(input: &[u8], compares: &BTreeSet<Compare>) -> Vec<Vec<u8>> {
        patches(input, compares).into_iter().map(|patch| patch.apply(input)).collect()
    }

    #[test]
    fn values_are_replaced_in_either_byte_order() {
        let one = |size, a, b| variants(&[9, 1, 2, 3, 4, 9], &BTreeSet::from([Compare { size, a, b }]));
        assert!(one(4, 0x0403_0201, 0xddcc_bbaa).contains(&vec![9, 0xaa, 0xbb, 0xcc, 0xdd, 9]));
        assert!(one(4, 0xddcc_bbaa, 0x0102_0304).contains(&vec![9, 0xdd, 0xcc, 0xbb, 0xaa, 9]));
        assert!(one(4, 2, 77).contains(&vec![9, 1, 77, 3, 4, 9]));
        assert!(one(4, 2, 77).contains(&vec![9, 1, 78, 3, 4, 9]));
        assert!(one(3, 0x0003_0201, 0x0063_6261).contains(&vec![9, 0x61, 0x62, 0x63, 4, 9]));
        assert_eq!(one(4, 50, 77), Vec::<Vec<u8>>::new());
        assert!(one(8, 6, 7).contains(&vec![9, 1, 2, 3, 4, 9, 0]));
        assert!(one(8, 6, 7).contains(&vec![9, 1, 2, 3, 4, 9, 0, 0]));
        assert!(variants(&[], &BTreeSet::from([Compare { size: 8, a: 2, b: 1 }])).is_empty());
        let many = (0..2000).map(|b| Compare { size: 8, a: 0, b }).collect();
        assert_eq!(variants(&[0; 4096], &many).len(), MAX_PATCHES);
    }
}
