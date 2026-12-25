//! Turns results into text. Both outputs share the tables built here.

pub mod html;
pub mod markdown;
mod svg;

use crate::bench::{self, cold, exits, fuzz, restore, Results, MIB};
use crate::stats::{summarize, Crossover, Summary};

pub struct Table {
    pub header: Vec<&'static str>,
    pub rows: Vec<Vec<String>>,
}

/// Three significant figures or so, with thousands separators above 1,000.
pub fn num(value: f64) -> String {
    if value >= 1000.0 {
        let digits = format!("{value:.0}");
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        out
    } else if value >= 100.0 {
        format!("{value:.0}")
    } else if value >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

/// Percentile cells, with nanoseconds divided by `unit`.
fn cells(s: Summary, unit: f64) -> Vec<String> {
    [s.p50, s.p95, s.p99].iter().map(|v| num(v / unit)).collect()
}

pub const COLD_VARIANTS: [(&str, &str); 2] =
    [("new_to_first_byte", "Vm::new to first UART byte"), ("vm_new_only", "of which Vm::new")];

pub const EXIT_VARIANTS: [(&str, &str, &str); 3] = [
    ("hvc_one_per_run", "HVC, one per run()", "exit + watchdog arm/disarm"),
    (
        "uart_one_per_run",
        "UART store, one per run()",
        "exit + watchdog arm/disarm + MMIO emulation (decode, read register, advance PC)",
    ),
    (
        "uart_in_loop",
        "UART store, looping inside run()",
        "exit + MMIO emulation; arm/disarm spread over a batch",
    ),
];

pub fn exit_summary(r: &Results, variant: &str) -> Summary {
    summarize(&bench::values(&r.exits.samples, |s| s.variant == variant))
}

pub fn cold_table(r: &Results) -> Table {
    let rows = COLD_VARIANTS.iter().map(|&(variant, label)| {
        let s = summarize(&bench::values(&r.cold.samples, |s| s.variant == variant));
        let mut row = vec![label.to_owned(), s.n.to_string()];
        row.extend(cells(s, 1e3));
        row.push(num(s.max / 1e3));
        row
    });
    Table { header: vec!["Cold boot", "n", "p50 µs", "p95 µs", "p99 µs", "max µs"], rows: rows.collect() }
}

pub fn exit_table(r: &Results) -> Table {
    let rows = EXIT_VARIANTS.iter().map(|&(variant, label, includes)| {
        let s = exit_summary(r, variant);
        let mut row = vec![label.to_owned(), s.n.to_string()];
        row.extend(cells(s, 1.0));
        row.push(num(s.mean));
        row.push(includes.to_owned());
        row
    });
    Table {
        header: vec!["Exit round trip", "n", "p50 ns", "p95 ns", "p99 ns", "mean ns", "includes"],
        rows: rows.collect(),
    }
}

pub fn restore_table(series: &restore::Series) -> Table {
    let rows = series.points.iter().map(|p| {
        let mut row = vec![p.pages.to_string(), p.phase.to_owned(), p.incremental.n.to_string()];
        row.extend(cells(p.incremental, 1e3));
        row.extend(cells(p.full, 1e3));
        row.push(format!("{}x", num(p.speedup())));
        row
    });
    let first = match series.pattern {
        restore::Pattern::Contiguous => "Contiguous dirty pages",
        restore::Pattern::Scattered => "Scattered dirty pages",
    };
    Table {
        header: vec![
            first, "phase", "n each", "dirty p50 µs", "dirty p95", "dirty p99", "full p50 µs",
            "full p95", "full p99", "speedup (p50)",
        ],
        rows: rows.collect(),
    }
}

pub fn fuzz_table(r: &Results) -> Table {
    let f = &r.fuzz;
    let all = summarize(&bench::values(&f.samples, |_| true));
    let timeouts = f.count("timeout");
    let mut rows = vec![
        ("Iterations", f.samples.len().to_string()),
        ("Loop wall time", format!("{:.3} s", f.wall.as_secs_f64())),
        ("Execs/sec, all iterations", num(f.execs_per_sec())),
        ("Execs/sec, excluding timed-out iterations", num(f.execs_per_sec_without_timeouts())),
        (
            "Timeouts",
            format!(
                "{timeouts} ({:.2}% of iterations, {:.1}% of loop time)",
                100.0 * timeouts as f64 / f.samples.len() as f64,
                100.0 * f.timeout_secs() / f.wall.as_secs_f64()
            ),
        ),
        ("Iteration latency p50 / p95 / p99", format!("{} µs", cells(all, 1e3).join(" / "))),
        ("Halted", f.count("halted").to_string()),
        ("Guest panic", f.count("guest_panic").to_string()),
        ("Unmapped memory fault", f.count("unmapped_fault").to_string()),
        ("Illegal instruction", f.count("illegal_instruction").to_string()),
        ("RSS after the loop (current)", format!("{:.1} MiB", f.rss.current as f64 / MIB as f64)),
        ("RSS peak (process so far)", format!("{:.1} MiB", f.rss.peak as f64 / MIB as f64)),
    ];
    if timeouts > 0 {
        let t = summarize(&bench::values(&f.samples, |s| s.outcome == "timeout"));
        rows.push((
            "Timed-out iteration p50 / max",
            format!("{} / {} ms", num(t.p50 / 1e6), num(t.max / 1e6)),
        ));
    }
    Table {
        header: vec!["Fuzzing", "value"],
        rows: rows.into_iter().map(|(k, v)| vec![k.to_owned(), v]).collect(),
    }
}

fn describe(c: Crossover) -> String {
    match c {
        Crossover::NotReached { largest } => format!(
            "no crossover: dirty-page restore was cheaper (p50) at every measured count up to {largest} pages"
        ),
        Crossover::AtStart { smallest } => {
            format!("dirty-page restore was already not cheaper (p50) at {smallest} pages")
        }
        Crossover::Between { below, above, interpolated } => format!(
            "cheaper at {below} pages, not cheaper at {above} pages (both measured); \
             linear interpolation between them suggests about {interpolated:.0} pages"
        ),
        Crossover::NoData => "no data".to_owned(),
    }
}

/// Says so when the medians stay close over a range, where which method wins at
/// one count is down to noise.
fn near_break_even(series: &restore::Series) -> Option<String> {
    let close = |p: &&restore::Point| (p.speedup() - 1.0).abs() <= 0.1;
    let near: Vec<u64> = series.points.iter().filter(close).map(|p| p.pages).collect();
    let (first, last) = (near.first()?, near.last()?);
    let range = if first == last {
        format!("the measured count of {first} pages")
    } else {
        format!("measured counts from {first} to {last} pages")
    };
    Some(format!(
        "The two medians are within 10% of each other at {range}: read any crossover there as a band, \
         not as a sharp point."
    ))
}

pub fn crossover_lines(series: &restore::Series) -> Vec<String> {
    let sweep = *restore::SWEEP.last().expect("sweep is not empty");
    let max = series.pattern.max_pages();
    let mut lines = vec![
        format!("Within the 0 to {sweep} page sweep: {}.", describe(series.sweep_crossover)),
        format!(
            "Including the separately labelled probe and refine points (at most {max} such pages fit): {}.",
            describe(series.crossover)
        ),
    ];
    lines.extend(near_break_even(series));
    lines
}

pub fn method_notes(r: &Results) -> Vec<String> {
    let mib = |bytes: usize| bytes / MIB;
    vec![
        format!(
            "Cold boot: {} iterations after {} warmup. A new VM and vCPU in an already running process \
             ({} MiB RAM), not a process launch. Timed: Vm::new, load_binary, and run() up to the first \
             UART exit. Not timed: dropping the VM.",
            cold::ITERATIONS, cold::WARMUP, mib(r.cold.ram_size)
        ),
        format!(
            "Exit cost: {} exits per variant after {} warmup; the two one-per-run variants alternate in \
             chunks. The looping variant reports one average per batch of {} exits, so its percentiles are \
             percentiles of batch means. A lone HVC cannot loop inside run(), because noresidue returns it to \
             the caller.",
            exits::EXITS, exits::WARMUP, exits::BATCH
        ),
        format!(
            "Restore: {} MiB guest. Contiguous storms dirty adjacent pages, which a restore protects with \
             one call; scattered storms dirty every second page, which it cannot merge. The storm guest really runs before every restore, and only the restore \
             call is timed. The methods alternate in blocks (order swapped each block), the first {} cycles \
             of each block are discarded, and RAM is compared with the snapshot after each block. Sweep: \
             {} samples per method and count; probe and refine: {}. Each pattern has its own VM \
             and its own full-copy samples. Speedup is full p50 / dirty-page p50.",
            mib(restore::RAM_SIZE),
            restore::BLOCK_WARMUP,
            restore::SWEEP_PLAN.blocks * restore::SWEEP_PLAN.per_block,
            restore::PROBE_PLAN.blocks * restore::PROBE_PLAN.per_block
        ),
        format!(
            "Fuzzing: {} iterations after {} warmup, {} MiB guest, {} ms timeout. An iteration is \
             restore_snapshot, write the input, set x0 and x1, run(). Inputs come from a seeded mutator and \
             are generated before the clock starts.",
            fuzz::ITERATIONS, fuzz::WARMUP, mib(r.fuzz.ram_size), fuzz::TIMEOUT.as_millis()
        ),
        format!(
            "Clock: std::time::Instant, which ticks every 41.7 ns on Apple Silicon. Percentiles are \
             linearly interpolated. With few samples p99 is close to the maximum. Measuring thread QoS \
             raised to user-interactive: {}. Cores are not pinned (macOS offers no way to).",
            if r.host.qos_raised { "yes" } else { "no" }
        ),
    ]
}
