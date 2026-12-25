//! `cargo run --release -p noresidue-bench`: measures noresidue on this Mac and writes
//! a Markdown summary, raw samples (CSV) and a static HTML report.

mod bench;
mod csv;
mod guests;
mod host;
mod report;
mod stats;
mod sys;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Resolved at compile time so that the outputs do not depend on the cwd.
fn results_dir() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().and_then(Path::parent).unwrap_or(manifest);
    root.join("benches").join("results")
}

fn run() -> Result<()> {
    if cfg!(debug_assertions) {
        return Err("debug build: timings would be meaningless, use --release".into());
    }
    let start = Instant::now();
    let mut host = host::capture();
    host.qos_raised = sys::raise_qos();

    // Order matters for the peak RSS figure: the fuzz loop runs before the
    // restore sweep, whose 64 MiB guests would otherwise set the peak.
    eprintln!("cold boot ...");
    let cold = bench::cold::run()?;
    eprintln!("exit round trips ...");
    let exits = bench::exits::run()?;
    eprintln!("fuzz loop ...");
    let fuzz = bench::fuzz::run()?;
    eprintln!("restore sweep ...");
    let restore = bench::restore::run()?;

    let results = bench::Results { host, cold, exits, restore, fuzz, wall: start.elapsed() };
    let dir = results_dir();
    std::fs::create_dir_all(&dir)?;
    let csv_path = dir.join("noresidue-bench.csv");
    let html_path = dir.join("report.html");
    std::fs::write(&csv_path, csv::render(results.samples()))?;
    std::fs::write(&html_path, report::html::render(&results))?;

    print!("{}", report::markdown::render(&results));
    println!("\nRaw samples: {}", csv_path.display());
    println!("Report: {}", html_path.display());
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("noresidue-bench: {err}");
            ExitCode::FAILURE
        }
    }
}
