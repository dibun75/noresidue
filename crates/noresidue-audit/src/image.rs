//! The guest memory image, and the probe that reports what it can see.

use crate::ops::{assemble, Op};
use crate::registers::{host_owned, Register, Survey};
use crate::subject::{Stop, Subject};
use crate::{Difference, Result, RAM_SIZE};
use noresidue_core::{PAGE_SIZE, RAM_BASE};
use noresidue_guests::asm::{Asm, Size, SysReg, XZR};

pub(crate) const PAGE: u64 = PAGE_SIZE as u64;
const PROBE: u64 = RAM_BASE + 0x1_0000;
/// A function that returns [`SLOT_VALUE`].
pub(crate) const SLOT: u64 = RAM_BASE + 0x8_0000;
const SLOT_VALUE: u16 = 1;
/// Translation tables that map [`ALIAS`] to two different pages.
const TABLE: u64 = RAM_BASE + 0x9_0000;
pub(crate) const OTHER_TABLE: u64 = RAM_BASE + 0xa_0000;
pub(crate) const MUTATOR: u64 = RAM_BASE + 0x10_0000;
/// The program `[Op::UseOtherTranslation]`, for running it without writing RAM.
pub(crate) const QUIET: u64 = RAM_BASE + 0xb_0000;
/// Reads the alias and reports it in `X0`. The first store to a page changes its
/// protection, which flushes the TLB, so this probe does not store.
const QUIET_PROBE: u64 = QUIET + 0x1000;
/// Where the probe leaves its findings.
const REPORT: u64 = RAM_BASE + 0x18_0000;
pub(crate) const DATA: u64 = RAM_BASE + 0x20_0000;
pub(crate) const DATA_PAGES: usize = 64;
/// 32 MiB blocks: RAM fits in the first after `RAM_BASE`, so the two targets of
/// the alias differ in a level 3 page.
const ALIAS: u64 = 0x8000_0000;
const TARGETS: [(u64, u64); 2] = [(DATA + 65 * PAGE, 0xaa), (DATA + 66 * PAGE, 0xbb)];

/// Everything the probe saw.
pub(crate) struct View {
    stop: Stop,
    labels: Vec<String>,
    values: Vec<u64>,
    idle: [u64; 32],
    ram: Vec<u8>,
}

impl View {
    pub fn differences(&self, expected: &Self) -> Vec<Difference> {
        if self.stop != expected.stop {
            return vec![Difference {
                what: "the probe's exit".into(),
                expected: format!("{:?}", expected.stop),
                found: format!("{:?}", self.stop),
            }];
        }
        let pairs = self.labels.iter().zip(expected.values.iter().zip(&self.values));
        pairs.filter(|(_, (a, b))| a != b).map(|(what, (a, b))| hex(what.clone(), *a, *b)).collect()
    }
}

fn hex(what: String, expected: u64, found: u64) -> Difference {
    Difference { what, expected: format!("{expected:#x}"), found: format!("{found:#x}") }
}

pub(crate) struct Image {
    ram: Vec<u8>,
    labels: Vec<String>,
}

impl Image {
    pub fn new(survey: &Survey) -> Self {
        let mut ram = vec![0; RAM_SIZE];
        let mut put = |ipa: u64, bytes: &[u8]| {
            let at = (ipa - RAM_BASE) as usize;
            ram[at..at + bytes.len()].copy_from_slice(bytes);
        };
        put(RAM_BASE, &setup());
        let (probe, labels) = probe(&survey.readable);
        assert!(probe.len() as u64 <= SLOT - PROBE, "the probe does not fit");
        put(PROBE, &probe);
        let mut slot = Asm::new();
        slot.movz(0, SLOT_VALUE, 0);
        slot.ret();
        put(SLOT, &slot.finish());
        let mut a = Asm::new();
        read_alias(&mut a, TABLE);
        a.mov(0, 3);
        a.hvc(1);
        put(QUIET_PROBE, &a.finish());
        put(QUIET, &assemble(&[Op::UseOtherTranslation]));
        for (table, (target, value)) in [TABLE, OTHER_TABLE].into_iter().zip(TARGETS) {
            // Each root is followed by its level 2 and level 3 tables.
            let (level2, level3) = (table + PAGE, table + 2 * PAGE);
            put(target, &value.to_le_bytes());
            put(table + 8, &(RAM_BASE | NORMAL | 1).to_le_bytes());
            put(table + 16, &(level2 | 3).to_le_bytes());
            put(level2, &(level3 | 3).to_le_bytes());
            put(level3, &(target | NORMAL | 3).to_le_bytes());
        }
        Self { ram, labels }
    }

    /// A new VM with the snapshot taken, in which no mutator has run.
    pub fn boot<S: Subject>(&self, create: &mut impl FnMut() -> Result<S>) -> Result<S> {
        let mut vm = create()?;
        vm.write(RAM_BASE, &self.ram)?;
        match vm.run(RAM_BASE)? {
            Stop::Halted(_) => {}
            stop => return Err(format!("the setup guest stopped with {stop:?}").into()),
        }
        vm.snapshot()?;
        Ok(vm)
    }

    pub fn probe<S: Subject>(&self, vm: &mut S) -> Result<View> {
        let idle = vm.registers()?;
        let mut ram = vec![0; RAM_SIZE];
        vm.read(RAM_BASE, &mut ram)?;
        let stop = vm.run(PROBE)?;
        let mut bytes = vec![0; self.labels.len() * 8];
        vm.read(REPORT, &mut bytes)?;
        let words = bytes.chunks_exact(8);
        let values = words.map(|w| u64::from_le_bytes(w.try_into().unwrap())).collect();
        Ok(View { stop, labels: self.labels.clone(), values, idle, ram })
    }

