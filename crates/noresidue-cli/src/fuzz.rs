//! The fuzz loop: mutate, inject, run, classify, restore.

use crate::stats::{Stats, OUTCOMES};
use crate::{tui, FuzzArgs};
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, INPUT_IPA};
use std::collections::HashSet;
use std::error::Error;
use std::fmt::Write as _;
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const MAX_INPUT: usize = 4096;
/// Far more than any input should need, so hitting it means a runaway guest.
const MAX_EXITS: u64 = 100_000;
/// Bounds memory if every crash looks new, such as one per wild address.
const MAX_FINDINGS: usize = 256;

struct Finding {
    iteration: u64,
    exit: ExitReason,
    input: Vec<u8>,
}

pub fn command(args: &FuzzArgs) -> Result<ExitCode, Box<dyn Error>> {
    if args.tui && !std::io::stdout().is_terminal() {
        return Err("--tui needs a terminal".into());
    }
    let stats = Stats::new();
    // The vCPU belongs to the thread that creates it, which is this one, so the
    // dashboard gets a thread of its own and only ever reads atomics.
    let (result, ui) = std::thread::scope(|scope| {
        let ui = args.tui.then(|| scope.spawn(|| tui::show(&stats, args)));
        let result = fuzz(args, &stats);
        if result.is_err() {
            stats.stop.store(true, Relaxed);
        }
        stats.finished.store(true, Relaxed);
        (result, ui.map(|ui| ui.join()))
    });
    let (findings, elapsed) = result?;
    match ui {
        Some(Err(_)) => return Err("the dashboard thread panicked".into()),
        Some(Ok(shown)) => shown?,
        None => {}
    }
    report(args, &stats, &findings, elapsed);
    Ok(ExitCode::SUCCESS)
}

fn fuzz(args: &FuzzArgs, stats: &Stats) -> Result<(Vec<Finding>, Duration), Box<dyn Error>> {
    let limits = RunLimits {
        max_exits: MAX_EXITS,
        timeout: Duration::from_millis(args.timeout_ms),
    };
    let mut vm = Vm::new(VmConfig::default())?;
    vm.load_binary(0, &noresidue_guests::fuzz_parser_target())?;
    match vm.run(limits)? {
        ExitReason::SnapshotRequested => vm.take_snapshot()?,
        exit => return Err(format!("no snapshot request from the target: {exit:?}").into()),
    }

    let seed_input = noresidue_guests::fuzz_seed_input();
    let mut rng = Rng(args.seed);
    let mut seen = HashSet::new();
    let mut findings = Vec::new();
    let start = Instant::now();
    for iteration in 0..args.iters {
        if stats.stop.load(Relaxed) {
            break;
        }
        let input = mutate(&seed_input, &mut rng);
        vm.write_guest_mem(INPUT_IPA, &input)?;
        vm.set_reg(0, INPUT_IPA)?;
        vm.set_reg(1, input.len() as u64)?;
        let exit = vm.run(limits)?;

        stats.outcomes[outcome(&exit)].fetch_add(1, Relaxed);
        stats.push_serial(vm.serial_output());
        let interesting = !matches!(exit, ExitReason::Halted { .. });
        if interesting && findings.len() < MAX_FINDINGS && seen.insert(describe(&exit)) {
            findings.push(Finding { iteration, exit, input });
            stats.unique_findings.store(findings.len() as u64, Relaxed);
        }

        let reset = Instant::now();
        vm.restore_snapshot()?;
        stats.reset.record(reset.elapsed());
        stats.publish_telemetry(&vm.telemetry());
        stats.execs.store(iteration + 1, Relaxed);
    }
    Ok((findings, start.elapsed()))
}

/// Index into [`OUTCOMES`].
fn outcome(exit: &ExitReason) -> usize {
    match exit {
        ExitReason::Halted { .. } => 0,
        ExitReason::GuestPanic { .. } => 1,
        ExitReason::UnmappedMemoryFault { .. } => 2,
        ExitReason::IllegalInstruction { .. } => 3,
        ExitReason::UnknownHypercall(_) => 4,
        ExitReason::Timeout => 5,
        ExitReason::ExitLimitExceeded => 6,
        ExitReason::SnapshotRequested => 7,
    }
}

