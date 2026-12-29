# noresidue benchmarks

The benchmark program lives in `crates/noresidue-bench`.

## Running

From the workspace root:

    cargo run --release -p noresidue-bench

The cargo runner signs the binary with the hypervisor entitlement. A debug build
refuses to run. A run takes one to two minutes.

For numbers worth quoting: plug in the power adapter, close other work (above all
compilers and test runs), and let the machine cool first. The report records the
power source and the load average at start so a bad run can be recognised.

## Output

| Where | What |
|---|---|
| stdout | Markdown tables and method notes |
| `benches/results/noresidue-bench.csv` | every sample, one row each |
| `benches/results/report.html` | static report with charts; no scripts, nothing fetched |

Each run overwrites both files. Paths are resolved from the workspace root, not
the current directory. The exit status is non-zero if any measurement fails, a
guest stops for an unexpected reason, a dirty-page count is wrong, or restored
RAM differs from the snapshot; no result files are written then.

`benches/results/m4-pro/` holds a committed run from an Apple M4 Pro, kept
alongside the Apple M1 run in `benches/results/` so the README can show both.

CSV columns: `benchmark, variant, pattern, phase, param, iteration, value_ns, outcome`.
For `restore`, `variant` is `dirty-contiguous`, `dirty-scattered` or `full-copy`, and `pattern` says
which pages were dirty (`contiguous` or `scattered`), also for `full-copy`. It is empty otherwise.
`param` is the dirty-page count for `restore`, the number of exits per sample for
`exit_round_trip`, the input length in bytes for `fuzz`, and unused (0) for
`cold_boot`. `value_ns` is always nanoseconds.

## What is measured

### Cold boot

`Vm::new`, `load_binary`, and `run()` up to the exit caused by a one-byte UART
write. The run stops after one exit, so the guest's final `HVC` is not included.
`Vm::new` alone is also reported.

Excluded: process launch, loading of Hypervisor.framework (warmup iterations
absorb it), and destroying the VM. "Cold" means a new VM, not a new process.

### Exit round trip

The time from calling `run()` until it returns, for guests that do nothing but
exit.

| Variant | Includes |
|---|---|
| HVC, one per `run()` | guest exit and entry, syndrome decode, watchdog arm and disarm. The immediate is one noresidue does not define, so no register is read. |
| UART store, one per `run()` | the same, plus MMIO emulation: decode the abort, read the source register, store the byte, read and advance PC |
| UART store, looping in `run()` | MMIO emulation without per-exit arm and disarm: one `run()` covers a batch, and each sample is the batch mean |

Compare the first two to see what UART emulation adds over a bare exit, and the
last two to see what a `run()` call adds. These are the costs as a user of
`noresidue-core` pays them, not the bare hardware trap: each includes the
framework's own work and the two-instruction guest loop.

### Restore

A 64 MiB guest runs a "dirty storm" that writes one word to each of N pages, then
either `restore_snapshot()` or `full_restore_snapshot()` is timed. The guest run,
including the write faults that track the pages, is **not** timed. Dirty-page
tracking therefore has a cost per first write that these figures leave out; it
shows up in the fuzzing rate.

#### Why two patterns

`restore_snapshot()` write-protects each run of adjacent dirty pages with one `hv_vm_protect` call.
How much that saves depends entirely on where the dirty pages are:

| Pattern | Guest | Dirty pages | Protect calls for N pages |
|---|---|---|---|
| contiguous | `snapshot_dirty_storm` | adjacent | 1 |
| scattered | `snapshot_dirty_scattered` | every second page (32 KiB stride) | N |

Contiguous alone would show the optimisation at its best and hide that it does nothing for a guest
that writes all over memory. The two are the best and worst case; real guests are somewhere between.

`full-copy` is measured separately for each pattern, in the same VM and interleaved with the
dirty-page restores. Its cost depends on the pattern too, because protecting RAM is slower when the
writable pages are scattered (finding 12 in `FINDINGS.md`). The charts draw it in one colour, solid
for contiguous and dashed for scattered; compare each dirty line with its own full-copy line.

A 64 MiB guest has 4,096 pages. After the code and below the stack, 3,967 contiguous or 1,984
scattered dirty pages fit. If there is no crossover up to that limit the report says so and does not
extrapolate.

#### Phases

- **sweep**: the fixed list of page counts.
- **probe**: larger counts, measured only if the sweep shows no crossover, with
  fewer samples.
- **refine**: bisection between the two measured counts that bracket the
  crossover.

Both measured ends of the crossover bracket are reported. The single figure
between them is a linear interpolation and is labelled as one. If the medians are
close over a range of counts, the report says so; bisection cannot sharpen a
difference smaller than the noise.

A speedup at 0 dirty pages compares a register restore with a copy of all RAM. It
is real but says little about a working guest.

### Fuzzing

Each iteration: `restore_snapshot`, write the input, set `x0` and `x1`, `run()`.
The target is the parser from `noresidue-guests`, which has planted bugs including
an endless loop. Inputs are byte-level mutations of one seed from a fixed-seed
generator, made before the clock starts, with no coverage feedback.

A timed-out iteration costs the whole timeout plus however late the watchdog
thread wakes, so a handful of them can dominate the loop. The rate is given both
with all iterations and with timed-out iterations (count and time) removed.

RSS is read from `task_info` after the loop. "Peak" is the high-water mark of the
whole process up to that point, which includes the earlier benchmarks.

## Reading the report

Charts that span orders of magnitude use log axes, labelled as such. The dirty
page axis is logarithmic in pages + 1 so that zero has a place. In the restore
chart the line is the median and the wash reaches p99. Hover a mark for its
values; every value is also in a table.

## Caveats

- Numbers are for one Mac, one macOS build and one run. Do not carry them over.
- macOS offers no core pinning. The measuring thread asks for user-interactive
  QoS, which favours performance cores without guaranteeing them.
- The clock ticks about every 42 ns, which matters for figures near 1 µs; the
  mean is finer than the percentiles.
- p99 of a few dozen samples is close to the maximum.
- Full restore is limited by memory bandwidth and is sensitive to anything else
  using it.
- The fuzz loop is short, so background activity moves its rate noticeably.
