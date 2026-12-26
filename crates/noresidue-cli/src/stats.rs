//! Statistics the vCPU thread publishes and the UI thread polls.
//!
//! Each counter is only added to, or has one writer, and needs no lock, so the UI
//! can never stall a run. Readers may see one counter a moment ahead of another,
//! which is fine for display. Only a new crash, which is rare, takes a lock.

use noresidue_core::TelemetrySnapshot;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

pub const OUTCOMES: [&str; 8] = [
    "halted",
    "guest panic",
    "unmapped memory",
    "illegal instruction",
    "unknown hypercall",
    "timeout",
    "exit limit",
    "snapshot request",
];

const SERIAL_CAP: usize = 4096;
pub const MAX_JOBS: usize = 64;

pub struct Stats {
    pub execs: AtomicU64,
    /// Of each worker, if there are several.
    pub worker_execs: [AtomicU64; MAX_JOBS],
    /// What and where, oldest first.
    crashes: Mutex<Vec<String>>,
    /// Blocks reached.
    pub covered: AtomicU64,
    pub outcomes: [AtomicU64; OUTCOMES.len()],
    pub reset: Histogram,
    pub hvc: AtomicU64,
    pub uart: AtomicU64,
    pub dirty: AtomicU64,
    pub other: AtomicU64,
    serial: [AtomicU8; SERIAL_CAP],
    serial_written: AtomicU64,
    /// The UI asks the fuzz loop to stop.
    pub stop: AtomicBool,
    /// All inputs have run, and the crashes are being shrunk and confirmed.
    pub checking: AtomicBool,
    /// The numbers are final.
    pub finished: AtomicBool,
}

impl Stats {
    pub fn new() -> Self {
        Self {
            execs: AtomicU64::new(0),
            worker_execs: [const { AtomicU64::new(0) }; MAX_JOBS],
            crashes: Mutex::new(Vec::new()),
            covered: AtomicU64::new(0),
            outcomes: [const { AtomicU64::new(0) }; OUTCOMES.len()],
            reset: Histogram::new(),
            hvc: AtomicU64::new(0),
            uart: AtomicU64::new(0),
            dirty: AtomicU64::new(0),
            other: AtomicU64::new(0),
            serial: [const { AtomicU8::new(0) }; SERIAL_CAP],
            serial_written: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            checking: AtomicBool::new(false),
            finished: AtomicBool::new(false),
        }
    }

    pub fn push_crash(&self, crash: String) {
        self.crashes.lock().unwrap_or_else(PoisonError::into_inner).push(crash);
    }

    pub fn crashes(&self) -> Vec<String> {
        self.crashes.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn publish_telemetry(&self, t: &TelemetrySnapshot) {
        self.hvc.store(t.hvc_exits, Relaxed);
        self.uart.store(t.mmio_uart_writes, Relaxed);
        self.dirty.store(t.dirty_page_faults, Relaxed);
        self.other.store(t.other_exits, Relaxed);
    }

    /// Every counter that adds up across workers, in a fixed order.
    pub fn counters(&self) -> impl Iterator<Item = &AtomicU64> {
        [&self.execs, &self.hvc, &self.uart, &self.dirty, &self.other]
            .into_iter()
            .chain(&self.outcomes)
            .chain(&self.reset.0)
    }

    pub fn push_serial(&self, bytes: &[u8]) {
        let mut at = self.serial_written.load(Relaxed);
        for &byte in bytes {
            self.serial[at as usize % SERIAL_CAP].store(byte, Relaxed);
            at += 1;
        }
        self.serial_written.store(at, Relaxed);
    }

    /// The most recent serial bytes, oldest first.
    pub fn serial_tail(&self) -> Vec<u8> {
        let end = self.serial_written.load(Relaxed);
        (end.saturating_sub(SERIAL_CAP as u64)..end)
            .map(|at| self.serial[at as usize % SERIAL_CAP].load(Relaxed))
            .collect()
    }
}

/// Bits of precision within each power of two: buckets are about 3% wide.
const SUB_BITS: u32 = 5;
const SUB: u64 = 1 << SUB_BITS;
const BUCKETS: usize = ((64 - SUB_BITS as usize) + 1) << SUB_BITS;

/// A log-linear histogram of nanoseconds.
pub struct Histogram([AtomicU64; BUCKETS]);

impl Histogram {
    fn new() -> Self {
        Self([const { AtomicU64::new(0) }; BUCKETS])
    }

    pub fn record(&self, value: Duration) {
        let nanos = u64::try_from(value.as_nanos()).unwrap_or(u64::MAX);
        self.0[bucket(nanos)].fetch_add(1, Relaxed);
    }

    /// Nearest-rank percentiles in microseconds, or `None` without samples.
    pub fn percentiles<const N: usize>(&self, wanted: [f64; N]) -> Option<[f64; N]> {
        let counts: Vec<u64> = self.0.iter().map(|count| count.load(Relaxed)).collect();
        let total: u64 = counts.iter().sum();
        (total > 0).then(|| {
            wanted.map(|p| {
                let rank = ((p / 100.0 * total as f64).ceil() as u64).clamp(1, total);
                let mut seen = 0;
                let index = counts.iter().position(|&count| {
                    seen += count;
                    seen >= rank
                });
                midpoint(index.expect("rank never exceeds the total")) / 1_000.0
            })
        })
    }
}

fn bucket(nanos: u64) -> usize {
    if nanos < SUB {
        return nanos as usize;
    }
    let shift = nanos.ilog2() - SUB_BITS;
    (((shift as u64 + 1) << SUB_BITS) + ((nanos >> shift) - SUB)) as usize
}

fn midpoint(index: usize) -> f64 {
    let index = index as u64;
    if index < SUB {
        return index as f64;
    }
    let shift = (index >> SUB_BITS) - 1;
    let width = (1u64 << shift) as f64;
    (SUB + index % SUB) as f64 * width + width / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_are_ordered_and_precise() {
        let mut last = 0;
        for nanos in (0..200_000u64).chain([1 << 40, u64::MAX]) {
            let index = bucket(nanos);
            assert!(index >= last && index < BUCKETS);
            last = index;
            let error = (midpoint(index) - nanos as f64).abs();
            assert!(error <= nanos as f64 / SUB as f64 + 0.5, "{nanos}: off by {error}");
        }
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let histogram = Histogram::new();
        assert_eq!(histogram.percentiles([50.0]), None);
        for micros in 1..=100 {
            histogram.record(Duration::from_micros(micros));
        }
        let [p50, p99] = histogram.percentiles([50.0, 99.0]).unwrap();
        assert!((p50 - 50.0).abs() < 2.0 && (p99 - 99.0).abs() < 4.0, "{p50} {p99}");
    }

    #[test]
    fn serial_ring_keeps_the_newest_bytes() {
        let stats = Stats::new();
        stats.push_serial(b"abc");
        assert_eq!(stats.serial_tail(), b"abc");
        stats.push_serial(&[b'x'; SERIAL_CAP]);
        stats.push_serial(b"end");
        let tail = stats.serial_tail();
        assert_eq!(tail.len(), SERIAL_CAP);
        assert!(tail.ends_with(b"xend"));
    }
}
