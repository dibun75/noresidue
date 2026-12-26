//! `noresidue`: run and fuzz bare-metal AArch64 payloads in a snapshotting microVM.

mod audit;
mod compares;
mod coverage;
mod fuzz;
mod lines;
mod stats;
mod target;
mod triage;
mod tui;
mod workers;

use clap::{Args, Parser, Subcommand, ValueEnum};
use noresidue_core::{ExitReason, RunLimits, VmConfig};
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use target::Target;

#[derive(Parser)]
#[command(name = "noresidue", version, about = "Snapshot-and-reset microVM for Apple Silicon")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run one guest to completion and print what it did.
    ///
    /// Exits with 0 if the guest halted cleanly, 2 if it stopped any other way,
    /// and 1 if the VM itself failed.
    Run(RunArgs),
    /// Fuzz a target, restoring a snapshot between inputs.
    ///
    /// Inputs that reach new code are kept and mutated further. Every crash is
    /// run again in a new VM before it is reported.
    Fuzz(FuzzArgs),
    /// Check that a reset leaves nothing behind on this Mac.
    ///
    /// Runs random programs, resets, and compares everything the next run can see
    /// with a VM in which nothing else ran. Exits with 2 if anything differs.
    Audit(AuditArgs),
}

#[derive(Args)]
struct AuditArgs {
    /// Random programs to run.
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u64).range(1..))]
    trials: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Also write the result to this file, as Markdown.
    #[arg(long)]
    report: Option<PathBuf>,
    /// Audit the audit: leave out each step of the reset in turn, and check that
    /// it is noticed. Needs a build with `--features self-test`.
    #[arg(long)]
    self_test: bool,
}

#[derive(Args)]
struct RunArgs {
    /// Built-in guest to run.
    #[arg(value_enum, default_value_t = Payload::HelloUart, conflicts_with = "file")]
    payload: Payload,
    /// Run this AArch64 ELF or raw binary instead. Raw ones are loaded and entered
    /// at 0x40000000.
    #[arg(long)]
    file: Option<PathBuf>,
    /// Pass this file to the guest after its first snapshot request, the way
    /// `fuzz` does. Reproduces a crash that `fuzz --save` wrote.
    #[arg(long)]
    input: Option<PathBuf>,
    /// Pages dirtied by the two snapshot-dirty guests.
    #[arg(long, default_value_t = 64, value_parser = clap::value_parser!(u32).range(0..=512))]
    pages: u32,
    /// Guest RAM in MiB.
    #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u32).range(1..=4096))]
    ram_mib: u32,
    /// Stop the guest after this many milliseconds.
    #[arg(long, default_value_t = 1_000)]
    timeout_ms: u64,
    /// Stop the guest after this many VM exits.
    #[arg(long, default_value_t = 1_000_000)]
    max_exits: u64,
}

#[derive(Args)]
struct FuzzArgs {
    /// Inputs to run.
    #[arg(long, default_value_t = 10_000, value_parser = clap::value_parser!(u64).range(1..))]
    iters: u64,
    /// AArch64 ELF or raw binary to fuzz instead of the built-in parser.
    #[arg(long)]
    target: Option<PathBuf>,
    /// Directory of inputs to start from.
    #[arg(long)]
    corpus: Option<PathBuf>,
    /// Directory to write the crashing inputs to.
    #[arg(long)]
    save: Option<PathBuf>,
    /// Directory that keeps every input that reached new code. The next run with
    /// the same directory continues from them.
    #[arg(long)]
    resume: Option<PathBuf>,
    /// Write a web page that shows which lines of the source were reached.
    #[arg(long, value_name = "FILE", conflicts_with = "no_coverage")]
    coverage_html: Option<PathBuf>,
    /// Do not learn values from the comparisons that the target makes.
    #[arg(long)]
    no_compares: bool,
    /// Do not track which code the inputs reach.
    #[arg(long)]
    no_coverage: bool,
    /// Seed for the mutator. The same seed generates the same inputs.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Processes to fuzz with, each with a VM of its own; 0 means one per core.
    /// They share what they find, so only a single one is reproducible.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(0..=64))]
    jobs: u32,
    /// This process is worker number N of another one.
    #[arg(long, hide = true)]
    worker: Option<u32>,
    /// Show a live dashboard.
    #[arg(long)]
    tui: bool,
    /// Treat an input as a hang after this many milliseconds.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..))]
    timeout_ms: u64,
}

