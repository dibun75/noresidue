//! Dirty-page restore against full restore, as a function of dirty pages, for
//! adjacent and for scattered dirty pages.

use super::{expect_exit, LIMITS, MIB};
use crate::csv::Sample;
use crate::stats::{self, Crossover, Summary};
use noresidue_core::{ExitReason, Vm, VmConfig, PAGE_SIZE, RAM_BASE};
use noresidue_guests::{snapshot_dirty_scattered, snapshot_dirty_storm, STORM_BASE_IPA};
use std::time::Instant;

pub const RAM_SIZE: usize = 64 * MIB;
pub const SWEEP: [u64; 11] = [0, 1, 2, 4, 8, 16, 32, 64, 128, 256, 512];
const PROBE: [u64; 3] = [1024, 2048, 3072];
/// The bracket around the crossover is bisected until it is this narrow.
pub const REFINE_WIDTH: u64 = 32;

/// How many blocks of how many samples, per method.
#[derive(Clone, Copy)]
pub struct Plan {
    pub blocks: u32,
    pub per_block: u32,
}

pub const SWEEP_PLAN: Plan = Plan { blocks: 10, per_block: 20 };
pub const PROBE_PLAN: Plan = Plan { blocks: 10, per_block: 10 };
/// Cycles thrown away at the start of each block: the other method has just left
/// its own footprint in the caches and TLB.
pub const BLOCK_WARMUP: u32 = 2;

/// Which pages the guest dirties. A restore protects adjacent pages with one
/// call, so these are its best and worst case.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Contiguous,
    /// Every second page, so that no two are adjacent.
    Scattered,
}

