//! Cost of one guest exit and re-entry, for an HVC and for a UART store.

use super::{expect_exit, LIMITS};
use crate::csv::Sample;
use crate::guests;
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, RAM_BASE, UART_IPA};
use std::time::Instant;

pub const EXITS: u32 = 10_000;
pub const WARMUP: u32 = 1_000;
/// Alternation period of the two one-exit-per-run variants.
const CHUNK: u32 = 500;
pub const BATCH: u32 = 100;
const UART_OFFSET: u64 = 0x100;

pub struct Exits {
    pub samples: Vec<Sample>,
}

fn sample(variant: &'static str, param: u64, iteration: u32, value_ns: f64) -> Sample {
    Sample {
        benchmark: "exit_round_trip",
        variant,
        pattern: "",
        phase: "measure",
        param,
        iteration,
        value_ns,
        outcome: "ok",
    }
}

/// Times `count` calls of `run`, each of which must end in `want`.
fn one_per_run(
    vm: &mut Vm,
    limits: RunLimits,
    want: &ExitReason,
    count: u32,
    mut record: impl FnMut(f64),
) -> crate::Result<()> {
    for _ in 0..count {
        let start = Instant::now();
        let got = vm.run(limits)?;
        let elapsed = start.elapsed();
        if got != *want {
            return Err(format!("exit cost: expected {want:?}, got {got:?}").into());
        }
        record(elapsed.as_nanos() as f64);
    }
    Ok(())
}

pub fn run() -> crate::Result<Exits> {
    let mut vm = Vm::new(VmConfig::default())?;
    vm.load_binary(0, &guests::hvc_loop())?;
    vm.load_binary(UART_OFFSET as usize, &guests::uart_loop())?;
    vm.set_reg(1, UART_IPA)?;

    let hvc = ExitReason::UnknownHypercall(guests::BARE_HVC_IMM);
    let single = RunLimits { max_exits: 1, ..LIMITS };
    let batch = RunLimits { max_exits: u64::from(BATCH), ..LIMITS };
    let mut samples = Vec::with_capacity(2 * EXITS as usize + (EXITS / BATCH) as usize);

    vm.set_pc(RAM_BASE)?;
    one_per_run(&mut vm, LIMITS, &hvc, WARMUP, |_| {})?;
    vm.set_pc(RAM_BASE + UART_OFFSET)?;
    one_per_run(&mut vm, single, &ExitReason::ExitLimitExceeded, WARMUP, |_| {})?;
    vm.clear_serial_output();

    let (mut hvc_i, mut uart_i) = (0, 0);
    for _ in 0..EXITS / CHUNK {
        // Both loops branch back to their own first instruction, so setting PC
        // is all it takes to switch between them.
        vm.set_pc(RAM_BASE)?;
        one_per_run(&mut vm, LIMITS, &hvc, CHUNK, |ns| {
            samples.push(sample("hvc_one_per_run", 1, hvc_i, ns));
            hvc_i += 1;
        })?;
        vm.set_pc(RAM_BASE + UART_OFFSET)?;
        one_per_run(&mut vm, single, &ExitReason::ExitLimitExceeded, CHUNK, |ns| {
            samples.push(sample("uart_one_per_run", 1, uart_i, ns));
            uart_i += 1;
        })?;
        check_bytes(&vm, CHUNK)?;
        vm.clear_serial_output();
    }

    vm.set_pc(RAM_BASE + UART_OFFSET)?;
    for i in 0..EXITS / BATCH {
        let start = Instant::now();
        expect_exit(&mut vm, batch, &ExitReason::ExitLimitExceeded, "UART batch")?;
        let per_exit = start.elapsed().as_nanos() as f64 / f64::from(BATCH);
        samples.push(sample("uart_in_loop", u64::from(BATCH), i, per_exit));
        check_bytes(&vm, BATCH)?;
        vm.clear_serial_output();
    }
    Ok(Exits { samples })
}

/// Every counted exit must really have been a UART store.
fn check_bytes(vm: &Vm, want: u32) -> crate::Result<()> {
    let got = vm.serial_output().len();
    if got != want as usize {
        return Err(format!("expected {want} UART bytes, got {got}").into());
    }
    Ok(())
}