#[derive(Clone, Copy, ValueEnum)]
enum Payload {
    HelloUart,
    SnapshotDirtyStorm,
    SnapshotDirtyScattered,
    FuzzParserTarget,
    AdversarialOobWrite,
    AdversarialOobRead,
    AdversarialIllegalInsn,
    AdversarialInfiniteLoop,
    AdversarialUartFlood,
    AdversarialXzrMmioStore,
    AdversarialSelfModifyingCode,
}

impl Payload {
    fn code(self, pages: u32) -> Vec<u8> {
        match self {
            Self::HelloUart => noresidue_guests::hello_uart(),
            Self::SnapshotDirtyStorm => noresidue_guests::snapshot_dirty_storm(pages),
            Self::SnapshotDirtyScattered => noresidue_guests::snapshot_dirty_scattered(pages),
            Self::FuzzParserTarget => noresidue_guests::fuzz_parser_target(),
            Self::AdversarialOobWrite => noresidue_guests::adversarial_oob_write(),
            Self::AdversarialOobRead => noresidue_guests::adversarial_oob_read(),
            Self::AdversarialIllegalInsn => noresidue_guests::adversarial_illegal_insn(),
            Self::AdversarialInfiniteLoop => noresidue_guests::adversarial_infinite_loop(),
            Self::AdversarialUartFlood => noresidue_guests::adversarial_uart_flood(),
            Self::AdversarialXzrMmioStore => noresidue_guests::adversarial_xzr_mmio_store(),
            Self::AdversarialSelfModifyingCode => noresidue_guests::adversarial_self_modifying_code(),
        }
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Run(args) => run(&args),
        Command::Fuzz(args) => fuzz::command(&args),
        Command::Audit(args) => audit::command(&args),
    };
    result.unwrap_or_else(|err| {
        eprintln!("noresidue: {err}");
        ExitCode::FAILURE
    })
}

fn run(args: &RunArgs) -> Result<ExitCode, Box<dyn Error>> {
    let target = match &args.file {
        Some(path) => Target::read(path)?,
        None => Target::raw(args.payload.code(args.pages)),
    };
    let input = args.input.as_deref().map(std::fs::read).transpose()?;
    let ram_size = args.ram_mib as usize * 1024 * 1024;
    let mut vm = target.load(VmConfig { ram_size, ..VmConfig::default() })?;
    let limits = RunLimits {
        max_exits: args.max_exits,
        timeout: Duration::from_millis(args.timeout_ms),
    };

    let mut snapshots = 0;
    let exit = loop {
        match vm.run(limits)? {
            // Each request restarts the limits, so a guest that only ever asks
            // for snapshots has to be stopped here.
            ExitReason::SnapshotRequested if snapshots < 1_000 => {
                vm.take_snapshot()?;
                if let (0, Some(input)) = (snapshots, &input) {
                    fuzz::inject(&mut vm, input)?;
                }
                snapshots += 1;
            }
            exit => break exit,
        }
    };

    let t = vm.telemetry();
    println!("exit:      {}", triage::describe_stop(&target, &vm, &exit)?);
    let pc = triage::site(&vm, &exit)?.location().map_or_else(|| vm.pc(), Ok)?;
    println!("stopped:   {}", target.place(pc));
    println!("serial:    {:?}", String::from_utf8_lossy(vm.serial_output()));
    if vm.serial_dropped() > 0 {
        println!("           {} more bytes were dropped", vm.serial_dropped());
    }
    println!(
        "vm exits:  {} ({} hvc, {} uart writes, {} dirty-page faults, {} other)",
        t.total_exits, t.hvc_exits, t.mmio_uart_writes, t.dirty_page_faults, t.other_exits
    );
    println!("snapshots: {snapshots}");
    Ok(match exit {
        ExitReason::Halted { .. } => ExitCode::SUCCESS,
        _ => ExitCode::from(2),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn arguments_are_consistent() {
        Cli::command().debug_assert();
    }
}
