//! What a crash is, how small its input can get, and whether it is real.

use crate::fuzz::{inject, Finding, Limits, Verdict};
use crate::stats::OUTCOMES;
use crate::target::Target;
use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, VmError};
use std::error::Error;
use std::time::Instant;

/// How `targets/crt0.S` and `targets/asan.c` say why they gave up.
const ASSERTION: u64 = 0xa55e;
const ABORT: u64 = 0xab04;
/// Then `X1` is the address, `X2` the size, `X3` is 0 for a
/// read, 1 for a write and 2 for `free`, and `X4` is
/// the shadow byte that forbids it.
const SANITIZER: u64 = 0xa5a1;

/// Runs that shrinking may take, for one crash and for all of them. Not a time,
/// so that the same seed gives the same report.
const MAX_SHRINK_RUNS: u64 = 20_000;
const MAX_ALL_SHRINK_RUNS: u64 = 200_000;
/// How many runs one that ends in a timeout counts for.
const TIMEOUT_COST: u64 = 100;

/// The kind of exit and where it happened, which is what makes a crash the same
/// as another one. The address it touched is not: one bug can touch thousands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Site {
    /// Index into [`OUTCOMES`].
    pub kind: usize,
    /// The instruction, or 0 if the guest was stopped wherever it happened to be.
    pub pc: u64,
    /// For a panic, who called the panic function, according to `X30`.
    pub caller: u64,
}

impl Site {
    pub fn location(&self) -> Option<u64> {
        match self {
            Self { pc: 0, .. } => None,
            Self { caller: 0, pc, .. } => Some(*pc),
            // The call is the instruction before the one it returns to.
            Self { caller, .. } => Some(caller.wrapping_sub(4)),
        }
    }

    fn is_a_limit(&self) -> bool {
        self.pc == 0
    }
}

pub fn site(vm: &Vm, exit: &ExitReason) -> Result<Site, VmError> {
    let pc = match exit {
        ExitReason::IllegalInstruction { pc, .. } => *pc,
        ExitReason::Timeout | ExitReason::ExitLimitExceeded => 0,
        _ => vm.pc()?,
    };
    let caller = match exit {
        ExitReason::GuestPanic { .. } => vm.get_reg(30)?,
        _ => 0,
    };
    Ok(Site { kind: outcome(exit), pc, caller })
}

