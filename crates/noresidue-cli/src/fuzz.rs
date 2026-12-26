//! The fuzz loop: mutate, inject, run, classify, restore.

use crate::compares::Patch;
use crate::stats::{Stats, OUTCOMES};
use crate::target::Target;
use crate::triage::{describe_stop, outcome, site, triage, Site};
use crate::workers::{self, Worker};
use crate::{compares, coverage, tui, FuzzArgs};
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, VmError};
use std::collections::HashSet;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

pub const MAX_INPUT: usize = 4096;
/// Far more than any input should need, so hitting it means a runaway guest.
const MAX_EXITS: u64 = 100_000;
/// Bounds memory if every crash looks new, such as one per wild jump.
const MAX_FINDINGS: usize = 256;

pub struct Limits {
    /// For one input.
    pub run: RunLimits,
    /// For the code before the snapshot request, which may set up a lot.
    pub boot: RunLimits,
}

impl Limits {
    fn new(args: &FuzzArgs) -> Self {
        let timeout = Duration::from_millis(args.timeout_ms);
        Self {
            run: RunLimits { max_exits: MAX_EXITS, timeout },
            boot: RunLimits { max_exits: MAX_EXITS, timeout: Duration::from_secs(5) },
        }
    }
}

pub struct Finding {
    pub iteration: u64,
    pub site: Site,
    /// Filled in, like all below, by [`triage`].
    pub what: String,
    /// The shortest input known to do it.
    pub input: Vec<u8>,
    original_len: usize,
    pub verdict: Verdict,
}

impl Finding {
    pub fn new(iteration: u64, site: Site, input: Vec<u8>) -> Self {
        let original_len = input.len();
        let verdict = Verdict::Confirmed;
        Self { iteration, site, what: String::new(), input, original_len, verdict }
    }

    pub fn is_confirmed(&self) -> bool {
        matches!(self.verdict, Verdict::Confirmed)
    }
}

/// What a finding does in a VM that has run nothing else.
pub enum Verdict {
    /// The same, both there and after a reset.
    Confirmed,
    /// Finishes when given more time.
    Slow(Duration),
    Different(String),
}

/// Whoever wants to know what the loop finds.
pub trait Link {
    /// An input that another worker found worth keeping.
    fn received(&mut self) -> Option<Vec<u8>>;
    fn covered(&mut self, points: &[u64], input: &[u8]) -> io::Result<()>;
    /// `label` says what and where.
    fn found(&mut self, finding: Finding, label: String) -> io::Result<()>;
    /// Called after every input.
    fn tick(&mut self, stats: &Stats) -> io::Result<()>;
    fn finish(&mut self, stats: &Stats) -> io::Result<()>;
    fn is_stopped(&self) -> bool;
}

/// The only worker, in this process.
struct Alone<'a> {
    stats: &'a Stats,
    resume: Option<PathBuf>,
    found: Found,
}

/// What the workers found together.
#[derive(Default)]
pub struct Found {
    pub findings: Vec<Finding>,
    /// Inputs that reached new code.
    pub kept: usize,
    pub covered: HashSet<u64>,
}

impl Link for Alone<'_> {
    fn received(&mut self) -> Option<Vec<u8>> {
        None
    }

    fn covered(&mut self, points: &[u64], input: &[u8]) -> io::Result<()> {
        self.stats.covered.fetch_add(points.len() as u64, Relaxed);
        self.found.covered.extend(points);
        self.found.kept += 1;
        if let Some(dir) = &self.resume {
            keep(dir, input)?;
        }
        Ok(())
    }

    fn found(&mut self, finding: Finding, label: String) -> io::Result<()> {
        self.stats.push_crash(label);
        self.found.findings.push(finding);
        Ok(())
    }

    fn tick(&mut self, _: &Stats) -> io::Result<()> {
        Ok(())
    }

    fn finish(&mut self, _: &Stats) -> io::Result<()> {
        Ok(())
    }

    fn is_stopped(&self) -> bool {
        self.stats.stop.load(Relaxed)
    }
}

struct Campaign {
    target: Target,
    found: Found,
    elapsed: Duration,
    blocks: Vec<u64>,
    jobs: u32,
}

pub fn command(args: &FuzzArgs) -> Result<ExitCode, Box<dyn Error>> {
    if let Some(worker) = args.worker {
        return work(args, worker);
    }
    if args.tui && !io::stdout().is_terminal() {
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
        save(dir, &campaign.target, &campaign.found.findings)?;
    }
    if let Some(file) = &args.coverage_html {
        let Campaign { target, found, blocks, .. } = &campaign;
        let page = coverage::page(target, blocks, &found.covered, &found.findings)
            .ok_or("--coverage-html needs a target from targets/build.sh")?;
        std::fs::write(file, page).map_err(|err| format!("{}: {err}", file.display()))?;
    }
    Ok(ExitCode::SUCCESS)
}

