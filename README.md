# noresidue

[![CI](https://github.com/dibun75/noresidue/actions/workflows/ci.yml/badge.svg)](https://github.com/dibun75/noresidue/actions/workflows/ci.yml)

**A snapshot-and-reset microVM for Apple Silicon that checks its own reset.**
[Website](https://dibun75.github.io/noresidue/)

Fuzzers and sandboxes run untrusted code, then reset a VM instead of starting a new one. That is fast,
and correct only if nothing survives the reset: no register, no cached address translation, no stale
instruction. noresidue resets an ARM64 guest in microseconds on Hypervisor.framework. Then it goes
looking for what it left behind:

```console
$ noresidue audit
- Registers compared: 135 system registers, of which a guest can change 64, plus X0-X30, PC, SP and Q0-Q31
- Also compared: all of RAM, the instruction cache and the TLB
- Trials: 10000 random programs, seed 1

**No residue.** After every reset the guest saw what it sees in a new VM.
```

That is the result on an M1. On an M4 Pro the audit finds one leak that the host cannot fix: the register
`CSSELR_EL1`, which can carry a few bits from one run to the next ([finding 11](FINDINGS.md)).

The audit is worth having because it was right about us. noresidue had 100 passing tests, one of them
for this very problem, when the audit showed that a guest could still read memory through the page
tables of the run before it ([finding 6](FINDINGS.md)).

![Fuzzing stb_image on all cores in the dashboard, then the crash reports](docs/demo.gif)

## Quickstart

Needs an Apple Silicon Mac, macOS 15 or later, Rust and the Xcode command line tools. Tested on an
M1 and an M4 Pro, both with macOS 27.3. The cargo runner signs each binary with the hypervisor entitlement.

```sh
git clone https://github.com/dibun75/noresidue && cd noresidue
cargo run --release -p noresidue-cli -- audit              # is the reset clean on this Mac?
cargo run --release -p noresidue-cli -- fuzz --tui         # fuzz the built-in parser; q quits
cargo run --release -p noresidue-cli -- run hello-uart     # run one guest

cargo test --workspace -- --test-threads=1                 # one VM per process, so never in parallel
cargo run --release -p noresidue-bench                     # rewrites benches/results/
```

## The audit

1. Try every system register encoding, to learn which ones a guest can read and which it can change.
2. Record everything a probe can see in a new VM.
3. Run a random program that writes registers, memory, code and page tables. Reset. Probe again.
4. If anything differs, shrink the program to the shortest one that still causes it.

**Who audits the audit?** `audit --self-test` leaves out one step of the reset at a time and checks
that the audit notices. On an M1 it catches all 108 steps whose absence a guest can observe. The other
two restore registers that a guest cannot change there.

**Other chips.** Registers and caches differ between chips, so a result counts for one chip and one
macOS version. [reports/](reports/README.md) collects them. It has only an M1 so far: the M4 Pro
result is in [finding 11](FINDINGS.md). Not covered yet are the M2, M3 and M5, and running the
audit on another Mac is the most useful contribution.

**Other VMMs.** The audit runs on anything that implements a trait with six methods: write, read, run,
snapshot, reset and registers. [Auditing your own VMM](docs/auditing-a-vmm.md) explains how.

## Fuzzing your own C code

Write a libFuzzer entry point, then build and run it:

```sh
sh targets/build.sh --asan targets/stb_image     # any directory with LLVMFuzzerTestOneInput
cargo run --release -p noresidue-cli -- fuzz --target targets/stb_image/target-asan.elf \
    --corpus targets/stb_image/seeds --iters 1000000 --jobs 0 --save crashes
```

```
  #4218     heap-buffer-overflow, write of 1 byte at 0x40054050
            in stbi__psd_load, stb_image.h:5189 (0x400243cc)
            input 3842505300010000000000000003000000040000000400080003000000000000... (65 bytes, shrunk from 88)
```

- **Memory errors** are caught where they happen, by AddressSanitizer: accesses outside heap blocks,
  stack variables, globals and the input, use after free and after scope, and bad calls to `free`.
  Leave out `--asan` to fuzz the plain code, about twice as fast.
- **It finds the way in:** the values that the code compares with the input, such as signatures,
  lengths and keywords, are put into the input. No dictionary is needed.
- **Nothing is lost:** `--resume DIR` keeps the inputs that reached new code, and the next run starts
  from them.
- **What was missed:** `--coverage-html FILE` writes a page with every line that ran and every line that
  did not ([example](https://dibun75.github.io/noresidue/coverage.html)).
- **All cores:** `--jobs 0` starts one process per core, which share the inputs that reach new code.

- **Coverage** comes from one-shot breakpoints, so it needs no instrumentation and works on any ELF. A block costs one
  exit the first time it runs and nothing afterwards.
- **Every crash is shrunk**, by removing bytes for as long as it still happens at the same place, and
  **confirmed** before it is reported: in a new VM, and once more after a reset.
- Crashes are grouped by where they happened, not by input.

The build script needs `ld.lld`, which comes with Rust from rustup. With Homebrew's Rust, run
`brew install lld` first.

The example is stb_image 2.08, from 2015, chosen for its known bugs. A million inputs find 3 crash
sites in the plain build and 17 with `--asan`. All of them also fail on macOS itself, under Apple's
AddressSanitizer ([finding 15](FINDINGS.md)).

Limits: single-threaded code, no operating system, a very small libc, and 16 MiB of RAM.

## How it compares

| | noresidue | [ignition](https://github.com/vadika/ignition) | [hyperpom](https://github.com/Impalabs/hyperpom) |
|---|---|---|---|
| Runs | bare-metal code, C functions | Linux | AArch64 userland binaries |
| Aim | a reset you can check | a full microVM: devices, network, snapshots | a fuzzing framework |
| Audit command for the reset | yes | no | no |
| Choose it to | check a reset, or fuzz small C code | run Linux programs | fuzz functions of a Mac binary |

If you need Linux, use ignition. noresidue will not boot a kernel. Both columns are from the projects'
own documentation and code, as of December 2026.

## How a reset works

<picture>
  <source srcset="docs/reset-dark.svg" media="(prefers-color-scheme: dark)">
  <img src="docs/reset-light.svg" alt="Snapshot: copy RAM and registers. Run: note each page that is written. Reset: copy those pages back, clear caches, restore registers. Then the next input runs.">
</picture>

- **Snapshot:** RAM and registers are copied, and `hv_vm_protect` makes all RAM read-only for the guest.
- **First store to a page:** a data abort. The page goes on the dirty list and becomes writable, and the
  store is tried again.
- **Reset:** the dirty pages are copied back and protected again, with one call for each run of
  neighbours. The instruction cache is invalidated, the guest's TLB is flushed, and every register is
  written back.
- **Everything outside RAM is unmapped**, including the UART, which is how the host sees its writes.
  `HVC #1` halts, `#2` asks for the snapshot, `#3` reports a panic.

The exact contract is in [SPEC.md](SPEC.md). The specification the project started from is
[ADR-001](docs/ADR-001-initial-spec.md), from when the project was called hvsnap.

## What the hardware taught us

1. **Taking a stage-2 permission away flushes the TLB only sometimes:** only for a page the guest has
   used with that permission. A reset that relies on it leaks the previous run's page tables
   ([finding 6](FINDINGS.md)).
2. **The first store to a protected page can be a translation fault.** Stage-2 tables are filled
   lazily, so handling only permission faults reports ordinary stores as unmapped memory (finding 1).
3. **Restored code needs instruction cache maintenance.** Without `sys_icache_invalidate` a guest that
   had modified itself ran the modified code after every byte of RAM was back (finding 4).
4. **Breakpoints survive a naive reset.** One set in one run fired in the next (finding 10).
5. **`hv_vcpus_exit` is sticky.** A cancel that arrives just after the guest stopped ends the *next*
   run, so a late watchdog would time out an innocent input (finding 5).

[FINDINGS.md](FINDINGS.md) has all fifteen, each with a command that reproduces it.

## Benchmarks

### Apple M1

Apple M1, macOS 27.3, 64 MiB guest, on battery with other programs open (load average 4.3).

| p50 | dirty-page reset | full copy | speedup |
|---|---|---|---|
| 1 dirty page | 6.79 µs | 2,435 µs | 359x |
| 64 contiguous | 181 µs | 2,957 µs | 16x |
| 64 scattered | 296 µs | 2,651 µs | 8.9x |
| 512 contiguous | 1.44 ms | 3.64 ms | 2.5x |
| 512 scattered | 2.86 ms | 4.59 ms | 1.6x |
| 3,967 contiguous (97% of RAM) | 11.0 ms | 11.1 ms | 1.00x |
| 1,984 scattered (48% of RAM) | 15.8 ms | 16.3 ms | 1.03x |

| | Value |
|---|---|
| New VM to first UART byte, p50 | 51.4 µs |
| HVC exit round trip, p50 | 875 ns |
| UART store round trip, p50 | 958 ns |
| Fuzzing the built-in parser, one process, no coverage | 38,651 execs/s |

Fuzzing stb_image with several processes, in execs/s. Each is the median of seeds 1 to 3 with 60,000
inputs per process, on mains power (load average 3.6). The M1 has four fast and four slow cores.

| Processes | 1 | 2 | 4 | 8 |
|---|---|---|---|---|
| Plain | 25,258 | 51,354 | 91,294 | 121,341 |
| With `--asan` | 15,644 | 29,616 | 44,856 | 51,885 |

Contiguous pages are restored with one protection call, scattered pages (every second one) with one
call each. They are the best and the worst case. This run found no crossover with a full copy for
either, up to as many pages as fit. The last two rows are ties within noise.

The full copy also slows down with scattered pages, although it protects RAM with a single call.
Hypervisor.framework keeps permission ranges in a flat list in userspace, and merging N of them back
takes time that grows with N squared (finding 12).

Charts and percentiles: [benches/results/report.html](benches/results/report.html).

### Apple M4 Pro

Apple M4 Pro, macOS 27.3, 64 MiB guest, on AC power (load average 3.5).

| p50 | dirty-page reset | full copy | speedup |
|---|---|---|---|
| 1 dirty page | 2.75 µs | 970 µs | 353x |
| 64 contiguous | 61.1 µs | 1,027 µs | 17x |
| 64 scattered | 116 µs | 1,089 µs | 9.4x |
| 512 contiguous | 0.51 ms | 1.38 ms | 2.7x |
| 512 scattered | 1.16 ms | 1.96 ms | 1.7x |
| 3,967 contiguous (97% of RAM) | 4.00 ms | 4.09 ms | 1.02x |
| 1,984 scattered (48% of RAM) | 8.76 ms | 7.54 ms | 0.86x |

| | Value |
|---|---|
| New VM to first UART byte, p50 | 41.2 µs |
| HVC exit round trip, p50 | 750 ns |
| UART store round trip, p50 | 833 ns |
| Fuzzing the built-in parser, one process, no coverage | 55,672 execs/s |

The faster cores move the crossover. For scattered pages the dirty-page reset stops beating a full
copy at about 1,290 pages on the M4 (the 1,984-scattered row above is already a full copy's win),
while contiguous pages stay cheaper up to the largest run that fits.

Fuzzing stb_image with several processes, in execs/s, best of five runs of 300,000 inputs per
process. The machine was in use during these runs, so each figure is the least-contended of the
five rather than a median; read them as what the hardware can do, not as a like-for-like with the
M1 medians above. The M4 Pro has eight performance and four efficiency cores.

| Processes | 1 | 2 | 4 | 8 |
|---|---|---|---|---|
| Plain | 44,008 | 85,074 | 144,827 | 253,437 |
| With `--asan` | 25,562 | 46,505 | 80,266 | 143,597 |

Charts and percentiles: [benches/results/m4-pro/report.html](benches/results/m4-pro/report.html).

Method: [benches/README.md](benches/README.md).

## Isolation boundaries

**Between the guest and the host:** stage-2 translation. The guest reaches its own RAM and nothing
else. Unmapped accesses, `SMC` and trapped system registers end the run. Hypervisor.framework and the
kernel are trusted, and noresidue does not sandbox its own process.

**Between runs:** a reset covers RAM, general, SIMD, system and debug registers, pointer
authentication keys, the instruction cache, stage-1 translations and pending cancels. The audit is
evidence for this, not proof.

**Not covered:** implementation-defined registers, timing (the guest can read a running counter),
cache or branch predictor side channels, and on M4 `CSSELR_EL1`, which Hypervisor.framework reports as
restored but does not actually change, so a guest can carry a few bits across a reset
([finding 11](FINDINGS.md)).

## Layout

| Path | Contents |
|---|---|
| `crates/noresidue-core` | VM, exit decoding, dirty tracking, snapshots, coverage. Under 1,800 lines, no dependencies |
| `crates/noresidue-audit` | The audit |
| `crates/noresidue-cli` | The `noresidue` command |
| `crates/noresidue-guests` | A small assembler and the built-in guests |
| `crates/noresidue-bench` | Benchmarks and the report |
| `targets/` | Start-up code, libc and AddressSanitizer runtime for C targets, and three of them |
| `site/` | The website |
| `tests/adversarial.rs` | Hostile guests against the core |
| `reports/` | Audit results by chip |

## Contributing

Run the audit on your Mac and share the report: see [CONTRIBUTING.md](CONTRIBUTING.md). Security problems
go through [SECURITY.md](SECURITY.md).

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. `targets/stb_image/stb_image.h` is
by Sean Barrett and others, and in the public domain.
