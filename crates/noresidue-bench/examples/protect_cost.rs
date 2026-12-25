//! Where a full restore spends its time when dirty pages are scattered
//! (finding 12 in `FINDINGS.md`).
//!
//!     cargo run --release -p noresidue-bench --example protect_cost
//!
//! It issues the bulk `hv_vm_protect` itself, right before
//! `full_restore_snapshot`. That leaves the restore's own call with nothing to
//! change, so the two timings separate protection from everything else.

use noresidue_core::{ExitReason, RunLimits, Vm, VmConfig, PAGE_SIZE, RAM_BASE};
use noresidue_guests::{snapshot_dirty_scattered, snapshot_dirty_storm, STORM_BASE_IPA};
use std::time::{Duration, Instant};

const MIB: usize = 1024 * 1024;
const ROUNDS: usize = 41;
const LIMITS: RunLimits = RunLimits { max_exits: 1_000_000, timeout: Duration::from_secs(5) };

const READ_EXEC: u64 = 1 | 4;
const READ_WRITE_EXEC: u64 = READ_EXEC | 2;

#[link(name = "Hypervisor", kind = "framework")]
extern "C" {
    fn hv_vm_protect(ipa: u64, size: usize, flags: u64) -> i32;
}

/// Returns the time taken in microseconds.
fn protect(ipa: u64, size: usize, flags: u64) -> f64 {
    let start = Instant::now();
    // SAFETY: changes stage-2 permissions of this process's own live VM.
    let ret = unsafe { hv_vm_protect(ipa, size, flags) };
    let elapsed = start.elapsed();
    assert_eq!(ret, 0, "hv_vm_protect");
    elapsed.as_secs_f64() * 1e6
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn snapshotted(ram_size: usize, code: &[u8]) -> Vm {
    let mut vm = Vm::new(VmConfig { ram_size, ..VmConfig::default() }).unwrap();
    vm.load_binary(0, code).unwrap();
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::SnapshotRequested);
    vm.take_snapshot().unwrap();
    vm
}

/// The guest dirties `pages`. Returns medians of the bulk protect call and of
/// the rest of the full restore: copy, instruction cache, registers.
fn guest_dirtied(pages: u32, scattered: bool, ram_size: usize) -> (f64, f64) {
    let code =
        if scattered { snapshot_dirty_scattered(pages) } else { snapshot_dirty_storm(pages) };
    let mut vm = snapshotted(ram_size, &code);
    let (mut bulk, mut rest) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: pages.into() });
        bulk.push(protect(RAM_BASE, ram_size, READ_EXEC));
        let start = Instant::now();
        vm.full_restore_snapshot().unwrap();
        rest.push(start.elapsed().as_secs_f64() * 1e6);
        assert!(vm.verify_ram_matches_snapshot());
    }
    (median(bulk), median(rest))
}

/// The host alone makes `runs` runs of `len` pages writable, one run every
/// `stride` pages. No guest instruction touches them, so stage 2 holds no
/// entries for them. Returns the median of the bulk protect call.
fn host_flipped(runs: u64, len: u64, stride: u64, ram_size: usize) -> f64 {
    let _vm = snapshotted(ram_size, &snapshot_dirty_storm(0));
    let page = PAGE_SIZE as u64;
    let samples = (0..ROUNDS).map(|_| {
        for run in 0..runs {
            let ipa = STORM_BASE_IPA + run * stride * page;
            protect(ipa, (len * page) as usize, READ_WRITE_EXEC);
        }
        protect(RAM_BASE, ram_size, READ_EXEC)
    });
    median(samples.collect())
}

fn main() {
    let ram = 64 * MIB;
    println!("Guest writes, {} MiB. Medians of {ROUNDS}, us.", ram / MIB);
    println!("| dirty pages | bulk protect | rest of full restore |\n|---|---|---|");
    for (pages, scattered) in [
        (0, false),
        (64, false),
        (64, true),
        (512, false),
        (512, true),
        (1024, false),
        (1024, true),
        (1984, false),
        (1984, true),
    ] {
        let (bulk, rest) = guest_dirtied(pages, scattered, ram);
        let pattern = if scattered { "scattered" } else { "contiguous" };
        println!("| {pages} {pattern} | {bulk:.1} | {rest:.0} |");
    }

    println!("\nPermissions flipped by the host only, pages never touched by the guest.");
    println!("| runs x pages | RAM | bulk protect |\n|---|---|---|");
    for (runs, len, stride, mib) in [
        (0, 1, 2, 64),
        (0, 1, 2, 1024),
        (1, 1984, 1984, 64),
        (448, 1, 2, 16),
        (448, 1, 2, 64),
        (448, 1, 2, 1024),
        (992, 1, 2, 64),
        (992, 2, 4, 64),
        (1984, 1, 2, 64),
    ] {
        let bulk = host_flipped(runs, len, stride, mib * MIB);
        println!("| {runs} x {len} | {mib} MiB | {bulk:.1} |");
    }
}