impl Pattern {
    pub fn name(self) -> &'static str {
        match self {
            Self::Contiguous => "contiguous",
            Self::Scattered => "scattered",
        }
    }

    fn variant(self) -> &'static str {
        match self {
            Self::Contiguous => "dirty-contiguous",
            Self::Scattered => "dirty-scattered",
        }
    }

    fn guest(self, pages: u32) -> Vec<u8> {
        match self {
            Self::Contiguous => snapshot_dirty_storm(pages),
            Self::Scattered => snapshot_dirty_scattered(pages),
        }
    }

    /// Largest storm that fits below the top page, which holds the stack.
    pub fn max_pages(self) -> u64 {
        let stride = match self {
            Self::Contiguous => 1,
            Self::Scattered => 2,
        };
        let room = (RAM_SIZE - (STORM_BASE_IPA - RAM_BASE) as usize) / PAGE_SIZE - 1;
        room.div_ceil(stride) as u64
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Method {
    Incremental,
    Full,
}

pub struct Point {
    pub pages: u64,
    /// "sweep" (the requested counts), "probe" or "refine".
    pub phase: &'static str,
    pub incremental: Summary,
    pub full: Summary,
}

impl Point {
    pub fn speedup(&self) -> f64 {
        self.full.p50 / self.incremental.p50
    }
}

/// Everything measured for one pattern. Full restores are measured in the same
/// VM, because their cost depends on the pattern too.
pub struct Series {
    pub pattern: Pattern,
    /// Ascending by page count, all phases together.
    pub points: Vec<Point>,
    /// From the requested sweep alone.
    pub sweep_crossover: Crossover,
    /// From every measured point.
    pub crossover: Crossover,
}

pub struct Restore {
    pub samples: Vec<Sample>,
    pub contiguous: Series,
    pub scattered: Series,
}

impl Restore {
    pub fn series(&self) -> [&Series; 2] {
        [&self.contiguous, &self.scattered]
    }
}

fn medians(points: &[Point]) -> Vec<(u64, f64, f64)> {
    points.iter().map(|p| (p.pages, p.incremental.p50, p.full.p50)).collect()
}

fn measure(
    pattern: Pattern,
    pages: u64,
    phase: &'static str,
    plan: Plan,
    samples: &mut Vec<Sample>,
) -> crate::Result<Point> {
    let count = u32::try_from(pages)?;
    let mut vm = Vm::new(VmConfig { ram_size: RAM_SIZE, ..VmConfig::default() })?;
    vm.load_binary(0, &pattern.guest(count))?;
    expect_exit(&mut vm, LIMITS, &ExitReason::SnapshotRequested, "storm setup")?;
    vm.take_snapshot()?;

    let halted = ExitReason::Halted { code: pages };
    let mut incremental = Vec::new();
    let mut full = Vec::new();
    for block in 0..plan.blocks {
        // Swapping the order every block cancels slow drift between the two.
        let mut order = [Method::Incremental, Method::Full];
        if block % 2 == 1 {
            order.reverse();
        }
        for method in order {
            for i in 0..BLOCK_WARMUP + plan.per_block {
                expect_exit(&mut vm, LIMITS, &halted, "dirty storm")?;
                let (elapsed, restored) = match method {
                    Method::Incremental => {
                        let start = Instant::now();
                        let restored = vm.restore_snapshot()?;
                        (start.elapsed(), restored)
                    }
                    Method::Full => {
                        let start = Instant::now();
                        vm.full_restore_snapshot()?;
                        (start.elapsed(), vm.telemetry().last_dirty_pages)
                    }
                };
                if restored as u64 != pages {
                    return Err(format!(
                        "restore saw {restored} dirty pages, expected {pages} {}",
                        pattern.name()
                    )
                    .into());
                }
                if i < BLOCK_WARMUP {
                    continue;
                }
                let values = match method {
                    Method::Incremental => &mut incremental,
                    Method::Full => &mut full,
                };
                samples.push(Sample {
                    benchmark: "restore",
                    variant: match method {
                        Method::Incremental => pattern.variant(),
                        Method::Full => "full-copy",
                    },
                    pattern: pattern.name(),
                    phase,
                    param: pages,
                    iteration: values.len() as u32,
                    value_ns: elapsed.as_nanos() as f64,
                    outcome: "ok",
                });
                values.push(elapsed.as_nanos() as f64);
            }
            // After the last timed restore of the block, so that the 64 MiB
            // comparison only disturbs cycles that are discarded anyway.
            if !vm.verify_ram_matches_snapshot() {
                return Err(format!(
                    "RAM differs from the snapshot after restoring {pages} {} pages",
                    pattern.name()
                )
                .into());
            }
        }
    }
    Ok(Point {
        pages,
        phase,
        incremental: stats::summarize(&incremental),
        full: stats::summarize(&full),
    })
}

fn run_pattern(pattern: Pattern, samples: &mut Vec<Sample>) -> crate::Result<Series> {
    let mut points = Vec::new();
    for pages in SWEEP {
        points.push(measure(pattern, pages, "sweep", SWEEP_PLAN, samples)?);
    }
    let sweep_crossover = stats::crossover(&medians(&points));

    if matches!(sweep_crossover, Crossover::NotReached { .. }) {
        let max = pattern.max_pages();
        for pages in PROBE.into_iter().filter(|&pages| pages < max).chain([max]) {
            points.push(measure(pattern, pages, "probe", PROBE_PLAN, samples)?);
            if matches!(stats::crossover(&medians(&points)), Crossover::Between { .. }) {
                break;
            }
        }
    }

    while let Crossover::Between { below, above, .. } = stats::crossover(&medians(&points)) {
        if above - below <= REFINE_WIDTH {
            break;
        }
        let mid = below + (above - below) / 2;
        let point = measure(pattern, mid, "refine", PROBE_PLAN, samples)?;
        let at = points.partition_point(|p| p.pages < mid);
        points.insert(at, point);
    }

    let crossover = stats::crossover(&medians(&points));
    Ok(Series { pattern, points, sweep_crossover, crossover })
}

pub fn run() -> crate::Result<Restore> {
    let mut samples = Vec::new();
    let contiguous = run_pattern(Pattern::Contiguous, &mut samples)?;
    let scattered = run_pattern(Pattern::Scattered, &mut samples)?;
    Ok(Restore { samples, contiguous, scattered })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn largest_storms_stay_below_the_stack_page() {
        for (pattern, stride) in [(Pattern::Contiguous, 1), (Pattern::Scattered, 2)] {
            let last = STORM_BASE_IPA + (pattern.max_pages() - 1) * stride * PAGE_SIZE as u64;
            let stack_page = RAM_BASE + (RAM_SIZE - PAGE_SIZE) as u64;
            assert!(last < stack_page, "{}", pattern.name());
            assert!(last + stride * PAGE_SIZE as u64 >= stack_page, "{}", pattern.name());
        }
        assert!(Pattern::Scattered.max_pages() >= 1_800);
    }
}
