//! Guest programs: built-in, raw binary or ELF.

use crate::lines::Lines;
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, RAM_BASE};
use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

/// A program as the loader needs it.
pub struct Target {
    entry: u64,
    segments: Vec<Segment>,
    /// Address and name of each function, sorted.
    symbols: Vec<(u64, String)>,
    /// Where the shadow of address 0 would be, if built with AddressSanitizer.
    shadow: Option<u64>,
    /// Where `targets/compares.c` records comparisons.
    pub compares: Option<u64>,
    lines: Lines,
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
            symbols: Vec::new(),
            shadow: None,
            compares: None,
            lines: Lines::default(),
        }
    }

    /// The function that holds an instruction, as `name+0x1c`.
    pub fn function_at(&self, pc: u64) -> Option<String> {
        let next = self.symbols.partition_point(|(ipa, _)| *ipa <= pc);
        let (ipa, name) = self.symbols[..next].last()?;
        self.is_code(pc).then(|| format!("{name}+{:#x}", pc - ipa))
    }

    pub fn line_at(&self, pc: u64) -> Option<(&Path, u32)> {
        self.lines.at(pc)
    }

    /// Where an instruction is, in as much detail as the target allows.
    pub fn place(&self, pc: u64) -> String {
        let line = self.line_at(pc).map(|(path, line)| {
            format!("{}:{line}", path.file_name().unwrap_or_default().to_string_lossy())
        });
        match (self.function_at(pc), line) {
            (None, _) => format!("at {pc:#x}"),
            (Some(function), None) => format!("in {function} ({pc:#x})"),
            (Some(function), Some(line)) => {
                let name = function.rsplit_once('+').map_or(&*function, |(name, _)| name);
                format!("in {name}, {line} ({pc:#x})")
            }
        }
    }

    /// The instructions that run whenever the block at `start` does, up to the
    /// next one of the sorted `blocks`. Assumes that calls return.
    pub fn block(&self, start: u64, blocks: &[u64]) -> impl Iterator<Item = u64> + use<'_> {
        let next = blocks[blocks.partition_point(|&ipa| ipa <= start)..].first().copied();
        let code = self.segments.iter().find(|s| {
            s.executable && start >= s.ipa && start - s.ipa < s.bytes.len() as u64
        });
        let mut ended = false;
        let words = code.map_or(&[][..], |s| s.bytes[(start - s.ipa) as usize..].as_chunks().0);
        let pcs = (start..).step_by(4).zip(words);
        pcs.take_while(move |&(pc, word)| {
            let was_ended = ended;
            let word = u32::from_le_bytes(*word);
            // B, BR and RET.
            ended = word & 0xfc00_0000 == 0x1400_0000 || word & 0xff9f_fc1f == 0xd61f_0000
                || word & 0xffff_fc1f == 0xd65f_0000;
            !was_ended && next.is_none_or(|next| pc < next)
        })
        .map(|(pc, _)| pc)
    }

    /// The address whose shadow byte is at `ipa`, rounded down to 8.
    pub fn shadowed(&self, ipa: u64) -> Option<u64> {
        let offset = ipa.checked_sub(self.shadow?)?;
        (offset < 1 << 33).then_some(offset << 3)
    }

    fn is_code(&self, ipa: u64) -> bool {
        self.segments
            .iter()
            .any(|s| s.executable && ipa >= s.ipa && ipa - s.ipa < s.bytes.len() as u64 / 4 * 4)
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
        let field = |at: usize, len: usize| field(file, at, len);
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
        let mut target = Self { segments, entry: field(24, 8)?, ..Self::raw(Vec::new()) };
        // Names only help the reader, so a damaged table is no error.
        target.read_symbols(file);
        target.lines = section(file, b".debug_line").map(Lines::read).unwrap_or_default();
        Some(target)
    }

    fn read_symbols(&mut self, file: &[u8]) -> Option<()> {
        const SYMTAB: u64 = 2;
        const FUNCTION: u8 = 2;
        const UNTYPED: u8 = 0;
        let field = |at: usize, len: usize| field(file, at, len);
        let (table, size, count) = (field(40, 8)? as usize, field(58, 2)? as usize, field(60, 2)?);
        let section = |n: u64| table.checked_add(size.checked_mul(n as usize)?);
        let symtab = (0..count).filter_map(section).find(|&s| field(s + 4, 4) == Some(SYMTAB))?;
        let contents = |s: usize| {
            let (offset, len) = (field(s + 24, 8)? as usize, field(s + 32, 8)? as usize);
            file.get(offset..offset.checked_add(len)?)
        };
        let names = contents(section(field(symtab + 40, 4)?)?)?;
        for symbol in contents(symtab)?.as_chunks::<24>().0 {
            let name = names.get(self::field(symbol, 0, 4)? as usize..)?;
            let name = name.split(|&byte| byte == 0).next()?;
            let name = String::from_utf8_lossy(name).into_owned();
            let ipa = self::field(symbol, 8, 8)?;
            match name.as_str() {
                "__asan_shadow_offset" => self.shadow = Some(ipa),
                "noresidue_compares" => self.compares = Some(ipa),
                _ => {}
            }
            // `$x` and `$d` only mark where code and data begin.
            let is_label = matches!(symbol[4] & 0xf, FUNCTION | UNTYPED);
            if is_label && self.is_code(ipa) && !name.is_empty() && !name.starts_with('$') {
                self.symbols.push((ipa, name));
            }
        }
        self.symbols.sort();
        Some(())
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
                let how = crate::triage::describe(&exit);
                return Err(format!("the target must request a snapshot first: {how}").into());
            }
        }
        Ok(vm)
    }

    /// The start of every block that a direct branch in executable code leads
    /// to: its target, and for a conditional one also the next instruction.
    pub fn blocks(&self) -> Vec<u64> {
        let mut blocks = BTreeSet::new();
        for segment in self.segments.iter().filter(|s| s.executable) {
            for (n, word) in segment.bytes.as_chunks().0.iter().enumerate() {
                let pc = segment.ipa + n as u64 * 4;
                let word = u32::from_le_bytes(*word);
                let Some((offset, conditional)) = branch(word) else { continue };
                blocks.insert(pc.wrapping_add_signed(offset));
                if conditional {
                    blocks.insert(pc + 4);
                }
            }
        }
        blocks.into_iter().filter(|&ipa| self.is_code(ipa)).collect()
    }
}

