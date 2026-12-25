//! Run with `--test-threads=1`. The second test needs `--features sabotage`.

use noresidue_audit::{audit_with, survey, Options, Result, RAM_SIZE};
use noresidue_core::{Vm, VmConfig};

fn vm() -> Result<Vm> {
    Ok(Vm::new(VmConfig { ram_size: RAM_SIZE, ..VmConfig::default() })?)
}

#[test]
fn the_restore_leaves_no_residue() {
    let survey = survey(vm).unwrap();
    assert!(survey.writable.len() >= 60, "{}", survey.writable.len());
    let report = audit_with(&survey, Options { trials: 1_000, ..Options::default() }, vm).unwrap();
    assert_eq!(report.trials, 1_000);
    assert!(report.residues.is_empty(), "{:#?}", report.residues);
}

#[cfg(feature = "sabotage")]
#[test]
fn every_skipped_restore_step_is_caught() {
    use noresidue_core::RestoreStep;
    let survey = survey(vm).unwrap();
    let mut missed = Vec::new();
    for step in RestoreStep::all() {
        // Nothing to catch: on an M1 these are AMAIR_EL1 and AFSR0_EL1. SP_EL1
        // has no encoding at EL1, but there is a separate operation for it.
        if matches!(step, RestoreStep::SystemRegister(r) if r != 0xe208 && !survey.can_write(r)) {
            println!("{step:x?}: a guest cannot change it on this CPU");
            continue;
        }
        let options = Options { trials: 5_000, max_residues: 1, ..Options::default() };
        let broken = || {
            let mut vm = vm()?;
            vm.sabotage(step);
            Ok(vm)
        };
        let report = audit_with(&survey, options, broken).unwrap();
        match report.residues.first() {
            None => missed.push(step),
            Some(r) => println!(
                "{step:x?}: trial {}, {} ({})", r.trial,
                r.program.iter().map(|o| o.to_string()).collect::<Vec<_>>().join("; "),
                r.differences.iter().take(2).map(|d| d.what.clone()).collect::<Vec<_>>().join(", ")),
        }
    }
    assert!(missed.is_empty(), "not caught: {missed:x?}");
}