pub fn describe(exit: &ExitReason) -> String {
    match exit {
        ExitReason::Halted { code } => format!("halted, code {code:#x}"),
        ExitReason::GuestPanic { code } => format!("guest panic, code {code:#x}"),
        ExitReason::UnmappedMemoryFault { ipa, is_write } => {
            let access = if *is_write { "write to" } else { "read from" };
            format!("{access} unmapped address {ipa:#x}")
        }
        ExitReason::IllegalInstruction { esr, pc } => {
            let class = noresidue_core::esr::exception_class(*esr);
            format!("illegal instruction at {pc:#x}, esr {esr:#x} (class {class:#04x})")
        }
        ExitReason::UnknownHypercall(imm) => format!("unknown hypercall {imm:#x}"),
        ExitReason::Timeout => "timeout".into(),
        ExitReason::ExitLimitExceeded => "exit limit exceeded".into(),
        ExitReason::SnapshotRequested => "snapshot requested".into(),
    }
}

fn report(args: &FuzzArgs, stats: &Stats, findings: &[Finding], elapsed: Duration) {
    let execs = stats.execs.load(Relaxed);
    let secs = elapsed.as_secs_f64();
    println!("{execs} execs in {secs:.2} s, {:.0} execs/sec, seed {}", execs as f64 / secs, args.seed);
    if let Some([p50, p95, p99]) = stats.reset.percentiles([50.0, 95.0, 99.0]) {
        println!("reset latency: p50 {p50:.1} us, p95 {p95:.1} us, p99 {p99:.1} us");
    }
    println!("\noutcomes");
    for (name, count) in OUTCOMES.iter().zip(&stats.outcomes) {
        let count = count.load(Relaxed);
        if count > 0 {
            println!("  {name:<20} {count:>10}");
        }
    }
    println!("\nESR_EL2 exits");
    for (class, name, count) in exit_table(stats) {
        println!("  {class:<5} {name:<24} {count:>10}");
    }
    println!("\n{} unique findings", findings.len());
    for f in findings.iter().take(20) {
        println!("  #{:<8} {}\n            input {}", f.iteration, describe(&f.exit), hex(&f.input));
    }
    if findings.len() > 20 {
        println!("  and {} more", findings.len() - 20);
    }
}

/// Exception class, meaning and count of each kind of VM exit.
pub fn exit_table(stats: &Stats) -> [(&'static str, &'static str, u64); 4] {
    [
        ("0x16", "HVC", stats.hvc.load(Relaxed)),
        ("0x24", "data abort: UART write", stats.uart.load(Relaxed)),
        ("0x24", "data abort: dirty page", stats.dirty.load(Relaxed)),
        ("other", "everything else", stats.other.load(Relaxed)),
    ]
}

fn hex(bytes: &[u8]) -> String {
    const SHOWN: usize = 48;
    let mut out = String::new();
    for byte in bytes.iter().take(SHOWN) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > SHOWN {
        let _ = write!(out, "... ({} bytes)", bytes.len());
    }
    out
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform enough for picking offsets. `bound` must not be zero.
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

fn mutate(seed: &[u8], rng: &mut Rng) -> Vec<u8> {
    const INTERESTING: [u8; 8] = [0x00, 0x01, 0x04, 0x10, 0x7f, 0x80, 0xfe, 0xff];
    let mut input = seed.to_vec();
    for _ in 0..=rng.below(4) {
        if input.is_empty() {
            input.push(rng.next() as u8);
            continue;
        }
        let at = rng.below(input.len());
        match rng.below(7) {
            0 => input[at] ^= 1 << rng.below(8),
            1 => input[at] = rng.next() as u8,
            2 => input[at] = INTERESTING[rng.below(INTERESTING.len())],
            // Small values, such as record types and lengths.
            3 => input[at] = rng.below(16) as u8,
            4 => input.truncate(at),
            5 => input.insert(at, rng.next() as u8),
            _ => {
                let end = at + 1 + rng.below((input.len() - at).min(64));
                let chunk = input[at..end].to_vec();
                input.extend(chunk);
            }
        }
    }
    input.truncate(MAX_INPUT);
    input
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutations_are_reproducible_and_bounded() {
        let seed = vec![7; MAX_INPUT];
        let (mut a, mut b, mut c) = (Rng(1), Rng(1), Rng(2));
        let mut differs = false;
        for _ in 0..1_000 {
            let input = mutate(&seed, &mut a);
            assert!(input.len() <= MAX_INPUT);
            assert_eq!(input, mutate(&seed, &mut b));
            differs |= input != mutate(&seed, &mut c);
        }
        assert!(differs);
        mutate(&[], &mut a);
    }
}
