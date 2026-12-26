//! Which line of source each instruction comes from: the line table of DWARF 4,
//! which `targets/build.sh` asks the compiler for.

use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Lines {
    files: Vec<PathBuf>,
    /// Sorted by address. Each row holds up to the next one.
    rows: Vec<Row>,
}

#[derive(Clone, Copy)]
struct Row {
    ipa: u64,
    file: usize,
    /// 0 if no line is to blame.
    line: u32,
}

/// Reads from the front of a slice. `None` means that the table is damaged.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self, len: usize) -> Option<u64> {
        Some(self.take(len)?.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    /// LEB128, and how many bits it had.
    fn leb(&mut self) -> Option<(u64, u32)> {
        let (mut value, mut bits) = (0, 0);
        loop {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f).checked_shl(bits)?;
            bits += 7;
            if byte & 0x80 == 0 {
                return Some((value, bits));
            }
        }
    }

    fn unsigned(&mut self) -> Option<u64> {
        self.leb().map(|(value, _)| value)
    }

    fn signed(&mut self) -> Option<i64> {
        let (value, bits) = self.leb()?;
        let unused = 64u32.saturating_sub(bits);
        Some((value << unused) as i64 >> unused)
    }

    /// `None` for the empty one, which ends a list.
    fn string(&mut self) -> Option<Option<&'a str>> {
        let len = self.0.iter().position(|&byte| byte == 0)?;
        let string = std::str::from_utf8(self.take(len + 1)?.split_last()?.1).ok()?;
        Some((!string.is_empty()).then_some(string))
    }
}

impl Lines {
    /// Reads `.debug_line`, as far as it makes sense.
    pub fn read(section: &[u8]) -> Self {
        let mut lines = Self::default();
        let mut section = Reader(section);
        while let Some(unit) = section.number(4).and_then(|len| section.take(len as usize)) {
            // Other versions of the table are skipped.
            let _ = lines.read_unit(Reader(unit));
        }
        // An end and a start may share an address, and then the start counts.
        lines.rows.sort_by_key(|row| (row.ipa, row.line != 0));
        lines
    }

    fn read_unit(&mut self, mut unit: Reader) -> Option<()> {
        if unit.number(2)? != 4 {
            return None;
        }
        let header_len = unit.number(4)? as usize;
        let mut header = Reader(unit.take(header_len)?);
        let step = header.number(1)?;
        header.take(2)?;
        let line_base = i64::from(header.byte()? as i8);
        let line_range = header.byte().filter(|&range| range != 0)?;
        let first_special = header.byte()?;
        let operands = header.take(usize::from(first_special.checked_sub(1)?))?;
        let mut dirs = vec![PathBuf::new()];
        while let Some(dir) = header.string()? {
            dirs.push(dir.into());
        }
        // File numbers start at 1.
        let mut files = vec![usize::MAX];
        while let Some(name) = header.string()? {
            let path = dirs.get(header.unsigned()? as usize)?.join(name);
            header.unsigned()?;
            header.unsigned()?;
            files.push(self.file(path));
        }

        let start = Row { ipa: 0, file: 1, line: 1 };
        let mut now = start;
        while let Some(opcode) = unit.byte() {
            let mut emit = false;
            if opcode >= first_special {
                let special = opcode - first_special;
                now.ipa = now.ipa.wrapping_add(u64::from(special / line_range) * step);
                let lines = line_base + i64::from(special % line_range);
                now.line = now.line.wrapping_add_signed(lines as i32);
                emit = true;
            } else {
                match opcode {
                    0 => {
                        let len = unit.unsigned()? as usize;
                        let mut extended = Reader(unit.take(len)?);
                        match extended.byte()? {
                            1 => {
                                self.rows.push(Row { ipa: now.ipa, file: 0, line: 0 });
                                now = start;
                            }
                            2 => now.ipa = extended.number(8)?,
                            _ => {}
                        }
                    }
                    1 => emit = true,
                    2 => now.ipa = now.ipa.wrapping_add(unit.unsigned()?.wrapping_mul(step)),
                    3 => now.line = now.line.wrapping_add_signed(unit.signed()? as i32),
                    4 => now.file = unit.unsigned()? as usize,
                    8 => {
                        let special = u64::from((255 - first_special) / line_range);
                        now.ipa = now.ipa.wrapping_add(special * step);
                    }
                    9 => now.ipa = now.ipa.wrapping_add(unit.number(2)?),
                    _ => {
                        for _ in 0..operands[usize::from(opcode) - 1] {
                            unit.unsigned()?;
                        }
                    }
                }
            }
            if emit {
                self.rows.push(Row { file: *files.get(now.file)?, ..now });
            }
        }
        Some(())
    }

    /// The index of a path in `files`.
    fn file(&mut self, path: PathBuf) -> usize {
        self.files.iter().position(|known| *known == path).unwrap_or_else(|| {
            self.files.push(path);
            self.files.len() - 1
        })
    }

    pub fn at(&self, pc: u64) -> Option<(&Path, u32)> {
        let next = self.rows.partition_point(|row| row.ipa <= pc);
        let row = self.rows[..next].last().filter(|row| row.line != 0)?;
        Some((&self.files[row.file], row.line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Vec<u8> {
        let mut header = vec![4, 1, 1, 0xfb, 14, 13, 0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1];
        header.extend(b"/src\0\0a.c\0\x01\0\0b.h\0\x01\0\0\0");
        let mut unit = vec![4, 0];
        unit.extend((header.len() as u32).to_le_bytes());
        unit.extend(header);
        unit.extend([0, 9, 2, 0, 0, 1, 0x40, 0, 0, 0, 0]); // address 0x40010000
        unit.extend([3, 9, 1]); // line 10
        unit.extend([13 + 5 + 14 + 2]); // 1 instruction and 2 lines on
        unit.extend([4, 2, 3, 0x7b, 2, 1, 1]); // b.h, 5 lines back, 1 instruction on
        unit.extend([2, 2, 0, 1, 1]); // ends 2 instructions on
        let mut section = (unit.len() as u32).to_le_bytes().to_vec();
        section.extend(unit);
        section
    }

    #[test]
    fn instructions_have_lines() {
        let lines = Lines::read(&table());
        let at = |pc| lines.at(pc).map(|(path, line)| (path.to_str().unwrap(), line));
        assert_eq!(at(0x4000_fffc), None);
        assert_eq!(at(0x4001_0000), Some(("/src/a.c", 10)));
        assert_eq!(at(0x4001_0004), Some(("/src/a.c", 12)));
        assert_eq!(at(0x4001_0008), Some(("/src/b.h", 7)));
        assert_eq!(at(0x4001_000c), Some(("/src/b.h", 7)));
        assert_eq!(at(0x4001_0010), None);
    }

    #[test]
    fn damaged_tables_are_harmless() {
        let table = table();
        for len in 0..table.len() {
            Lines::read(&table[..len]);
            for value in [0, 0x7f, 0xff] {
                let mut damaged = table.clone();
                damaged[len] = value;
                Lines::read(&damaged).at(0x4001_0004);
            }
        }
    }
}
