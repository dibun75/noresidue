# Auditing your own VMM

`noresidue-audit` tests any VMM on Apple Silicon that can implement the trait `Subject`. It knows
nothing about how the reset works. It compares what a guest sees after a reset with what it sees in a
new VM.

Start from [naive_reset.rs](../crates/noresidue-audit/examples/naive_reset.rs), which audits a reset
that restores only RAM and the general registers:

```sh
cargo run --release -p noresidue-audit --example naive_reset
```

## What your VM must provide

| | |
|---|---|
| RAM | `RAM_SIZE` (16 MiB) of zeros at `0x4000_0000`, readable, writable and executable |
| Start state | one vCPU at EL1h, interrupts masked, MMU off, `VBAR_EL1` at an unmapped address, no timer interrupt |
| `HVC #1` | stops the guest. `run` returns `Stop::Halted` with `X0` |
| Anything else | stops the guest too, as `Stop::Other` with a text that is the same for the same cause |
| Endless loops | `run` must give up after a few milliseconds |

`create` must return a new VM each time. The previous one has been dropped by then, which matters
because macOS allows one VM per process. The binary needs the `com.apple.security.hypervisor`
entitlement.

## The six methods

- `write` and `read` access RAM from the host. If your reset tracks dirty pages, `write` must count as
  a change, and it must make new code visible to the guest (`sys_icache_invalidate`).
- `run` sets `PC` and runs.
- `snapshot` and `reset` are what is being tested. Call the real code and nothing more.
- `registers` returns `X0` to `X30` and `PC`.

## Reading the result

Each `Residue` has the shortest guest program that causes it and the differences it caused. If
`reproduced` is false, the program did not cause it again on its own, so it may depend on what ran
before, or on chance.

These are common causes:

| Difference | Look at |
|---|---|
| `Q0` to `Q31` | whether SIMD registers are saved, and how they are passed: `hv_simd_fp_uchar16_t` is a vector |
| `DBGBVR`, `DBGBCR`, `DBGWVR`, `DBGWCR` | debug registers, which a guest can write by default ([finding 10](../FINDINGS.md)) |
| the result of a function | instruction cache maintenance after copying pages (finding 4) |
| memory behind a virtual address | the guest's TLB (finding 6) |
| another system register | the list of registers you save |

No findings means that this audit found nothing on this chip and macOS version. It does not cover
devices, interrupt controllers beyond the registers a guest can read, implementation-defined registers,
or side channels.

If you find a leak in someone else's project, tell its authors privately before you publish it.
