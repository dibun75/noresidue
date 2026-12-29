//! Dirty-page tracking, snapshot capture and restore.

use crate::ffi::{self, Q};
use crate::vm::{hv, Vcpu, Vm, VmError, PAGE_SIZE, RAM_BASE};
use std::ops::Range;

const READ_EXEC: u64 = ffi::HV_MEMORY_READ | ffi::HV_MEMORY_EXEC;
pub(crate) const READ_WRITE_EXEC: u64 = READ_EXEC | ffi::HV_MEMORY_WRITE;

/// Every EL0/EL1 system register a guest can use to carry state from one run to
/// the next. A superset of the list in SPEC section 5.
const SYS_REGS: [u16; 27] = [
    ffi::HV_SYS_REG_SP_EL1,
    ffi::HV_SYS_REG_VBAR_EL1,
    ffi::HV_SYS_REG_SCTLR_EL1,
    ffi::HV_SYS_REG_TTBR0_EL1,
    ffi::HV_SYS_REG_TTBR1_EL1,
    ffi::HV_SYS_REG_TCR_EL1,
    ffi::HV_SYS_REG_MAIR_EL1,
    ffi::HV_SYS_REG_AMAIR_EL1,
    ffi::HV_SYS_REG_CPACR_EL1,
    ffi::HV_SYS_REG_ACTLR_EL1,
    ffi::HV_SYS_REG_CSSELR_EL1,
    ffi::HV_SYS_REG_MDSCR_EL1,
    ffi::HV_SYS_REG_SP_EL0,
    ffi::HV_SYS_REG_ELR_EL1,
    ffi::HV_SYS_REG_SPSR_EL1,
    ffi::HV_SYS_REG_ESR_EL1,
    ffi::HV_SYS_REG_FAR_EL1,
    ffi::HV_SYS_REG_AFSR0_EL1,
    ffi::HV_SYS_REG_AFSR1_EL1,
    ffi::HV_SYS_REG_PAR_EL1,
    ffi::HV_SYS_REG_CONTEXTIDR_EL1,
    ffi::HV_SYS_REG_TPIDR_EL1,
    ffi::HV_SYS_REG_TPIDR_EL0,
    ffi::HV_SYS_REG_TPIDRRO_EL0,
    ffi::HV_SYS_REG_CNTKCTL_EL1,
    ffi::HV_SYS_REG_CNTV_CTL_EL0,
    ffi::HV_SYS_REG_CNTV_CVAL_EL0,
];

/// System registers that a guest can carry state through but that exist only on
/// some chips or macOS versions, so they cannot go in the fixed list above. Each
/// VM probes which it supports and restores only those. `SMPRI_EL1` (SME) is
/// absent on M1 and present on M4.
pub(crate) const OPTIONAL_SYS_REGS: [u16; 1] = [ffi::HV_SYS_REG_SMPRI_EL1];

/// Restored only after the guest wrote a debug register: `MDCCINT_EL1`, then
/// value and control of 16 breakpoints and 16 watchpoints. The framework accepts
/// all of them, whatever the CPU implements.
pub(crate) const DEBUG_REGS: [u16; 65] = {
    let mut regs = [ffi::HV_SYS_REG_MDCCINT_EL1; 65];
    let mut i = 0;
    while i < 64 {
        regs[i + 1] = ffi::HV_SYS_REG_DBGBVR0_EL1 + (i as u16 / 4) * 8 + i as u16 % 4;
        i += 1;
    }
    regs
};

/// `hv_reg_t` 0..=34: X0..X30, PC, FPCR, FPSR and CPSR.
const CORE_REGS: usize = ffi::HV_REG_CPSR as usize + 1;

/// One thing a restore does. With the `sabotage` feature a test can leave one
/// out, to show that an audit notices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "sabotage"), allow(dead_code))]
pub enum RestoreStep {
    /// Copying back the last dirty page.
    LastDirtyPage,
    /// Noticing that the host wrote to a page.
    HostWriteTracking,
    InstructionCache,
    WriteProtection,
    TranslationFlush,
    /// `hv_reg_t`
    CoreRegister(u32),
    SimdRegister(u32),
    /// `hv_sys_reg_t`
    SystemRegister(u16),
    DebugRegisters,
}

