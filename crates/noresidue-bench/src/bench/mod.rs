//! The four measurements. Each returns its raw samples along with whatever else
//! the reports need.

pub mod cold;
pub mod exits;
pub mod fuzz;
pub mod restore;

use crate::csv::Sample;
use crate::host::Host;
use noresidue_core::{ExitReason, RunLimits, Vm};
use std::time::Duration;

pub const MIB: usize = 1024 * 1024;

/// Generous, so that only a real hang trips it.
pub const LIMITS: RunLimits = RunLimits { max_exits: 1_000_000, timeout: Duration::from_secs(10) };

pub struct Results {
    pub host: Host,
    pub cold: cold::Cold,
    pub exits: exits::Exits,
    pub restore: restore::Restore,
    pub fuzz: fuzz::Fuzz,
    pub wall: Duration,
}

impl Results {
    pub fn samples(&self) -> impl Iterator<Item = &Sample> {
        self.cold
            .samples
            .iter()
            .chain(&self.exits.samples)
            .chain(&self.restore.samples)
            .chain(&self.fuzz.samples)
    }
}

/// Runs the guest and insists on the given exit.
pub fn expect_exit(
    vm: &mut Vm,
    limits: RunLimits,
    want: &ExitReason,
    context: &str,
) -> crate::Result<()> {
    let got = vm.run(limits)?;
    if got != *want {
        return Err(format!("{context}: expected {want:?}, got {got:?}").into());
    }
    Ok(())
}

/// Values of the samples that match, for summarizing.
pub fn values(samples: &[Sample], keep: impl Fn(&Sample) -> bool) -> Vec<f64> {
    samples.iter().filter(|s| keep(s)).map(|s| s.value_ns).collect()
}