pub fn jobs(args: &FuzzArgs) -> io::Result<u32> {
    match args.jobs {
        0 => Ok(std::thread::available_parallelism()?.get() as u32),
        jobs => Ok(jobs),
    }
}

fn read_target(args: &FuzzArgs) -> Result<Target, Box<dyn Error>> {
    match &args.target {
        Some(path) => Target::read(path),
        None => Ok(Target::raw(noresidue_guests::fuzz_parser_target())),
    }
}

fn fuzz(args: &FuzzArgs, stats: &Stats) -> Result<Campaign, Box<dyn Error>> {
    let target = read_target(args)?;
    let blocks = if args.no_coverage { Vec::new() } else { target.blocks() };
    if let Some(dir) = &args.resume {
        std::fs::create_dir_all(dir)?;
    }
    let jobs = jobs(args)?;
    let start = Instant::now();
    let mut found = if jobs == 1 {
        let resume = args.resume.clone();
        let mut alone = Alone { stats, resume, found: Found::default() };
        fuzz_loop(args, &target, args.iters, args.seed, stats, &mut alone)?;
        alone.found
    } else {
        // Better one complaint about a broken target than one from each worker.
        drop(target.boot(VmConfig::default(), Limits::new(args).boot)?);
        workers::run(jobs, args.resume.clone(), stats)?
    };
    let elapsed = start.elapsed();
    stats.checking.store(true, Relaxed);
    triage(&target, &mut found.findings, &Limits::new(args))?;
    Ok(Campaign { target, found, elapsed, blocks, jobs })
}

/// The whole life of one worker process.
fn work(args: &FuzzArgs, worker: u32) -> Result<ExitCode, Box<dyn Error>> {
    let jobs = jobs(args)?;
    let (n, jobs) = (u64::from(worker), u64::from(jobs));
    let share = args.iters / jobs + u64::from(n < args.iters % jobs);
    let seed = args.seed ^ n << 32;
    let mut link = Worker::new(worker);
    fuzz_loop(args, &read_target(args)?, share, seed, &Stats::new(), &mut link)?;
    Ok(ExitCode::SUCCESS)
}

fn fuzz_loop(
    args: &FuzzArgs,
    target: &Target,
    iterations: u64,
    seed: u64,
    stats: &Stats,
    link: &mut impl Link,
) -> Result<(), Box<dyn Error>> {
    let limits = Limits::new(args);
    let mut corpus = match &args.corpus {
        Some(dir) => read_corpus(dir)?,
        None if args.target.is_some() => vec![Vec::new()],
        None => vec![noresidue_guests::fuzz_seed_input()],
    };
    let resumed = match &args.resume {
        Some(dir) => read_inputs(dir)?,
        None => Vec::new(),
    };
    // A run that continues must not try the inputs of the first one again.
    let mut rng = Rng(seed ^ (resumed.len() as u64) << 40);
    corpus.extend(resumed);
    let seeds = corpus.len() as u64;
    // Changes to try, each to one input of the corpus.
    let mut learned = Vec::new();
    let mut vm = target.boot(VmConfig::default(), limits.boot)?;
    let blocks = if args.no_coverage { Vec::new() } else { target.blocks() };
    vm.set_coverage_points(&blocks)?;

    let mut seen = HashSet::new();
    for iteration in 0..iterations {
        if link.is_stopped() {
            break;
        }
        // The seeds themselves go first.
        let received = if iteration < seeds { None } else { link.received() };
        let is_ours = received.is_none();
        let input = if let Some(input) = received {
            input
        } else if iteration < seeds {
            corpus[iteration as usize].clone()
        } else if !learned.is_empty() && rng.below(2) == 0 {
            // Any of them, because one input alone can give thousands.
            let (parent, patch): (usize, Patch) = learned.swap_remove(rng.below(learned.len()));
            patch.apply(&corpus[parent])
        } else {
            mutate(&corpus[rng.below(corpus.len())], &mut rng)
        };
        inject(&mut vm, &input)?;
        let exit = vm.run(limits.run)?;

        stats.outcomes[outcome(&exit)].fetch_add(1, Relaxed);
        stats.push_serial(vm.serial_output());
        let reached = vm.take_new_coverage();
        let is_useful = !reached.is_empty();
        if is_useful {
            if is_ours {
                link.covered(&reached, &input)?;
            }
            if iteration >= seeds {
                corpus.push(input.clone());
            }
        }
        if !matches!(exit, ExitReason::Halted { .. }) && seen.len() < MAX_FINDINGS {
            let site = site(&vm, &exit)?;
            if seen.insert(site) {
                let place = site.location().map(|pc| target.place(pc)).unwrap_or_default();
                // The address is in the final report, and here lines are short.
                let place = place.split(" (").next().unwrap_or_default();
                let label = format!("{} {place}", describe_stop(target, &vm, &exit)?);
                link.found(Finding::new(iteration, site, input.clone()), label)?;
            }
        }

        let reset = Instant::now();
        vm.restore_snapshot()?;
        stats.reset.record(reset.elapsed());
        if let Some(table) = target.compares.filter(|_| is_useful && is_ours && !args.no_compares) {
            let parent = if iteration < seeds { iteration as usize } else { corpus.len() - 1 };
            let patches = compares::learn(&mut vm, table, &input, limits.run)?;
            learned.extend(patches.into_iter().map(|patch| (parent, patch)));
        }
        stats.publish_telemetry(&vm.telemetry());
        stats.execs.fetch_add(1, Relaxed);
        link.tick(stats)?;
    }
    link.finish(stats)?;
    Ok(())
}

