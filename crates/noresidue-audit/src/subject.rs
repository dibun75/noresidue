//! The VM under audit.

use crate::Result;
use noresidue_core::{ExitReason, RunLimits, Vm, INPUT_IPA};
use std::time::Duration;

/// Why a guest stopped, as far as the audit cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// `HVC #1`, with this in `X0`.
    Halted(u64),
    /// Anything else, described so that two of the same kind compare equal.
    Other(String),
}

/// A VM with one vCPU, RAM at `0x4000_0000`, `EL1h` and the MMU off.
pub trait Subject {
    /// Writes guest RAM from the host.
    fn write(&mut self, ipa: u64, bytes: &[u8]) -> Result<()>;
    fn read(&mut self, ipa: u64, bytes: &mut [u8]) -> Result<()>;
    /// Runs from `pc` until the guest stops, or for a few milliseconds.
    fn run(&mut self, pc: u64) -> Result<Stop>;
    fn snapshot(&mut self) -> Result<()>;
    /// The operation under test.
    fn reset(&mut self) -> Result<()>;
    /// `X0..X30` and `PC`.
    fn registers(&mut self) -> Result<[u64; 32]>;
}

const LIMITS: RunLimits = RunLimits { max_exits: 5_000, timeout: Duration::from_millis(20) };
const _: () = assert!(INPUT_IPA == crate::image::MUTATOR);

impl Subject for Vm {
    fn write(&mut self, ipa: u64, bytes: &[u8]) -> Result<()> {
        Ok(self.write_guest_mem(ipa, bytes)?)
    }

    fn read(&mut self, ipa: u64, bytes: &mut [u8]) -> Result<()> {
        Ok(self.read_guest_mem(ipa, bytes)?)
    }

    fn run(&mut self, pc: u64) -> Result<Stop> {
        self.set_pc(pc)?;
        Ok(match Vm::run(self, LIMITS)? {
            ExitReason::Halted { code } => Stop::Halted(code),
            other => Stop::Other(format!("{other:x?}")),
        })
    }

    fn snapshot(&mut self) -> Result<()> {
        Ok(self.take_snapshot()?)
    }

    fn reset(&mut self) -> Result<()> {
        self.restore_snapshot()?;
        Ok(())
    }

    fn registers(&mut self) -> Result<[u64; 32]> {
        let mut registers = [0; 32];
        for (n, value) in registers.iter_mut().enumerate().take(31) {
            *value = self.get_reg(n as u8)?;
        }
        registers[31] = self.pc()?;
        Ok(registers)
    }
}
