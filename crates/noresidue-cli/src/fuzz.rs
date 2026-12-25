//! The fuzz loop: mutate, inject, run, classify, restore.

use crate::stats::{Stats, OUTCOMES};
use crate::target::Target;
use crate::{tui, FuzzArgs};
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, VmError};
use std::collections::HashSet;
use std::error::Error;
use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const MAX_INPUT: usize = 4096;
/// Far more than any input should need, so hitting it means a runaway guest.
const MAX_EXITS: u64 = 100_000;
/// Bounds memory if every crash looks new, such as one per wild address.
const MAX_FINDINGS: usize = 256;

/// For the code before the snapshot request, which may set up a lot.
const BOOT_TIMEOUT: Duration = Duration::from_secs(5);

/// The kind of exit and where it happened, which is what makes a crash the same
/// as another one: the instruction and, for a panic, the caller of the panic
/// function according to `X30`. The address a crash touched is not: one bug can touch thousands.
type Site = (usize, u64, u64);

struct Finding {
    iteration: u64,
    site: Site,
    exit: ExitReason,
    input: Vec<u8>,
    verdict: Verdict,
}

impl Finding {
    fn is_confirmed(&self) -> bool {
        matches!(self.verdict, Verdict::Confirmed)
    }
}

/// What a finding does in a VM that has run nothing else.
enum Verdict {
    /// The same, both there and after a reset.
    Confirmed,
    /// Finishes when given more time.
    Slow(Duration),
    Different(String),
}

struct Campaign {
    findings: Vec<Finding>,
    elapsed: Duration,
    blocks: usize,
    corpus: usize,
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
    let campaign = result?;
    match ui {
        Some(Err(_)) => return Err("the dashboard thread panicked".into()),
        Some(Ok(shown)) => shown?,
        None => {}
    }
    report(args, &stats, &campaign);
    if let Some(dir) = &args.save {
        save(dir, &campaign.findings)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn fuzz(args: &FuzzArgs, stats: &Stats) -> Result<Campaign, Box<dyn Error>> {
    let limits = RunLimits {
        max_exits: MAX_EXITS,
        timeout: Duration::from_millis(args.timeout_ms),
    };
    let target = match &args.target {
        Some(path) => Target::read(path)?,
        None => Target::raw(noresidue_guests::fuzz_parser_target()),
    };
    let mut corpus = match &args.corpus {
        Some(dir) => read_corpus(dir)?,
        None if args.target.is_some() => vec![Vec::new()],
        None => vec![noresidue_guests::fuzz_seed_input()],
    };
    let seeds = corpus.len() as u64;
    let boot_limits = RunLimits { timeout: BOOT_TIMEOUT, ..limits };
    let mut vm = target.boot(VmConfig::default(), boot_limits)?;
    let blocks = if args.no_coverage { Vec::new() } else { target.blocks() };
    vm.set_coverage_points(&blocks)?;

    let mut rng = Rng(args.seed);
    let mut seen = HashSet::new();
    let mut findings = Vec::new();
    let start = Instant::now();
    for iteration in 0..args.iters {
        if stats.stop.load(Relaxed) {
            break;
        }
        // The seeds themselves go first.
        let input = if iteration < seeds {
            corpus[iteration as usize].clone()
        } else {
            mutate(&corpus[rng.below(corpus.len())], &mut rng)
        };
        inject(&mut vm, &input)?;
        let exit = vm.run(limits)?;

        stats.outcomes[outcome(&exit)].fetch_add(1, Relaxed);
        stats.push_serial(vm.serial_output());
        let reached = vm.take_new_coverage().len() as u64;
        if reached > 0 {
            stats.covered.fetch_add(reached, Relaxed);
            if iteration >= seeds {
                corpus.push(input.clone());
            }
        }
        if !matches!(exit, ExitReason::Halted { .. }) && findings.len() < MAX_FINDINGS {
            let site = site(&vm, &exit)?;
            if seen.insert(site) {
                let verdict = Verdict::Confirmed;
                findings.push(Finding { iteration, site, exit, input, verdict });
                stats.unique_findings.store(findings.len() as u64, Relaxed);
            }
        }

        let reset = Instant::now();
        vm.restore_snapshot()?;
        stats.reset.record(reset.elapsed());
        stats.publish_telemetry(&vm.telemetry());
        stats.execs.store(iteration + 1, Relaxed);
    }
    let elapsed = start.elapsed();
    // A process can only have one VM at a time.
    drop(vm);
    for finding in &mut findings {
        finding.verdict = replay(&target, finding, boot_limits, limits)?;
    }
    Ok(Campaign { findings, elapsed, blocks: blocks.len(), corpus: corpus.len() })
}

/// Runs a finding in a new VM, and once more after a reset.
fn replay(
    target: &Target,
    finding: &Finding,
    boot_limits: RunLimits,
    limits: RunLimits,
) -> Result<Verdict, Box<dyn Error>> {
    let mut vm = target.boot(VmConfig::default(), boot_limits)?;
    if finding.exit == ExitReason::Timeout {
        inject(&mut vm, &finding.input)?;
        let start = Instant::now();
        let exit = vm.run(RunLimits { timeout: limits.timeout * 20, ..limits })?;
        return Ok(match exit {
            ExitReason::Timeout => Verdict::Confirmed,
            ExitReason::Halted { .. } => Verdict::Slow(start.elapsed()),
            exit => Verdict::Different(describe(&exit)),
        });
    }
    for _ in 0..2 {
        inject(&mut vm, &finding.input)?;
        let exit = vm.run(limits)?;
        if exit != finding.exit || site(&vm, &exit)? != finding.site {
            return Ok(Verdict::Different(describe(&exit)));
        }
        vm.restore_snapshot()?;
    }
    Ok(Verdict::Confirmed)
}

/// Passes an input to a target that has asked for its snapshot. It ends where
/// RAM ends, so that reading past it faults.
pub fn inject(vm: &mut Vm, input: &[u8]) -> Result<(), VmError> {
    let ipa = vm.ram_end() - input.len() as u64;
    vm.write_guest_mem(ipa, input)?;
    vm.set_reg(0, ipa)?;
    vm.set_reg(1, input.len() as u64)
}

fn site(vm: &Vm, exit: &ExitReason) -> Result<Site, VmError> {
    let pc = match exit {
        ExitReason::IllegalInstruction { pc, .. } => *pc,
        // Stopped wherever it happened to be.
        ExitReason::Timeout | ExitReason::ExitLimitExceeded => 0,
        _ => vm.pc()?,
    };
    let caller = match exit {
        ExitReason::GuestPanic { .. } => vm.get_reg(30)?,
        _ => 0,
    };
    Ok((outcome(exit), pc, caller))
}

fn read_corpus(dir: &Path) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))? {
        let path = entry?.path();
        if path.is_file() {
            paths.push(path);
        }
    }
    // The order must not depend on the file system.
    paths.sort();
    let mut corpus = Vec::new();
    for path in paths {
        let input = std::fs::read(path)?;
        corpus.push(input[..input.len().min(MAX_INPUT)].to_vec());
    }
    if corpus.is_empty() {
        return Err(format!("{}: no inputs", dir.display()).into());
    }
    Ok(corpus)
}