#[cfg(feature = "sabotage")]
impl RestoreStep {
    pub fn all() -> Vec<Self> {
        let mut steps = vec![Self::LastDirtyPage, Self::HostWriteTracking, Self::InstructionCache];
        steps.extend([Self::WriteProtection, Self::TranslationFlush, Self::DebugRegisters]);
        steps.extend((0..CORE_REGS as u32).map(Self::CoreRegister));
        steps.extend((0..32).map(Self::SimdRegister));
        let sys = SYS_REGS.iter().chain(&ffi::HV_SYS_REG_PAC_KEYS).chain(&OPTIONAL_SYS_REGS);
        steps.extend(sys.copied().map(Self::SystemRegister));
        steps
    }
}

struct CpuState {
    core: [u64; CORE_REGS],
    sys: [u64; SYS_REGS.len()],
    debug: [u64; DEBUG_REGS.len()],
    pac_keys: [u64; ffi::HV_SYS_REG_PAC_KEYS.len()],
    simd: [Q; 32],
    /// Values of [`Vm::optional_sys`], in the same order.
    optional: Vec<u64>,
}

impl CpuState {
    fn capture(vcpu: &Vcpu, optional_sys: &[u16]) -> Result<Self, VmError> {
        fn read<const N: usize>(vcpu: &Vcpu, regs: &[u16; N]) -> Result<[u64; N], VmError> {
            let mut values = [0; N];
            for (&reg, value) in regs.iter().zip(&mut values) {
                *value = vcpu.sys_reg(reg)?;
            }
            Ok(values)
        }
        let mut state = Self {
            core: [0; CORE_REGS],
            sys: read(vcpu, &SYS_REGS)?,
            debug: read(vcpu, &DEBUG_REGS)?,
            pac_keys: read(vcpu, &ffi::HV_SYS_REG_PAC_KEYS)?,
            simd: [Q([0; 16]); 32],
            optional: optional_sys.iter().map(|&reg| vcpu.sys_reg(reg)).collect::<Result<_, _>>()?,
        };
        for (reg, value) in state.core.iter_mut().enumerate() {
            *value = vcpu.reg(reg as u32)?;
        }
        for (reg, value) in state.simd.iter_mut().enumerate() {
            *value = vcpu.simd_reg(reg as u32)?;
        }
        Ok(state)
    }

