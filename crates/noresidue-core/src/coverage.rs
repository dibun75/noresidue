//! Code coverage from one-shot breakpoints.
//!
//! A `BRK` replaces the first instruction of each block of interest, in live RAM
//! and in the snapshot. The first time the guest runs into one, the original
//! instruction goes back into both, so a block costs one exit in its lifetime
//! and nothing after that.

use crate::ffi;
use crate::vm::{hv, ExitReason, Vm, VmError};
use std::collections::{hash_map::Entry, HashMap};

/// `BRK #0xc07e`
const BREAKPOINT: u32 = 0xd420_0000 | 0xc07e << 5;

#[derive(Default)]
pub(crate) struct Coverage {
    /// Address and original instruction of every block not reached yet.
    pending: HashMap<u64, u32>,
    reached: Vec<u64>,
}

impl Vm {
    /// Reports the first execution of each of these instructions through
    /// [`take_new_coverage`](Self::take_new_coverage). Restores the snapshot, and
    /// replaces any earlier set.
    ///
    /// Each address must hold an instruction: data would be corrupted. While
    /// any set is active, debug exceptions stop the run as
    /// [`ExitReason::IllegalInstruction`] instead of reaching the guest's vectors.
    pub fn set_coverage_points(&mut self, points: &[u64]) -> Result<(), VmError> {
        for &ipa in points {
            if !self.ram_range(ipa, 4)?.is_multiple_of(4) {
                return Err(VmError::OutOfBounds { ipa, len: 4 });
            }
        }
        self.restore_snapshot()?;
        for (ipa, original) in std::mem::take(&mut self.coverage.pending) {
            self.patch(ipa, original)?;
        }
        self.coverage.reached.clear();
        for &ipa in points {
            let mut original = [0; 4];
            self.read_guest_mem(ipa, &mut original)?;
            if let Entry::Vacant(entry) = self.coverage.pending.entry(ipa) {
                entry.insert(u32::from_le_bytes(original));
                self.patch(ipa, BREAKPOINT)?;
            }
        }
        // SAFETY: live vCPU on its owning thread.
        hv("hv_vcpu_set_trap_debug_exceptions", unsafe {
            ffi::hv_vcpu_set_trap_debug_exceptions(self.vcpu.id, !points.is_empty())
        })
    }

    /// The coverage points reached since the last call, in order.
    pub fn take_new_coverage(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.coverage.reached)
    }

    /// A debug exception that was trapped. Ours resume; others end the run.
    pub(crate) fn on_debug_exception(&mut self, esr: u64) -> Result<Option<ExitReason>, VmError> {
        let pc = self.pc()?;
        let ours = crate::esr::exception_class(esr) == 0x3c;
        match self.coverage.pending.remove(&pc).filter(|_| ours) {
            Some(original) => {
                self.patch(pc, original)?;
                self.coverage.reached.push(pc);
                Ok(None)
            }
            None => Ok(Some(ExitReason::IllegalInstruction { esr, pc })),
        }
    }

    /// Changes an instruction in RAM and in the snapshot alike, so that the page
    /// does not become dirty.
    fn patch(&mut self, ipa: u64, instruction: u32) -> Result<(), VmError> {
        let offset = self.ram_range(ipa, 4)?;
        let bytes = instruction.to_le_bytes();
        self.ram.write(offset, &bytes);
        let snapshot = self.snapshot.as_mut().ok_or(VmError::NoSnapshot)?;
        snapshot.baseline_ram[offset..offset + 4].copy_from_slice(&bytes);
        Ok(())
    }
}
