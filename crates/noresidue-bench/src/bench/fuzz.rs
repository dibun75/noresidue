//! Snapshot-reset fuzzing throughput.

use super::{expect_exit, LIMITS};
use crate::csv::Sample;
use crate::sys::{self, Rss};
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, INPUT_IPA, RAM_BASE};
use noresidue_guests::{fuzz_code, fuzz_parser_target, fuzz_seed_input, FUZZ_PANIC_CODE};
use std::time::{Duration, Instant};

pub const ITERATIONS: u32 = 10_000;
pub const WARMUP: u32 = 200;
/// Short, because the target has planted infinite loops and each one costs the
/// whole timeout. Long, compared with an iteration that terminates.
pub const TIMEOUT: Duration = Duration::from_millis(2);
const RNG_SEED: u64 = 0x6876_736e_6170_0001;
/// Size of the guest's input buffer (SPEC section 2).
const MAX_INPUT: usize = 65_536;

/// xorshift64*: enough to vary inputs, and the same sequence on every run.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// A few byte-level edits of the seed. No coverage feedback: the point is a
/// repeatable mix of inputs, not finding bugs.
pub fn mutate(seed: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut input = seed.to_vec();
    for _ in 0..=rng.below(4) {
        let at = rng.below(input.len());
        match rng.below(5) {
            0 if !input.is_empty() => input[at] ^= 1 << rng.below(8),
            1 if !input.is_empty() => input[at] = rng.next() as u8,
            2 if !input.is_empty() => input[at] = [0x00, 0x01, 0x7f, 0x80, 0xff][rng.below(5)],
            3 => input.truncate(at),
            _ => {
                let extra = 1 + rng.below(16);
                input.extend((0..extra).map(|_| rng.next() as u8));
            }
        }
    }
    input.truncate(MAX_INPUT);
    input
}

pub struct Fuzz {
    pub samples: Vec<Sample>,
    pub ram_size: usize,
    /// Wall time of the whole measured loop.
    pub wall: Duration,
    pub rss: Rss,
}

impl Fuzz {
    pub fn count(&self, outcome: &str) -> usize {
        self.samples.iter().filter(|s| s.outcome == outcome).count()
    }

    pub fn execs_per_sec(&self) -> f64 {
        self.samples.len() as f64 / self.wall.as_secs_f64()
    }

    /// Time spent in iterations that ran into the timeout, in seconds.
    pub fn timeout_secs(&self) -> f64 {
        let timed_out = self.samples.iter().filter(|s| s.outcome == "timeout");
        timed_out.map(|s| s.value_ns).sum::<f64>() / 1e9
    }

    /// The rate with timed-out iterations and their time taken out.
    pub fn execs_per_sec_without_timeouts(&self) -> f64 {
        let finished = self.samples.len() - self.count("timeout");
        finished as f64 / (self.wall.as_secs_f64() - self.timeout_secs())
    }
}

/// The exits the target documents: a result code or one of its planted bugs.
/// Anything else means the guest or the VMM misbehaved.
fn outcome(exit: &ExitReason) -> Option<&'static str> {
    match *exit {
        ExitReason::Halted { code } if code <= fuzz_code::REJECTED => Some("halted"),
        ExitReason::GuestPanic { code: FUZZ_PANIC_CODE } => Some("guest_panic"),
        // POKE with a negative index lands below RAM.
        ExitReason::UnmappedMemoryFault { ipa, is_write: true } if ipa < RAM_BASE => {
            Some("unmapped_fault")
        }
        ExitReason::IllegalInstruction { .. } => Some("illegal_instruction"),
        ExitReason::Timeout => Some("timeout"),
        _ => None,
    }
}

fn iterate(vm: &mut Vm, input: &[u8]) -> crate::Result<&'static str> {
    vm.restore_snapshot()?;
    vm.write_guest_mem(INPUT_IPA, input)?;
    vm.set_reg(0, INPUT_IPA)?;
    vm.set_reg(1, input.len() as u64)?;
    let exit = vm.run(RunLimits { timeout: TIMEOUT, ..LIMITS })?;
    outcome(&exit)
        .ok_or_else(|| format!("fuzz: unexpected exit {exit:?} for input {input:02x?}").into())
}

pub fn run() -> crate::Result<Fuzz> {
    let mut vm = Vm::new(VmConfig::default())?;
    vm.load_binary(0, &fuzz_parser_target())?;
    expect_exit(&mut vm, LIMITS, &ExitReason::SnapshotRequested, "fuzz setup")?;
    vm.take_snapshot()?;

    // Inputs are made up front so that the mutator is not part of the rate.
    let seed = fuzz_seed_input();
    // The unmutated seed must parse cleanly, or the rate would be measuring a
    // loop that rejects everything at the first byte.
    vm.write_guest_mem(INPUT_IPA, &seed)?;
    vm.set_reg(0, INPUT_IPA)?;
    vm.set_reg(1, seed.len() as u64)?;
    expect_exit(&mut vm, LIMITS, &ExitReason::Halted { code: fuzz_code::OK }, "fuzz seed")?;
    let mut rng = Rng::new(RNG_SEED);
    let inputs: Vec<Vec<u8>> =
        (0..WARMUP + ITERATIONS).map(|_| mutate(&seed, &mut rng)).collect();
    let (warmup, measured) = inputs.split_at(WARMUP as usize);
    for input in warmup {
        iterate(&mut vm, input)?;
    }

    let mut samples = Vec::with_capacity(ITERATIONS as usize);
    let loop_start = Instant::now();
    for (i, input) in measured.iter().enumerate() {
        let start = Instant::now();
        let outcome = iterate(&mut vm, input)?;
        samples.push(Sample {
            benchmark: "fuzz",
            variant: "iteration",
            pattern: "",
            phase: "measure",
            param: input.len() as u64,
            iteration: i as u32,
            value_ns: start.elapsed().as_nanos() as f64,
            outcome,
        });
    }
    let wall = loop_start.elapsed();
    let rss = sys::rss()?;

    vm.restore_snapshot()?;
    if !vm.verify_ram_matches_snapshot() {
        return Err("RAM differs from the snapshot after the fuzz loop".into());
    }
    Ok(Fuzz { samples, ram_size: VmConfig::default().ram_size, wall, rss })
}