/// Passes an input to a target that has asked for its snapshot. It ends where
/// RAM ends, so that reading past it faults.
pub fn inject(vm: &mut Vm, input: &[u8]) -> Result<(), VmError> {
    let ipa = vm.ram_end() - input.len() as u64;
    vm.write_guest_mem(ipa, input)?;
    vm.set_reg(0, ipa)?;
    vm.set_reg(1, input.len() as u64)
}

fn read_corpus(dir: &Path) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let corpus = read_inputs(dir)?;
    if corpus.is_empty() {
        return Err(format!("{}: no inputs", dir.display()).into());
    }
    Ok(corpus)
}

/// Adds an input to the directory for the next run.
pub fn keep(dir: &Path, input: &[u8]) -> io::Result<()> {
    let hash = input.iter().fold(0xcbf2_9ce4_8422_2325, |hash: u64, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    let path = dir.join(format!("{hash:016x}"));
    if path.exists() {
        return Ok(());
    }
    // Other workers may be reading the directory, and must not see half a file.
    let unfinished = dir.join(".unfinished");
    std::fs::write(&unfinished, input)?;
    std::fs::rename(unfinished, path)
}

fn read_inputs(dir: &Path) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))? {
        let path = entry?.path();
        let is_hidden = path.file_name().is_some_and(|name| name.as_encoded_bytes()[0] == b'.');
        if path.is_file() && !is_hidden {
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
    Ok(corpus)
}

/// Writes each confirmed crash to a file named after its kind and place.
fn save(dir: &Path, target: &Target, findings: &[Finding]) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir_all(dir)?;
    for f in findings.iter().filter(|f| f.is_confirmed()) {
        let mut name = OUTCOMES[f.site.kind].replace(' ', "-");
        if let Some(pc) = f.site.location() {
            // Symbols can hold any character, and file names cannot.
            let function = target.function_at(pc).unwrap_or_default();
            let function = function.split('+').next().unwrap_or_default();
            let function = function.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "_");
            let _ = write!(name, "-{pc:x}{}{function}", if function.is_empty() { "" } else { "-" });
        }
        std::fs::write(dir.join(name), &f.input)?;
    }
    Ok(())
}

fn report(args: &FuzzArgs, stats: &Stats, campaign: &Campaign) {
    let execs = stats.execs.load(Relaxed);
    let secs = campaign.elapsed.as_secs_f64();
    let jobs = match campaign.jobs {
        1 => String::new(),
        jobs => format!(", {jobs} processes"),
    };
    println!("{execs} execs in {secs:.2} s, {:.0} execs/sec, seed {}{jobs}", execs as f64 / secs, args.seed);
    if let Some([p50, p95, p99]) = stats.reset.percentiles([50.0, 95.0, 99.0]) {
        println!("reset latency: p50 {p50:.1} us, p95 {p95:.1} us, p99 {p99:.1} us");
    }
    if !campaign.blocks.is_empty() {
        let covered = stats.covered.load(Relaxed);
        println!("coverage: {covered} of {} blocks, {} inputs kept", campaign.blocks.len(), campaign.found.kept);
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
    let findings = &campaign.found.findings;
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
        let at = match f.site.location() {
            None => String::new(),
            Some(pc) => format!("\n            {}", campaign.target.place(pc)),
        };
        println!("  #{:<8} {}{at}{verdict}", f.iteration, f.what);
        let was = match f.original_len {
            len if len == f.input.len() => String::new(),
            len => format!(", shrunk from {len}"),
        };
        println!("            input {} ({} bytes{was})", hex(&f.input), f.input.len());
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
    const SHOWN: usize = 32;
    let mut out = String::new();
    for byte in bytes.iter().take(SHOWN) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > SHOWN {
        out += "...";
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