/// Index into [`OUTCOMES`].
pub fn outcome(exit: &ExitReason) -> usize {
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

/// [`describe`], with what the stopped VM and the target can add.
pub fn describe_stop(target: &Target, vm: &Vm, exit: &ExitReason) -> Result<String, VmError> {
    Ok(match exit {
        ExitReason::GuestPanic { code: ASSERTION } => "assertion failed".into(),
        ExitReason::GuestPanic { code: ABORT } => "abort called".into(),
        ExitReason::GuestPanic { code: SANITIZER } => {
            let (size, address, why) = (vm.get_reg(2)?, vm.get_reg(1)?, vm.get_reg(4)? as u8);
            let access = match vm.get_reg(3)? {
                0 => "read",
                1 => "write",
                _ if why == 0xfd => return Ok(format!("double-free of {address:#x}")),
                _ => return Ok(format!("free of {address:#x}, which malloc did not return")),
            };
            let bug = match why {
                0xfa | 0xfb => "heap-buffer-overflow",
                0xf4 => "input-buffer-overflow",
                0xfd => "heap-use-after-free",
                0xf1..=0xf3 => "stack-buffer-overflow",
                0xf8 => "stack-use-after-scope",
                0xf9 => "global-buffer-overflow",
                _ => "invalid access",
            };
            let s = if size == 1 { "" } else { "s" };
            format!("{bug}, {access} of {size} byte{s} at {address:#x}")
        }
        // The check of an address reads its shadow, which only RAM has. Just past
        // RAM, though, a read past the end of the input is far more likely.
        ExitReason::UnmappedMemoryFault { ipa, is_write: false }
            if !(vm.ram_end()..vm.ram_end() + (1 << 20)).contains(ipa) =>
        {
            match target.shadowed(*ipa) {
                Some(address) => format!("access to unmapped address {address:#x} or up to 7 above"),
                None => describe(exit),
            }
        }
        _ => describe(exit),
    })
}

/// Shrinks the input of each finding, then runs it in a VM that has run nothing
/// else, and once more after a reset.
pub fn triage(
    target: &Target,
    findings: &mut [Finding],
    limits: &Limits,
) -> Result<(), Box<dyn Error>> {
    if findings.is_empty() {
        return Ok(());
    }
    // A process can only have one VM at a time, so shrinking comes first.
    let mut vm = target.boot(VmConfig::default(), limits.boot)?;
    let mut budget = MAX_ALL_SHRINK_RUNS;
    let mut shrunk = Vec::new();
    for finding in findings.iter() {
        let mut runs = budget.min(MAX_SHRINK_RUNS);
        budget -= runs;
        shrunk.push(match finding.site.is_a_limit() {
            true => finding.input.clone(),
            false => shrink(&finding.input, |input| {
                if runs == 0 {
                    return Ok(false);
                }
                runs -= 1;
                inject(&mut vm, input)?;
                let exit = vm.run(limits.run)?;
                if exit == ExitReason::Timeout {
                    runs = runs.saturating_sub(TIMEOUT_COST);
                }
                let same = site(&vm, &exit)? == finding.site;
                vm.restore_snapshot()?;
                Ok::<_, VmError>(same)
            })?,
        });
        budget += runs;
    }
    drop(vm);
    for (finding, shrunk) in findings.iter_mut().zip(shrunk) {
        let original = std::mem::replace(&mut finding.input, shrunk);
        replay(target, finding, limits)?;
        if !finding.is_confirmed() && finding.input != original {
            finding.input = original;
            replay(target, finding, limits)?;
        }
    }
    Ok(())
}

fn replay(target: &Target, finding: &mut Finding, limits: &Limits) -> Result<(), Box<dyn Error>> {
    let mut vm = target.boot(VmConfig::default(), limits.boot)?;
    let is_timeout = OUTCOMES[finding.site.kind] == "timeout";
    let patience = if is_timeout { 20 } else { 1 };
    let run = RunLimits { timeout: limits.run.timeout * patience, ..limits.run };
    finding.verdict = Verdict::Confirmed;
    for _ in 0..if is_timeout { 1 } else { 2 } {
        inject(&mut vm, &finding.input)?;
        let start = Instant::now();
        let exit = vm.run(run)?;
        let what = describe_stop(target, &vm, &exit)?;
        if site(&vm, &exit)? != finding.site {
            finding.what = OUTCOMES[finding.site.kind].into();
            finding.verdict = match exit {
                ExitReason::Halted { .. } if is_timeout => Verdict::Slow(start.elapsed()),
                _ => Verdict::Different(what),
            };
            return Ok(());
        }
        finding.what = what;
        vm.restore_snapshot()?;
    }
    Ok(())
}

/// Removes ever smaller pieces, then zeroes what cannot be removed, for as long
/// as the result still `crashes`.
fn shrink<E>(
    input: &[u8],
    mut crashes: impl FnMut(&[u8]) -> Result<bool, E>,
) -> Result<Vec<u8>, E> {
    let mut best = input.to_vec();
    let mut piece = best.len().div_ceil(2);
    while piece > 0 {
        let mut at = 0;
        let before = best.len();
        while at < best.len() {
            let end = (at + piece).min(best.len());
            let shorter = [&best[..at], &best[end..]].concat();
            if crashes(&shorter)? {
                best = shorter;
            } else {
                at = end;
            }
        }
        // Go through the single bytes until none of them can go.
        if piece > 1 || best.len() == before {
            piece /= 2;
        }
    }
    for at in 0..best.len() {
        let old = std::mem::take(&mut best[at]);
        if old != 0 && !crashes(&best)? {
            best[at] = old;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    fn shrunk(input: &[u8], crashes: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let result = shrink(input, |input| Ok::<_, Infallible>(crashes(input)));
        let Ok(result) = result;
        assert!(crashes(&result) || result == input);
        result
    }

    #[test]
    fn shrinking_keeps_only_what_matters() {
        let input: Vec<u8> = (0..200).collect();
        assert_eq!(shrunk(&input, |i| i.contains(&77) && i.contains(&140)), [77, 140]);
        assert_eq!(shrunk(&input, |i| i.len() > 4 && i[4] >= 100), [0, 0, 0, 0, 198]);
        assert_eq!(shrunk(&input, |_| true), []);
        assert_eq!(shrunk(&input, |_| false), input);
        assert_eq!(shrunk(&[], |_| true), []);
    }
}