/// The contents of the ELF section with this name.
fn section<'a>(file: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let (table, size) = (field(file, 40, 8)? as usize, field(file, 58, 2)? as usize);
    let contents = |n: u64| {
        let header = table.checked_add(size.checked_mul(n as usize)?)?;
        let offset = field(file, header + 24, 8)? as usize;
        let len = field(file, header + 32, 8)? as usize;
        Some((header, file.get(offset..offset.checked_add(len)?)?))
    };
    let names = contents(field(file, 62, 2)?)?.1;
    (0..field(file, 60, 2)?).filter_map(contents).find_map(|(header, contents)| {
        let rest = names.get(field(file, header, 4)? as usize..)?.strip_prefix(name)?;
        (rest.first() == Some(&0)).then_some(contents)
    })
}

/// A little-endian number of up to 8 bytes.
fn field(file: &[u8], at: usize, len: usize) -> Option<u64> {
    let bytes = file.get(at..at.checked_add(len)?)?;
    Some(bytes.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte)))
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

    #[test]
    fn functions_have_names() {
        let mut file = elf(&[0; 32], true);
        let names = file.len();
        file.extend(b"\0first\0second\0$x\0__asan_shadow_offset\0");
        let symbols = file.len();
        let code = RAM_BASE + 0x4000;
        let shadow = 0x38dc_0000;
        let all = [(7u32, 2u8, code + 16), (1, 0, code), (14, 0, code + 20), (17, 0, shadow)];
        for (name, kind, ipa) in all {
            file.extend(name.to_le_bytes());
            file.extend([kind, 0, 1, 0]);
            file.extend(ipa.to_le_bytes());
            file.extend([0; 8]);
        }
        let sections = file.len();
        for (kind, start, end, link) in [(3u32, names, symbols, 0u32), (2, symbols, sections, 0)] {
            let mut section = [0; 64];
            section[4..8].copy_from_slice(&kind.to_le_bytes());
            section[24..32].copy_from_slice(&(start as u64).to_le_bytes());
            section[32..40].copy_from_slice(&((end - start) as u64).to_le_bytes());
            section[40..44].copy_from_slice(&link.to_le_bytes());
            file.extend(section);
        }
        file[40..48].copy_from_slice(&(sections as u64).to_le_bytes());
        file[58..62].copy_from_slice(&[64, 0, 2, 0]);

        let target = Target::elf(&file).unwrap();
        assert_eq!(target.function_at(code + 12).unwrap(), "first+0xc");
        assert_eq!(target.function_at(code + 28).unwrap(), "second+0xc");
        assert_eq!(target.function_at(code - 4), None);
        assert_eq!(target.function_at(code + 32), None);
        assert_eq!(target.shadowed(shadow + 2), Some(16));
        for len in 120 + 32..file.len() {
            assert!(Target::elf(&file[..len]).is_some());
        }
    }
}
