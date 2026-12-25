# noresidue

noresidue runs bare-metal ARM64 code in a single-vCPU EL1 guest on Apple Silicon, using
Hypervisor.framework through hand-written FFI. It takes a snapshot of RAM and registers, tracks the
16 KiB pages the guest writes with stage-2 write protection, and resets the guest by restoring only
those pages.

![noresidue --help, then a 150,000-input fuzz run in the dashboard](docs/demo.gif)

```
 host process (EL0)                                  guest (EL1)
┌──────────────────────────────────────┐           ┌───────────────────────────────┐
│ noresidue-cli   noresidue-bench            │           │ payload: code, stack, data    │
│      └──────────┬─┘                  │           │                               │
│            noresidue-core               │  hv_vcpu  │ RAM   0x4000_0000  16 MiB     │
│  Vm::run ── exit decoding ───────────┼── _run ──▶│       0x4010_0000  fuzz input │
│  watchdog thread ── hv_vcpus_exit    │           │                               │
│                                      │◀─ exits ──┤ HVC #1 halt  #2 snap  #3 panic│
│  baseline RAM + registers            │           │ UART  0x0900_0000  (unmapped) │
│  dirty-page list                     │           │ everything else: unmapped     │
└───────────────┬──────────────────────┘           └───────────────┬───────────────┘
                │ hv_vm_protect                                    │ store
                ▼                                                  ▼
┌──────────────────────────────────────────────────────────────────────────────────┐
│ stage-2 tables (Hypervisor.framework, EL2)                                       │
│   snapshot:     all RAM becomes R+X                                              │
│   first store:  data abort ─▶ mark page dirty, make it R+W+X, retry the store    │
│   restore:      copy dirty pages back, invalidate I-cache, R+X once per extent   │
└──────────────────────────────────────────────────────────────────────────────────┘
```

The exact contract is in [SPEC.md](SPEC.md). The specification the project started from is
[ADR-001](docs/ADR-001-initial-spec.md).

## Quickstart

Needs an Apple Silicon Mac, macOS 15 or later, Rust and the Xcode command line tools. Tested only on
an M1 with macOS 27.3. The cargo runner signs each binary with the hypervisor entitlement.

```sh
cargo test --workspace -- --test-threads=1    # one VM per process, so never in parallel

cargo run --release -p noresidue-cli -- run hello-uart
cargo run --release -p noresidue-cli -- run --help         # the other built-in guests, or --file
cargo run --release -p noresidue-cli -- fuzz --tui         # q quits
cargo run --release -p noresidue-bench                     # rewrites benches/results/
```

To call `noresidue run` and `noresidue fuzz --tui` directly, sign the binary once after each build:

```sh
cargo build --release && sh scripts/hv-runner.sh target/release/noresidue --version
export PATH="$PWD/target/release:$PATH"
```

## Hardware findings

1. **The first store to a protected page can be a translation fault.** Stage-2 tables are filled
   lazily, so a permission fault appears only if the guest has touched the page before. Handling
   only permission faults reports ordinary stores as unmapped memory
   ([finding 1](FINDINGS.md)).
2. **A restore with no page to protect again leaks stage-1 translations.** `hv_vm_protect` flushes
   the TLB only when a permission changes. With 0 dirty pages, 46 to 66 of 200 runs read through the
   previous run's page tables, while RAM matched the snapshot (finding 6).
3. **Restored code needs instruction cache maintenance.** Without `sys_icache_invalidate` a guest
   that had modified itself ran the modified code after every byte of RAM was back (finding 4).
4. **`hv_vcpus_exit` is sticky.** A cancel that arrives just after the guest stopped ends the *next*
   run, so a late watchdog would time out an innocent input (finding 5). Apple's header does mention
   this one.

[FINDINGS.md](FINDINGS.md) has all twelve, each with a command that reproduces it.

## Benchmarks

Measured on a quiet but not fully idle machine (load average 3.5, AC power): Apple M1,
macOS 27.3, 64 MiB guest.

| p50 | dirty-page restore | full copy | speedup |
|---|---|---|---|
| 1 dirty page | 5.00 µs | 2,189 µs | 438x |
| 64 contiguous | 168 µs | 2,845 µs | 17x |
| 64 scattered | 287 µs | 2,456 µs | 8.6x |
| 512 contiguous | 1.44 ms | 3.40 ms | 2.4x |
| 512 scattered | 2.71 ms | 4.42 ms | 1.6x |
| 3,967 contiguous (97% of RAM) | 11.4 ms | 11.5 ms | 1.01x |
| 1,984 scattered (48% of RAM) | 15.3 ms | 15.7 ms | 1.03x |

| | Value |
|---|---|
| New VM to first UART byte, p50 | 44.0 µs |
| HVC exit round trip, p50 | 834 ns |
| UART store round trip, p50 | 958 ns |
| Fuzzing the built-in parser, one thread | 40,478 execs/s |

Contiguous pages are restored with one protection call, scattered pages (every second one) with one
call each. They are the best and the worst case. This run found no crossover with a full copy for
either, up to as many pages as fit. The last two rows are ties within noise.

The full copy also slows down with scattered pages, although it protects RAM with a single call.
Hypervisor.framework keeps permission ranges in a flat list in userspace, and merging N of them back
takes time that grows with N squared (finding 12).

Charts and percentiles: [benches/results/report.html](benches/results/report.html). Method:
[benches/README.md](benches/README.md).

## Isolation boundaries

**Between the guest and the host:** stage-2 translation. The guest reaches its own RAM and nothing
else. Unmapped accesses, `SMC` and trapped system registers end the run. Hypervisor.framework and the
kernel are trusted, and noresidue does not sandbox its own process.

**Between runs:** a restore resets RAM, general, SIMD and system registers, pointer authentication
keys, stage-1 translations and pending cancels.

**Debug registers (`DBGB*`, `DBGW*`, `MDSCR_EL1`, `MDCCINT_EL1`):** isolated and tested. On macOS a
guest can use hardware breakpoints and watchpoints by default. All but `MDSCR_EL1` used to survive a
restore, so a breakpoint set in one run could fire in the next. Accesses are now trapped and
performed by noresidue, and a restore resets the registers if the guest wrote one. The debug registers
that cannot be reset (OS lock, claim tags, debug channel) are refused (finding 10).

A test writes every architected system register the guest can access and checks that none survives.

**Not covered:** implementation-defined registers, timing (the guest can read a running counter),
and cache or branch predictor side channels. None of these was tested as an attack surface.

## Layout

| Path | Contents |
|---|---|
| `crates/noresidue-core` | VM, exit decoding, dirty tracking, snapshots. No dependencies |
| `crates/noresidue-guests` | A small assembler and the guest payloads |
| `crates/noresidue-bench` | Benchmarks and the report |
| `crates/noresidue-cli` | The `noresidue` command |
| `tests/adversarial.rs` | Hostile guests against the core |
| `docs/demo.tape` | Terminal demo: `vhs docs/demo.tape` |
