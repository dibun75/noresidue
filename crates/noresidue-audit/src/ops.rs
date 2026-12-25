//! What a mutator can do to the machine.

use crate::image::{self, SLOT};
use crate::registers::{Register, Survey};
use crate::Rng;
use noresidue_guests::asm::{Asm, Size};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    WriteRegister(Register, u64),
    /// `X6..=X30`; the lower ones are scratch for the other operations.
    WriteGpr(u8, u64),
    WriteSimd(u8, u8),
    /// The stack pointer in use, which `MRS` cannot read at EL1.
    WriteSp(u64),
    /// Stores to a page of the data area.
    Store { page: u16, value: u64 },
    /// Replaces the function in a fixed slot, then calls it, so that the new version
    /// reaches the instruction cache.
    PatchCode(u16),
    /// Maps the test address to another page and reads through it, so that the
    /// translation reaches the TLB.
    UseOtherTranslation,
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WriteRegister(register, value) => write!(f, "msr {register}, {value:#x}"),
            Self::WriteGpr(n, value) => write!(f, "mov x{n}, {value:#x}"),
            Self::WriteSp(value) => write!(f, "mov sp, {value:#x}"),
            Self::WriteSimd(n, byte) => write!(f, "movi v{n}.16b, {byte:#x}"),
            Self::Store { page, value } => write!(f, "store {value:#x} to data page {page}"),
            Self::PatchCode(value) => write!(f, "patch and call a function to return {value:#x}"),
            Self::UseOtherTranslation => f.write_str("read through another mapping of an address"),
        }
    }
}

pub(crate) fn random_program(rng: &mut Rng, survey: &Survey) -> Vec<Op> {
    // Every other program dirties a page, and re-protecting that flushes the TLB
    // as a side effect. This one runs from the image and writes nothing.
    if rng.below(32) == 0 {
        return vec![Op::UseOtherTranslation];
    }
    let mut program: Vec<Op> = (0..1 + rng.below(12)).map(|_| random_op(rng, survey)).collect();
    // Registers go last: a bad SCTLR_EL1 or VBAR_EL1 would end the program early.
    program.sort_by_key(|op| matches!(op, Op::WriteRegister(..)));
    program
}

fn random_op(rng: &mut Rng, survey: &Survey) -> Op {
    match rng.below(20) {
        0..=10 if !survey.writable.is_empty() => {
            let (register, bits) = survey.writable[rng.below(survey.writable.len())];
            let mask = match rng.below(3) {
                0 => u64::MAX,
                // One bit at a time hides less behind a crash.
                1 => 1 << (rng.next() % 64),
                _ => rng.next(),
            };
            Op::WriteRegister(register, if bits & mask == 0 { bits } else { bits & mask })
        }
        11..=12 => Op::WriteGpr(6 + rng.below(25) as u8, rng.next() | 1),
        13..=14 => Op::WriteSimd(rng.below(32) as u8, 0x80 | rng.next() as u8),
        15..=16 => Op::PatchCode(2 + rng.below(0xfff0) as u16),
        17 => Op::UseOtherTranslation,
        18 => Op::WriteSp(rng.next() & !15 | 16),
        _ => Op::Store { page: rng.below(image::DATA_PAGES) as u16, value: rng.next() | 1 },
    }
}

pub(crate) fn assemble(program: &[Op]) -> Vec<u8> {
    let mut a = Asm::new();
    for op in program {
        match *op {
            Op::WriteRegister(register, value) => {
                a.mov_imm(1, value);
                a.msr(register.encoding(), 1);
                a.isb();
            }
            Op::WriteGpr(n, value) => a.mov_imm(n, value),
            Op::WriteSp(value) => {
                a.mov_imm(1, value);
                // mov sp, x1
                a.emit(0x9100_003f);
            }
            Op::WriteSimd(n, byte) => a.movi_16b(n, byte),
            Op::Store { page, value } => {
                a.mov_imm(1, image::DATA + u64::from(page) * image::PAGE);
                a.mov_imm(2, value);
                a.str(Size::X, 2, 1, 0);
            }
            Op::PatchCode(value) => {
                a.mov_imm(1, SLOT);
                // movz x0, #value
                a.mov_imm(2, 0xd280_0000 | u64::from(value) << 5);
                a.str(Size::W, 2, 1, 0);
                a.dc_cvau(1);
                a.dsb_ish();
                a.ic_ivau(1);
                a.dsb_ish();
                a.isb();
                a.mov(5, 30);
                a.blr(1);
                a.mov(30, 5);
            }
            Op::UseOtherTranslation => image::read_alias(&mut a, image::OTHER_TABLE),
        }
    }
    a.hvc(1);
    a.finish()
}
