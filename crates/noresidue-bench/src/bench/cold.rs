//! VM creation to the first UART byte.

use crate::csv::Sample;
use crate::guests;
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig};
use std::time::Instant;

pub const ITERATIONS: u32 = 50;
pub const WARMUP: u32 = 5;

pub struct Cold {
    pub samples: Vec<Sample>,
    pub ram_size: usize,
}

pub fn run() -> crate::Result<Cold> {
    let code = guests::one_byte();
    // Stopping after one exit returns as soon as the byte has been emitted,
    // without also timing the HVC behind it.
    let limits = RunLimits { max_exits: 1, ..super::LIMITS };
    let mut samples = Vec::new();
    for i in 0..WARMUP + ITERATIONS {
        let start = Instant::now();
        let mut vm = Vm::new(VmConfig::default())?;
        let created = start.elapsed();
        vm.load_binary(0, &code)?;
        let exit = vm.run(limits)?;
        let total = start.elapsed();
        if exit != ExitReason::ExitLimitExceeded || vm.serial_output() != b"A" {
            return Err(format!(
                "cold boot: expected one UART byte, got {exit:?} and {:?}",
                vm.serial_output()
            )
            .into());
        }
        drop(vm);
        if i >= WARMUP {
            for (variant, time) in [("new_to_first_byte", total), ("vm_new_only", created)] {
                samples.push(Sample {
                    benchmark: "cold_boot",
                    variant,
                    pattern: "",
                    phase: "measure",
                    param: 0,
                    iteration: i - WARMUP,
                    value_ns: time.as_nanos() as f64,
                    outcome: "ok",
                });
            }
        }
    }
    Ok(Cold { samples, ram_size: VmConfig::default().ram_size })
}
