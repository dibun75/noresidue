//! Guest programs: built-in, raw binary or ELF.

use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, RAM_BASE};
use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

/// A program as the loader needs it.
pub struct Target {
    entry: u64,
    segments: Vec<Segment>,
}

struct Segment {
    ipa: u64,
    bytes: Vec<u8>,
    executable: bool,
}

impl Target {
    /// Machine code loaded and entered at [`RAM_BASE`].
    pub fn raw(code: Vec<u8>) -> Self {
        Self {
            entry: RAM_BASE,
            segments: vec![Segment { ipa: RAM_BASE, bytes: code, executable: true }],
        }
    }

    /// Reads a statically linked AArch64 ELF, or anything else as raw code.
    pub fn read(path: &Path) -> Result<Self, Box<dyn Error>> {
        let file = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
        if !file.starts_with(b"\x7fELF") {
            return Ok(Self::raw(file));
        }
        Self::elf(&file).ok_or_else(|| {
            format!("{}: not a complete, statically linked AArch64 ELF", path.display()).into()
        })
    }

    fn elf(file: &[u8]) -> Option<Self> {
        const EXEC: u64 = 2;
        const AARCH64: u64 = 183;
        const LOAD: u64 = 1;
        let field = |at: usize, len: usize| {
            let bytes = file.get(at..at.checked_add(len)?)?;
            Some(bytes.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte)))
        };
        // 64-bit, little-endian.
        if field(4, 2)? != 0x0102 || field(16, 2)? != EXEC || field(18, 2)? != AARCH64 {
            return None;
        }
        let (table, entry_size, entries) = (field(32, 8)? as usize, field(54, 2)?, field(56, 2)?);
        let mut segments = Vec::new();
        for n in 0..entries {
            let header = table.checked_add((n * entry_size) as usize)?;
            if field(header, 4)? != LOAD {
                continue;
            }
            // RAM starts out as zeros, so only the bytes in the file matter.
            let (offset, len) = (field(header + 8, 8)? as usize, field(header + 32, 8)? as usize);
            segments.push(Segment {
                ipa: field(header + 24, 8)?,
                bytes: file.get(offset..offset.checked_add(len)?)?.to_vec(),
                executable: field(header + 4, 4)? & 1 != 0,
            });
        }
        Some(Self { entry: field(24, 8)?, segments })
    }

    /// A new VM with the program loaded.
    pub fn load(&self, config: VmConfig) -> Result<Vm, Box<dyn Error>> {
        let mut vm = Vm::new(config)?;
        for segment in &self.segments {
            vm.write_guest_mem(segment.ipa, &segment.bytes)?;
        }
        vm.set_pc(self.entry)?;
        Ok(vm)
    }

    /// [`load`](Self::load), then runs up to the program's snapshot request.
    pub fn boot(&self, config: VmConfig, limits: RunLimits) -> Result<Vm, Box<dyn Error>> {
        let mut vm = self.load(config)?;
        match vm.run(limits)? {
            ExitReason::SnapshotRequested => vm.take_snapshot()?,
            exit => {
                let how = crate::fuzz::describe(&exit);
                return Err(format!("the target must request a snapshot first: {how}").into());
            }
        }
        Ok(vm)
    }

    /// The start of every block that a direct branch in executable code leads
    /// to: its target, and for a conditional one also the next instruction.
    pub fn blocks(&self) -> Vec<u64> {
        let code: Vec<_> = self.segments.iter().filter(|s| s.executable).collect();
        let is_code = |ipa: u64| {
            code.iter().any(|s| ipa >= s.ipa && ipa - s.ipa < s.bytes.len() as u64 / 4 * 4)
        };
        let mut blocks = BTreeSet::new();
        for segment in &code {
            for (n, word) in segment.bytes.chunks_exact(4).enumerate() {
                let pc = segment.ipa + n as u64 * 4;
                let word = u32::from_le_bytes(word.try_into().unwrap());
                let Some((offset, conditional)) = branch(word) else { continue };
                blocks.insert(pc.wrapping_add_signed(offset));
                if conditional {
                    blocks.insert(pc + 4);
                }
            }
        }
        blocks.into_iter().filter(|&ipa| is_code(ipa)).collect()
    }
}

/// The offset of a direct branch, and whether it is conditional.
fn branch(word: u32) -> Option<(i64, bool)> {
    let offset =
        |low: u32, bits: u32| i64::from((word << (32 - bits - low)) as i32 >> (32 - bits)) * 4;
    if word & 0x7c00_0000 == 0x1400_0000 {
        Some((offset(0, 26), false)) // B, BL
    } else if word & 0xff00_0010 == 0x5400_0000 || word & 0x7e00_0000 == 0x3400_0000 {
        Some((offset(5, 19), true)) // B.cond, CBZ, CBNZ
    } else if word & 0x7e00_0000 == 0x3600_0000 {
        Some((offset(5, 14), true)) // TBZ, TBNZ
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_decode() {
        assert_eq!(branch(0x1400_0002), Some((8, false))); // b +8
        assert_eq!(branch(0x97ff_ffff), Some((-4, false))); // bl -4
        assert_eq!(branch(0x54ff_ffe1), Some((-4, true))); // b.ne -4
        assert_eq!(branch(0xb400_0060), Some((12, true))); // cbz x0, +12
        assert_eq!(branch(0x3707_ffe0), Some((-4, true))); // tbnz w0, #0, -4
        assert_eq!(branch(0xd65f_03c0), None); // ret
        assert_eq!(branch(0xd61f_0000), None); // br x0
    }

    fn elf(code: &[u8], executable: bool) -> Vec<u8> {
        let mut file = vec![0; 120];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(16, &[2, 0, 183, 0]);
        put(24, &(RAM_BASE + 0x4004).to_le_bytes());
        put(32, &64u64.to_le_bytes());
        put(54, &[56, 0, 1, 0]);
        put(64, &[1, 0, 0, 0, 4 + executable as u8]);
        put(72, &120u64.to_le_bytes());
        put(88, &(RAM_BASE + 0x4000).to_le_bytes());
        put(96, &(code.len() as u64).to_le_bytes());
        file.extend(code);
        file
    }

    #[test]
    fn elf_files_load_and_run() {
        // udf; hvc #2; b +4; hvc #1
        let code = [0, 0xd400_0042, 0x1400_0001, 0xd400_0022u32].map(u32::to_le_bytes);
        let file = elf(code.as_flattened(), true);
        let target = Target::elf(&file).unwrap();
        assert_eq!(target.blocks(), [RAM_BASE + 0x400c]);
        let limits = RunLimits { max_exits: 10, timeout: std::time::Duration::from_secs(1) };
        let mut vm = target.boot(VmConfig::default(), limits).unwrap();
        vm.set_coverage_points(&target.blocks()).unwrap();
        for covered in [vec![RAM_BASE + 0x400c], vec![]] {
            assert!(matches!(vm.run(limits), Ok(ExitReason::Halted { .. })));
            assert_eq!(vm.take_new_coverage(), covered);
            vm.restore_snapshot().unwrap();
            assert!(vm.verify_ram_matches_snapshot());
        }
        assert!(Target::elf(&elf(code.as_flattened(), false)).unwrap().blocks().is_empty());
        for len in 0..file.len() {
            assert!(Target::elf(&file[..len]).is_none(), "{len}");
        }
    }
}