    /// The part of the probe that a store would spoil.
    pub fn probe_quietly<S: Subject>(&self, vm: &mut S) -> Result<Vec<Difference>> {
        let expected = Stop::Halted(TARGETS[0].1);
        let found = vm.run(QUIET_PROBE)?;
        if found == expected {
            return Ok(Vec::new());
        }
        Ok(vec![Difference {
            what: TLB.into(),
            expected: format!("{expected:x?}"),
            found: format!("{found:x?}"),
        }])
    }

    /// Compares what the host can see before the probe runs: RAM, `X0..X30`, `PC`.
    pub fn compare_idle<S: Subject>(&self, vm: &mut S, expected: &View) -> Result<Vec<Difference>> {
        let mut differences = Vec::new();
        for (n, (&a, b)) in expected.idle.iter().zip(vm.registers()?).enumerate() {
            if a != b {
                let what = if n == 31 { "PC".into() } else { format!("X{n}") };
                differences.push(hex(what, a, b));
            }
        }
        let mut ram = vec![0; RAM_SIZE];
        vm.read(RAM_BASE, &mut ram)?;
        if ram != expected.ram {
            let pages = ram.chunks(PAGE_SIZE).zip(expected.ram.chunks(PAGE_SIZE));
            let changed = pages.enumerate().filter(|(_, (a, b))| a != b).map(|(n, _)| n);
            for page in changed {
                differences.push(Difference {
                    what: format!("RAM page at {:#x}", RAM_BASE + page as u64 * PAGE),
                    expected: "the snapshot".into(),
                    found: "other bytes".into(),
                });
            }
        }
        Ok(differences)
    }
}

/// Gives registers values worth restoring, so that a reset to zero shows too.
pub(crate) fn setup() -> Vec<u8> {
    let mut a = Asm::new();
    a.mov_imm(1, 3 << 20);
    a.msr(SysReg::CPACR_EL1, 1);
    a.isb();
    for n in 0..32 {
        a.movi_16b(n, n + 1);
    }
    for n in 1..31 {
        a.mov_imm(n, 0x1000 + u64::from(n));
    }
    a.mov_imm(1, 9 << 28);
    a.msr(SysReg::new(3, 3, 4, 2, 0), 1);
    a.mov_imm(1, 0x1001);
    a.mov_imm(0, 0x1000);
    // mov sp, x1
    a.emit(0x9100_003f);
    a.hvc(1);
    a.finish()
}

/// Builds the probe and the label of each word it reports. It uses no register
/// that it has not set, and reads each kind of state before disturbing it.
fn probe(readable: &[Register]) -> (Vec<u8>, Vec<String>) {
    let mut a = Asm::new();
    let mut labels = Vec::new();
    a.mov_imm(9, REPORT);
    let store = |a: &mut Asm, labels: &mut Vec<String>, what: String| {
        a.str(Size::X, 0, 9, labels.len() as u32 * 8);
        labels.push(what);
    };
    for &register in readable {
        let ignored = host_owned(register);
        if ignored == u64::MAX {
            continue;
        }
        a.mrs(0, register.encoding());
        if ignored != 0 {
            a.mov_imm(1, ignored);
            // bic x0, x0, x1
            a.emit(0x8a21_0000);
        }
        store(&mut a, &mut labels, register.to_string());
    }
    // mov x0, sp
    a.emit(0x9100_03e0);
    store(&mut a, &mut labels, "SP".into());
    if labels.len() % 2 == 1 {
        a.mov(0, XZR);
        store(&mut a, &mut labels, "padding".into());
    }
    for q in 0..32 {
        // str q<q>, [x9, #offset]
        a.emit(0x3d80_0000 | (labels.len() as u32 / 2) << 10 | 9 << 5 | q);
        labels.extend([format!("Q{q} (low half)"), format!("Q{q} (high half)")]);
    }
    a.mov_imm(1, SLOT);
    a.blr(1);
    store(&mut a, &mut labels, "the result of a function (instruction cache)".into());
    read_alias(&mut a, TABLE);
    a.mov(0, 3);
    store(&mut a, &mut labels, TLB.into());
    a.mov(0, XZR);
    a.hvc(1);
    (a.finish(), labels)
}

const TLB: &str = "memory behind a virtual address (TLB)";

/// Access flag, inner shareable, attribute index 0.
const NORMAL: u64 = 1 << 10 | 3 << 8;

/// Turns the MMU on with `table`, loads from [`ALIAS`] into `X3` and turns the
/// MMU off again. It deliberately leaves out the TLB invalidation that real code
/// needs, so an old translation is used if there is one.
pub(crate) fn read_alias(a: &mut Asm, table: u64) {
    // 4 GiB of address space from TTBR0, write-back walks, TTBR1 off, 36-bit PA.
    const TCR: u64 = 32 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 23 | 1 << 32;
    for (register, value) in [
        (SysReg::TTBR0_EL1, table),
        (SysReg::MAIR_EL1, 0xff),
        (SysReg::TCR_EL1, TCR),
    ] {
        a.mov_imm(1, value);
        a.msr(register, 1);
    }
    a.isb();
    a.mrs(2, SysReg::SCTLR_EL1);
    a.mov_imm(3, 0x1005);
    a.orr(4, 2, 3);
    a.msr(SysReg::SCTLR_EL1, 4);
    a.isb();
    a.mov_imm(1, ALIAS);
    a.ldr(Size::X, 3, 1, 0);
    a.msr(SysReg::SCTLR_EL1, 2);
    a.isb();
}
