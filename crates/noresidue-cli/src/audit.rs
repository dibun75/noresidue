//! `noresidue audit`: does the reset leave anything behind on this Mac?

use crate::AuditArgs;
use noresidue_audit::{audit_with, survey, Options, Report, Survey, RAM_SIZE};
use noresidue_core::{Vm, VmConfig};
use std::error::Error;
use std::fmt::Write as _;
use std::process::{Command, ExitCode};

pub fn command(args: &AuditArgs) -> Result<ExitCode, Box<dyn Error>> {
    let survey = survey(vm)?;
    let options = Options { trials: args.trials, seed: args.seed, ..Options::default() };
    let report = audit_with(&survey, options, vm)?;
    let mut text = describe(&survey, &report, args.seed);
    if args.self_test {
        text += &self_test(&survey)?;
    }
    print!("{text}");
    if let Some(path) = &args.report {
        std::fs::write(path, &text).map_err(|err| format!("{}: {err}", path.display()))?;
    }
    Ok(if report.residues.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(2) })
}

fn vm() -> noresidue_audit::Result<Vm> {
    Ok(Vm::new(VmConfig { ram_size: RAM_SIZE, ..VmConfig::default() })?)
}

/// Markdown, with nothing in it that identifies the machine's owner.
fn describe(survey: &Survey, report: &Report, seed: u64) -> String {
    let mut out = String::from("# noresidue audit\n\n");
    let _ = writeln!(out, "- Chip: {}", ask("sysctl", &["-n", "machdep.cpu.brand_string"]));
    let _ = writeln!(out, "- macOS: {}", ask("sw_vers", &["-productVersion"]));
    let _ = writeln!(out, "- noresidue: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "- Registers compared: {} system registers, of which a guest can change {}, plus X0-X30, \
         PC, SP and Q0-Q31",
        report.readable, report.writable
    );
    let _ = writeln!(out, "- Also compared: all of RAM, the instruction cache and the TLB");
    if !survey.unstable.is_empty() {
        let names: Vec<_> = survey.unstable.iter().map(|r| r.to_string()).collect();
        let _ = writeln!(out, "- Not comparable, because they change by themselves: {}", names.join(", "));
    }
    let _ = writeln!(out, "- Trials: {} random programs, seed {seed}\n", report.trials);
    if report.residues.is_empty() {
        out += "**No residue.** After every reset the guest saw what it sees in a new VM.\n";
        return out;
    }
    let _ = writeln!(out, "**{} kinds of residue.**", report.residues.len());
    for residue in &report.residues {
        let _ = writeln!(out, "\n## Trial {}\n\nWhat the guest did:\n", residue.trial);
        if residue.program.is_empty() {
            out += "- nothing but halt\n";
        }
        for op in &residue.program {
            let _ = writeln!(out, "- `{op}`");
        }
        out += "\nWhat the next run could see:\n\n";
        for difference in residue.differences.iter().take(8) {
            let _ = writeln!(out, "- {difference}");
        }
        if !residue.reproduced {
            out += "\nIt did not happen again when this program ran alone.\n";
        }
    }
    out
}

fn ask(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output();
    let text = output.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    text.ok().filter(|t| !t.is_empty()).unwrap_or_else(|| "unknown".into())
}

#[cfg(not(feature = "self-test"))]
fn self_test(_: &Survey) -> Result<String, Box<dyn Error>> {
    Err("--self-test needs a build with --features self-test".into())
}

/// Audits a reset with one step missing, for every step there is.
#[cfg(feature = "self-test")]
fn self_test(survey: &Survey) -> Result<String, Box<dyn Error>> {
    let mut out = String::from(
        "\n## Self-test\n\nEach line is an audit of a reset with one step left out on purpose.\n\n\
         | step left out | result | shortest program that shows it |\n|---|---|---|\n",
    );
    let (mut caught, mut missed) = (0, 0);
    for (step, outcome) in noresidue_audit::self_test(survey, vm)? {
        use noresidue_audit::Outcome;
        let row = match outcome {
            Outcome::Caught(residue) => {
                caught += 1;
                let program: Vec<_> = residue.program.iter().map(|op| op.to_string()).collect();
                let program = if program.is_empty() { "halt".into() } else { program.join("; ") };
                format!("caught in trial {} | `{program}`", residue.trial)
            }
            Outcome::Missed => {
                missed += 1;
                "**MISSED** | ".into()
            }
            Outcome::Unobservable => "nothing to catch: a guest cannot change it here | ".into(),
        };
        let _ = writeln!(out, "| {step} | {row} |");
    }
    let _ = writeln!(out, "\n{caught} caught, {missed} missed.");
    Ok(out)
}