/// Writes each confirmed crash to a file named after its kind and place.
fn save(dir: &Path, findings: &[Finding]) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(dir)?;
    for f in findings.iter().filter(|f| f.is_confirmed()) {
        let (kind, pc, caller) = f.site;
        let pc = if caller == 0 { pc } else { caller };
        let name = format!("{}-{pc:x}", OUTCOMES[kind].replace(' ', "-"));
        std::fs::write(dir.join(name), &f.input)?;
    }
    Ok(())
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
            format!("exception at {pc:#x}, esr {esr:#x} (class {class:#04x})")
        }
        ExitReason::UnknownHypercall(imm) => format!("unknown hypercall {imm:#x}"),
        ExitReason::Timeout => "timeout".into(),
        ExitReason::ExitLimitExceeded => "exit limit exceeded".into(),
        ExitReason::SnapshotRequested => "snapshot requested".into(),
    }
}

fn report(args: &FuzzArgs, stats: &Stats, campaign: &Campaign) {
    let execs = stats.execs.load(Relaxed);
    let secs = campaign.elapsed.as_secs_f64();
    println!("{execs} execs in {secs:.2} s, {:.0} execs/sec, seed {}", execs as f64 / secs, args.seed);
    if let Some([p50, p95, p99]) = stats.reset.percentiles([50.0, 95.0, 99.0]) {
        println!("reset latency: p50 {p50:.1} us, p95 {p95:.1} us, p99 {p99:.1} us");
    }
    if campaign.blocks > 0 {
        let covered = stats.covered.load(Relaxed);
        println!("coverage: {covered} of {} blocks, {} inputs kept", campaign.blocks, campaign.corpus);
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
    let findings = &campaign.findings;
    let confirmed = findings.iter().filter(|f| f.is_confirmed()).count();
    println!("\n{confirmed} unique crashes, each seen again in a new VM");
    for f in findings.iter().take(40) {
        let verdict = match &f.verdict {
            Verdict::Confirmed => String::new(),
            Verdict::Slow(time) => {
                format!(" [not a hang: finishes in {:.0} ms]", time.as_secs_f64() * 1e3)
            }
            Verdict::Different(exit) => format!(" [NOT CONFIRMED: {exit} in a new VM]"),
        };
        let at = match f.site {
            (_, 0, _) => String::new(),
            (_, pc, 0) => format!(", pc {pc:#x}"),
            (_, _, caller) => format!(", called from {caller:#x}"),
        };
        println!("  #{:<8} {}{at}{verdict}", f.iteration, describe(&f.exit));
        println!("            input {}", hex(&f.input));
    }
    if findings.len() > 40 {
        println!("  and {} more", findings.len() - 40);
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
