//! Finding out which system registers this CPU lets a guest read and write.

use crate::subject::{Stop, Subject};
use crate::{image, Result};
use noresidue_guests::asm::{Asm, SysReg};
use std::fmt;

/// A system register by its `MRS`/`MSR` encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Register(u16);

impl Register {
    /// From an `hv_sys_reg_t`.
    #[cfg(feature = "sabotage")]
    pub(crate) fn from_encoding(encoding: u16) -> Self {
        Self(encoding & 0x7fff)
    }

    fn fields(self) -> (u32, u32, u32, u32, u32) {
        let e = u32::from(self.0);
        (2 + (e >> 14 & 1), e >> 11 & 7, e >> 7 & 15, e >> 3 & 15, e & 7)
    }

    pub fn encoding(self) -> SysReg {
        let (op0, op1, crn, crm, op2) = self.fields();
        SysReg::new(op0, op1, crn, crm, op2)
    }
}

impl fmt::Display for Register {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match name(*self) {
            Some(name) => f.write_str(&name),
            None => {
                let (op0, op1, crn, crm, op2) = self.fields();
                write!(f, "S{op0}_{op1}_C{crn}_C{crm}_{op2}")
            }
        }
    }
}

/// The architectural name, for the registers a guest can usually write.
pub fn name(register: Register) -> Option<String> {
    let fixed = match register.fields() {
        (2, 0, 0, n, op2 @ 4..=7) => {
            let kind = ["DBGBVR", "DBGBCR", "DBGWVR", "DBGWCR"][op2 as usize - 4];
            return Some(format!("{kind}{n}_EL1"));
        }
        (3, 0, 2, crm @ 1..=3, op2) => {
            let key = match (crm, op2 / 2) {
                (1, 0) => "APIA",
                (1, 1) => "APIB",
                (2, 0) => "APDA",
                (2, 1) => "APDB",
                (3, 0) => "APGA",
                _ => return None,
            };
            return Some(format!("{key}Key{}_EL1", ["Lo", "Hi"][op2 as usize % 2]));
        }
        (2, 0, 0, 2, 0) => "MDCCINT_EL1",
        (2, 0, 0, 2, 2) => "MDSCR_EL1",
        (2, 3, 0, 1, 0) => "MDCCSR_EL0",
        (3, 0, 1, 0, 0) => "SCTLR_EL1",
        (3, 0, 1, 0, 1) => "ACTLR_EL1",
        (3, 0, 1, 0, 2) => "CPACR_EL1",
        (3, 0, 2, 0, 0) => "TTBR0_EL1",
        (3, 0, 2, 0, 1) => "TTBR1_EL1",
        (3, 0, 2, 0, 2) => "TCR_EL1",
        (3, 1, 0, 0, 0) => "CCSIDR_EL1",
        (3, 0, 4, 0, 0) => "SPSR_EL1",
        (3, 0, 4, 0, 1) => "ELR_EL1",
        (3, 0, 4, 1, 0) => "SP_EL0",
        (3, 0, 4, 2, 0) => "SPSel",
        (3, 0, 4, 2, 3) => "PAN",
        (3, 0, 4, 2, 4) => "UAO",
        (3, 0, 5, 1, 0) => "AFSR0_EL1",
        (3, 0, 5, 1, 1) => "AFSR1_EL1",
        (3, 0, 5, 2, 0) => "ESR_EL1",
        (3, 0, 6, 0, 0) => "FAR_EL1",
        (3, 0, 7, 4, 0) => "PAR_EL1",
        (3, 0, 10, 2, 0) => "MAIR_EL1",
        (3, 0, 10, 3, 0) => "AMAIR_EL1",
        (3, 0, 12, 0, 0) => "VBAR_EL1",
        (3, 0, 13, 0, 1) => "CONTEXTIDR_EL1",
        (3, 0, 13, 0, 4) => "TPIDR_EL1",
        (3, 0, 14, 1, 0) => "CNTKCTL_EL1",
        (3, 2, 0, 0, 0) => "CSSELR_EL1",
        (3, 3, 4, 2, 0) => "NZCV",
        (3, 3, 4, 2, 1) => "DAIF",
        (3, 3, 4, 2, 5) => "DIT",
        (3, 3, 4, 2, 6) => "SSBS",
        (3, 3, 4, 4, 0) => "FPCR",
        (3, 3, 4, 4, 1) => "FPSR",
        (3, 3, 13, 0, 2) => "TPIDR_EL0",
        (3, 3, 13, 0, 3) => "TPIDRRO_EL0",
        (3, 3, 14, 0, 2) => "CNTVCT_EL0",
        (3, 3, 14, 3, 0) => "CNTV_TVAL_EL0",
        (3, 3, 14, 3, 1) => "CNTV_CTL_EL0",
        (3, 3, 14, 3, 2) => "CNTV_CVAL_EL0",
        _ => return None,
    };
    Some(fixed.into())
}