    fn restore(&self, vm: &Vm) -> Result<(), VmError> {
        let vcpu = &vm.vcpu;
        for (reg, &value) in self.core.iter().enumerate() {
            if !vm.skips(RestoreStep::CoreRegister(reg as u32)) {
                vcpu.set_reg(reg as u32, value)?;
            }
        }
        let sys_regs = SYS_REGS.iter().zip(&self.sys);
        let pac_keys = ffi::HV_SYS_REG_PAC_KEYS.iter().zip(&self.pac_keys);
        let optional = vm.optional_sys.iter().zip(&self.optional);
        for (&reg, &value) in sys_regs.chain(pac_keys).chain(optional) {
            if !vm.skips(RestoreStep::SystemRegister(reg)) {
                vcpu.set_sys_reg(reg, value)?;
            }
        }
        if vm.debug_dirty && !vm.skips(RestoreStep::DebugRegisters) {
            for (&reg, &value) in DEBUG_REGS.iter().zip(&self.debug) {
                vcpu.set_sys_reg(reg, value)?;
            }
        }
        for (reg, &value) in self.simd.iter().enumerate() {
            if !vm.skips(RestoreStep::SimdRegister(reg as u32)) {
                vcpu.set_simd_reg(reg as u32, value)?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Snapshot {
    pub(crate) baseline_ram: Vec<u8>,
    cpu: CpuState,
}

/// Pages that may differ from the baseline.
pub(crate) struct DirtyPages {
    /// Page indices, each listed once, in no particular order.
    list: Vec<usize>,
    flags: Vec<PageFlags>,
}

#[derive(Clone, Copy, Default)]
struct PageFlags {
    dirty: bool,
    /// Stage-2 write permission has been handed back to the guest.
    guest_writable: bool,
}

impl DirtyPages {
    pub(crate) fn new(pages: usize) -> Self {
        Self { list: Vec::with_capacity(pages), flags: vec![PageFlags::default(); pages] }
    }

    fn mark(&mut self, page: usize) {
        if !self.flags[page].dirty {
            self.flags[page].dirty = true;
            self.list.push(page);
        }
    }

    /// Every dirty page, as runs of adjacent pages.
    fn extents(&mut self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.list.sort_unstable();
        merge_adjacent(self.list.iter().copied())
    }

    /// The pages to write-protect again, as runs of adjacent pages. Pages that
    /// only the host wrote to were never unprotected.
    fn writable_extents(&mut self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.list.sort_unstable();
        let flags = &self.flags;
        merge_adjacent(self.list.iter().copied().filter(|&page| flags[page].guest_writable))
    }

    fn clear(&mut self) {
        for page in self.list.drain(..) {
            self.flags[page] = PageFlags::default();
        }
    }
}

/// Merges ascending page indices into runs. Repeated indices are harmless.
fn merge_adjacent(pages: impl Iterator<Item = usize>) -> impl Iterator<Item = Range<usize>> {
    let mut pages = pages.peekable();
    std::iter::from_fn(move || {
        let start = pages.next()?;
        let mut end = start + 1;
        while let Some(page) = pages.next_if(|&page| page <= end) {
            end = end.max(page + 1);
        }
        Some(start..end)
    })
}

fn page_ipa(page: usize) -> u64 {
    RAM_BASE + (page * PAGE_SIZE) as u64
}

fn protect(ipa: u64, len: usize, flags: u64) -> Result<(), VmError> {
    // SAFETY: only changes stage-2 permissions of the VM this process owns.
    hv("hv_vm_protect", unsafe { ffi::hv_vm_protect(ipa, len, flags) })
}

impl Vm {
    /// Captures RAM and vCPU state, then write-protects RAM so that later guest
    /// writes can be tracked. Replaces any earlier snapshot.
    pub fn take_snapshot(&mut self) -> Result<(), VmError> {
        let cpu = CpuState::capture(&self.vcpu, &self.optional_sys)?;
        let mut baseline_ram = match self.snapshot.take() {
            Some(old) => old.baseline_ram,
            None => Vec::with_capacity(self.ram.len()),
        };
        baseline_ram.clear();
        baseline_ram.extend_from_slice(self.ram.bytes());
        protect(RAM_BASE, self.ram.len(), READ_EXEC)?;
        self.dirty.clear();
        self.debug_dirty = false;
        self.snapshot = Some(Snapshot { baseline_ram, cpu });
        Ok(())
    }

    /// Restores the snapshot by copying back only the dirty pages. Returns how
    /// many there were.
    pub fn restore_snapshot(&mut self) -> Result<usize, VmError> {
        let snapshot = self.snapshot.as_ref().ok_or(VmError::NoSnapshot)?;
        if self.skipped == Some(RestoreStep::LastDirtyPage) {
            self.dirty.list.sort_unstable();
            self.dirty.list.pop();
        }
        for pages in self.dirty.extents() {
            let bytes = pages.start * PAGE_SIZE..pages.end * PAGE_SIZE;
            if self.skipped == Some(RestoreStep::InstructionCache) {
                self.ram.copy_from(bytes.start, &snapshot.baseline_ram[bytes]);
            } else {
                self.ram.write(bytes.start, &snapshot.baseline_ram[bytes]);
            }
        }
        // A run of adjacent pages costs hardly more to protect than one page.
        for pages in self.dirty.writable_extents() {
            if self.skipped == Some(RestoreStep::WriteProtection) {
                break;
            }
            protect(page_ipa(pages.start), pages.len() * PAGE_SIZE, READ_EXEC)?;
        }
        if self.skipped != Some(RestoreStep::TranslationFlush) {
            self.vcpu.flush_guest_tlb()?;
        }
        snapshot.cpu.restore(self)?;
        Ok(self.finish_restore())
    }

    /// Restores the snapshot by copying all of RAM. This is the baseline that
    /// [`restore_snapshot`](Self::restore_snapshot) is measured against.
    pub fn full_restore_snapshot(&mut self) -> Result<(), VmError> {
        let snapshot = self.snapshot.as_ref().ok_or(VmError::NoSnapshot)?;
        self.ram.copy_all_from(&snapshot.baseline_ram);
        // Clean pages were rewritten with the bytes they already held, so only
        // dirty pages can have stale instruction cache lines. Skipping the rest
        // keeps this baseline as fast as it can correctly be.
        for pages in self.dirty.extents() {
            self.ram.sync_icache(pages.start * PAGE_SIZE, pages.len() * PAGE_SIZE);
        }
        protect(RAM_BASE, self.ram.len(), READ_EXEC)?;
        self.vcpu.flush_guest_tlb()?;
        snapshot.cpu.restore(self)?;
        self.finish_restore();
        Ok(())
    }

    /// Leaves one step out of every later [`restore_snapshot`](Self::restore_snapshot).
    #[cfg(feature = "sabotage")]
    pub fn sabotage(&mut self, step: RestoreStep) {
        self.skipped = Some(step);
    }

    fn skips(&self, step: RestoreStep) -> bool {
        self.skipped == Some(step)
    }

    fn finish_restore(&mut self) -> usize {
        let pages = self.dirty.list.len();
        self.dirty.clear();
        self.debug_dirty = false;
        self.clear_serial_output();
        self.telemetry.last_dirty_pages = pages;
        self.telemetry.total_resets += 1;
        pages
    }

    /// Whether live RAM is byte-for-byte the snapshot. `false` without one.
    pub fn verify_ram_matches_snapshot(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.baseline_ram == self.ram.bytes())
    }

    /// Records that the host changed RAM behind stage-2 protection's back.
    pub(crate) fn note_host_write(&mut self, offset: usize, len: usize) {
        if self.snapshot.is_some() && len > 0 && !self.skips(RestoreStep::HostWriteTracking) {
            for page in offset / PAGE_SIZE..=(offset + len - 1) / PAGE_SIZE {
                self.dirty.mark(page);
            }
        }
    }

    /// Handles a guest write to a protected RAM page: marks the page dirty and
    /// makes it writable, so the faulting instruction can simply be retried.
    pub(crate) fn on_write_protect_fault(&mut self, offset: usize) -> Result<(), VmError> {
        let page = offset / PAGE_SIZE;
        protect(page_ipa(page), PAGE_SIZE, READ_WRITE_EXEC)?;
        self.dirty.mark(page);
        self.dirty.flags[page].guest_writable = true;
        self.telemetry.dirty_page_faults += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirty(pages: &[usize]) -> DirtyPages {
        let mut dirty = DirtyPages::new(64);
        for &page in pages {
            dirty.mark(page);
        }
        dirty
    }

    /// As (first page, number of pages).
    fn list(extents: impl Iterator<Item = Range<usize>>) -> Vec<(usize, usize)> {
        extents.map(|pages| (pages.start, pages.len())).collect()
    }

    fn extents(pages: &[usize]) -> Vec<(usize, usize)> {
        list(dirty(pages).extents())
    }

    #[test]
    fn none_or_one_page() {
        assert_eq!(extents(&[]), []);
        assert_eq!(dirty(&[]).writable_extents().next(), None);
        assert_eq!(extents(&[0]), [(0, 1)]);
        assert_eq!(extents(&[63]), [(63, 1)]);
    }

    #[test]
    fn only_adjacent_pages_merge() {
        assert_eq!(extents(&(5..40).collect::<Vec<_>>()), [(5, 35)]);
        assert_eq!(extents(&[1, 2, 3, 7, 8, 20]), [(1, 3), (7, 2), (20, 1)]);
        assert_eq!(extents(&[0, 2, 4, 6]), [(0, 1), (2, 1), (4, 1), (6, 1)]);
    }

    #[test]
    fn order_and_duplicates_do_not_matter() {
        assert_eq!(extents(&[9, 3, 8, 1, 2]), [(1, 3), (8, 2)]);
        assert_eq!(extents(&[4, 5, 4, 5, 5]), [(4, 2)]);
        // Also without `mark`, which already drops them.
        assert_eq!(list(merge_adjacent([4, 4, 5, 5, 7, 7].into_iter())), [(4, 2), (7, 1)]);
    }

    #[test]
    fn host_only_pages_split_the_runs_to_protect() {
        let mut dirty = dirty(&[1, 2, 3]);
        dirty.flags[1].guest_writable = true;
        dirty.flags[3].guest_writable = true;
        assert_eq!(list(dirty.extents()), [(1, 3)]);
        assert_eq!(list(dirty.writable_extents()), [(1, 1), (3, 1)]);
    }

    #[test]
    fn clearing_forgets_every_page() {
        let mut dirty = dirty(&[3, 4]);
        dirty.flags[3].guest_writable = true;
        dirty.clear();
        dirty.mark(4);
        assert_eq!(list(dirty.extents()), [(4, 1)]);
        assert_eq!(dirty.writable_extents().next(), None);
    }
}
