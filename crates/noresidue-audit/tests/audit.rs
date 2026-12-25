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
    use noresidue_audit::{self_test, Outcome};
    let outcomes = self_test(&survey(vm).unwrap(), vm).unwrap();
    let named = |wanted: fn(&Outcome) -> bool| -> Vec<&str> {
        outcomes.iter().filter(|(_, o)| wanted(o)).map(|(name, _)| name.as_str()).collect()
    };
    assert_eq!(named(|o| matches!(o, Outcome::Missed)), [""; 0]);
    // On an M1 these are AMAIR_EL1 and AFSR0_EL1.
    assert!(named(|o| matches!(o, Outcome::Unobservable)).len() <= 4);
}