/// The bits that say something about the physical machine and not about the VM:
/// time, and what differs between cores. A guest cannot set them.
pub(crate) fn host_owned(register: Register) -> u64 {
    match register.fields() {
        // CCSIDR_EL1: the cache sizes of performance and efficiency cores differ.
        (3, 1, 0, 0, 0) => u64::MAX,
        // CNT{P,V}CT{,SS}_EL0 and the timers' CNT{P,V}_TVAL_EL0.
        (3, 3, 14, 0, 1 | 2 | 5 | 6) | (3, 3, 14, 2 | 3, 0) => u64::MAX,
        // {TXfull, RXfull} in MDSCR_EL1 and MDCCSR_EL0: the core's debug
        // communication channel.
        (2, 0, 0, 2, 2) | (2, 3, 0, 1, 0) => 3 << 29,
        _ => 0,
    }
}

/// The registers of this CPU, as a guest sees them.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    /// Readable, with the same value every time.
    pub readable: Vec<Register>,
    /// Readable and writable, with the bits that were seen to change.
    pub writable: Vec<(Register, u64)>,
    /// Counters and the like.
    pub unstable: Vec<Register>,
}

impl Survey {
    /// Whether a guest can change the register with this `MRS` encoding. That is
    /// also its `hv_sys_reg_t`.
    pub fn can_write(&self, encoding: u16) -> bool {
        self.writable.iter().any(|(register, _)| register.0 | 1 << 15 == encoding)
    }
}

/// Tries all 32,768 encodings with `op0` 2 or 3, except `CRn` 11 and 15 of
/// `op0 = 3`. Those are implementation defined, and writing to undocumented
/// registers of a machine in use is not safe.
pub(crate) fn survey<S: Subject>(create: &mut impl FnMut() -> Result<S>) -> Result<Survey> {
    let mut vm = create()?;
    // FPCR and FPSR are only accessible with floating point on.
    vm.write(image::MUTATOR, &image::setup())?;
    vm.run(image::MUTATOR)?;
    vm.snapshot()?;
    let mut survey = Survey::default();
    for register in (0..1 << 15).map(Register) {
        let (op0, _, crn, ..) = register.fields();
        if op0 == 3 && (crn == 11 || crn == 15) {
            continue;
        }
        if host_owned(register) == u64::MAX {
            continue;
        }
        let Some(value) = access(&mut vm, register, None)?.0 else { continue };
        let again = access(&mut vm, register, None)?.0.unwrap_or(!value);
        if (again ^ value) & !host_owned(register) != 0 {
            survey.unstable.push(register);
            continue;
        }
        survey.readable.push(register);
        let mut bits = 0;
        for flip in [1, 2, 0x5555_5555_5555_5555, 0xaaaa_aaaa_aaaa_aaaa, u64::MAX] {
            bits |= match access(&mut vm, register, Some(value ^ flip))? {
                (Some(after), _) => after ^ value,
                // The write worked, and broke the guest. SCTLR_EL1 does this.
                (None, true) => flip,
                (None, false) => 0,
            };
        }
        bits &= !host_owned(register);
        if bits != 0 {
            survey.writable.push((register, bits));
        }
    }
    Ok(survey)
}

/// Reads a register in the guest, after writing it if `write` is given. The
/// second result is whether the guest got past the write.
fn access<S: Subject>(
    vm: &mut S,
    register: Register,
    write: Option<u64>,
) -> Result<(Option<u64>, bool)> {
    const MARK: u64 = image::DATA;
    let mut a = Asm::new();
    if let Some(value) = write {
        a.mov_imm(1, value);
        a.mov_imm(2, MARK);
        // Written first, and taken back by a write that does not get through.
        a.msr(register.encoding(), 1);
        a.str(noresidue_guests::asm::Size::X, 2, 2, 0);
        a.isb();
    }
    a.mrs(0, register.encoding());
    a.hvc(1);
    vm.write(image::MUTATOR, &a.finish())?;
    let stop = vm.run(image::MUTATOR)?;
    let mut mark = [0; 8];
    vm.read(MARK, &mut mark)?;
    vm.reset()?;
    let value = match stop {
        Stop::Halted(value) => Some(value),
        Stop::Other(_) => None,
    };
    Ok((value, u64::from_le_bytes(mark) == MARK))
}
