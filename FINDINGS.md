# Findings

Hardware quirks, bugs and rejected approaches. Measured on an Apple M1, macOS 27.3 (26C62),
unless noted. Commands run from the workspace root.

## 1. First store to an untouched protected page is a translation fault

**Bug.** The original SPEC (`docs/ADR-001-initial-spec.md`, section 5) describes a write to a protected page as a data abort with a
*permission* fault status. The first implementation accepted only that, and reported
`UnmappedMemoryFault { ipa: 0x40200000, is_write: true }` for an ordinary store to guest RAM.

**Root cause.** Hypervisor.framework fills stage-2 tables lazily, on the guest's first access.
If the page is not in the table yet, a store that the mapping forbids is forwarded as a
translation fault. Whether the *host* touched the page makes no difference.

| Guest access after `hv_vm_protect(R+X)`   | `ESR_EL2`    | DFSC                      |
|-------------------------------------------|--------------|---------------------------|
| `str` to a page the guest never touched   | `0x93d38047` | `0x07` translation, L3    |
| `ldr`, then `str` to the same page        | `0x93d3804f` | `0x0f` permission, L3     |

**Fix.** Inside RAM, a translation fault on a write also marks the page dirty
(`handle_data_abort` in `vm.rs`).

    cargo test -p noresidue-core first_store_is_tracked -- --test-threads=1

## 2. Undefined instructions never reach the host as `EC = 0x00`

An UNDEFINED instruction at EL1 is taken to the guest's own `VBAR_EL1 + 0x200`, not to EL2.
noresidue points `VBAR_EL1` at the unmapped guard region, so the vector fetch raises an instruction
abort. It then reports the original cause from `ESR_EL1` and `ELR_EL1`. `BRK` and alignment
faults arrive the same way, so `IllegalInstruction` carries them too, and its `esr` says which.
`SMC` does exit directly (`EC = 0x17`), with PC still on the instruction.

    cargo test -p noresidue-core illegal_instructions -- --test-threads=1

## 3. After `HVC`, PC already points at the next instruction

Adding 4 would skip an instruction. Data aborts and `WFI` leave PC on the instruction itself.

    cargo test -p noresidue-core uart_and_hypercalls -- --test-threads=1

## 4. Restored code needs instruction cache maintenance

`hv_vm_protect` does not make restored code visible to instruction fetch. Without
`sys_icache_invalidate` on each restored page, a self-modifying guest ran its *patched* code
after a restore that had put every RAM byte back (wrong result on run 2 of 1,000). Comparing RAM
cannot detect this. To reproduce, remove the call in `ram.rs` and run:

    cargo test -p noresidue-core restored_code -- --test-threads=1

## 5. `hv_vcpus_exit` is sticky

A cancel that arrives while the vCPU is stopped makes the *next* `hv_vcpu_run` return
`HV_EXIT_REASON_CANCELED` (documented in `hv_vcpu.h`). A watchdog that fires just as a guest halts
would therefore time out the following, innocent run. `Vm::run` ignores a cancel unless the
watchdog fired during that same run.

    cargo test -p noresidue-core a_late_watchdog -- --test-threads=1

## 6. Stage-1 translations leaked from one run to the next, twice

**Bug.** A guest that turned on its own MMU, without a `TLBI`, read through a page-table mapping from
the *previous* run. RAM matched the snapshot every time, so `verify_ram_matches_snapshot()` could not
see it.

**First fix, which was wrong.** `hv_vm_protect` was seen to flush the guest's TLB when it takes a
permission away. So if no page needed protecting again, a restore took execute permission from page 0
and gave it back. The adversarial test passed, and this file said the leak was closed.

**What the audit found.** It was still open. In a direct experiment 205,626 of 205,930 translations
were stale after a restore. Changing a permission flushes only if the page is in the TLB with that
permission in use:

| Change | Flushes the guest's TLB? |
|---|---|
| Take execute from a page the guest has executed | yes |
| Take write from a page the guest has written | yes |
| Take a permission from a page the guest has not used | **no** |
| Take a permission from all of RAM | yes, but costs about 20 us |
| Set the permissions a page already has | no |

The test's guest ran from page 0, so the test used the one page for which the fix worked.

**Fix.** `flush_guest_tlb` in `vm.rs` makes the guest itself run `TLBI VMALLE1IS` from a page of its
own, on every restore. It costs about 0.6 us, and left 0 stale translations.
`hv_vcpu_invalidate_tlb` would do too, but needs macOS 27.

    cargo test -p noresidue-guests --test adversarial stage1_translations -- --test-threads=1
    cargo test --release -p noresidue-audit --features sabotage -- --test-threads=1

## 7. Unaligned accesses fault while the guest's MMU is off

They arrive as `IllegalInstruction` with `esr` `0x96000021` (load) or `0x96000061` (store), as in
finding 2, because all memory is then Device memory.

    cargo test -p noresidue-guests --test adversarial illegal_instructions -- --test-threads=1

## 8. Merging adjacent dirty pages moved the crossover to the end of RAM

Dirty-page restore first made one `hv_vm_protect` call per page. For adjacent pages in a 64 MiB
guest (4,096 pages) it then lost to a full copy at about 1,300 pages. Now it makes one call per run
of adjacent pages. The guest that dirties every second page is the worst case: nothing merges.

| p50, 64 MiB guest | dirty-page restore | full copy | speedup |
|---|---|---|---|
| 64 adjacent pages | 168 us | 2,845 us | 17x |
| 512 adjacent | 1,440 us | 3,403 us | 2.4x |
| 3,967 adjacent (all that fit) | 11,434 us | 11,514 us | 1.01x |
| 64 scattered pages | 287 us | 2,456 us | 8.6x |
| 512 scattered | 2,705 us | 4,423 us | 1.6x |
| 1,984 scattered (all that fit) | 15,252 us | 15,721 us | 1.03x |

The table is from a quiet machine (load average 3.5), before every restore flushed the TLB (finding 6),
which added about 0.6 us to each. Three earlier runs at 5.5 to 6.5 slowed the full
copy more than the dirty-page restore, which made the speedups look larger (21x at 64 adjacent pages).

In all five runs, scattered pages never reached a crossover. Adjacent pages reached one in a single run,
between 3,939 and 3,967 pages, and none in the other four. The medians are within 10% of each other
from 3,072 adjacent pages up and at 1,984 scattered ones, so there the winner is noise. The gap closes
because both methods pay the instruction cache maintenance of every dirty page (finding 4) and the
protection cost of every separate run (finding 12). With nearly all of RAM dirty they do the same work.

Cost per dirty page inside a dirty-page restore, p50 at 512 pages:

| Step                    | adjacent  | every second page |
|-------------------------|-----------|-------------------|
| copy                    | 0.7 us    | 1.6 us            |
| `sys_icache_invalidate` | 2.3 us    | 2.2 us            |
| `hv_vm_protect`         | 0.04 us   | 2.8 us            |

So merging removes nearly all of the protection cost (1.4 us per page before), but not the 5 us per
page first assumed: instruction cache maintenance is now the largest part. These step timings came
from temporary instrumentation that is not in the tree. The host was busier
for those (load average 5 to 7).

    cargo run --release -p noresidue-bench

## 9. The watchdog fires 1 to 2 ms late

Across several batches of 200 runs, median lateness was 1.05 to 1.59 ms and the worst 4.3 ms. A hanging input
therefore costs its timeout plus 1 to 2 ms.

    cargo test -p noresidue-guests --test adversarial watchdog_latency -- --test-threads=1 --nocapture

## 10. Debug registers leaked from one run to the next

**Bug.** `DBGBVR<n>`, `DBGBCR<n>`, `DBGWVR<n>`, `DBGWCR<n>` and `MDCCINT_EL1` kept their values
across a restore. This was not only visible, it changed behaviour: a breakpoint or watchpoint
planted in one run fired in the next, once that run enabled debug exceptions (`esr` `0xc6000022`
and `0xd6000022`, exception classes `0x31` and `0x35`). `MDSCR_EL1` was already restored.

**What the hardware and SDK do** (macOS 27.3 SDK, `hv_vcpu.h` and `hv_vcpu_types.h`):

| Question | Verified answer |
|---|---|
| Does the SDK expose the registers? | Yes: `HV_SYS_REG_DBG{B,W}{V,C}R0..15_EL1`, `MDSCR_EL1`, `MDCCINT_EL1` |
| Do guest accesses trap by default? | No. Both `hv_vcpu_get_trap_debug_*` return false, and writes take effect |
| How many exist on M1? | 6 breakpoints and 4 watchpoints, from the host's `ID_AA64DFR0_EL1` (`0x10305006`). The guest reads that register as 0 |
| What about the others? | The framework stores all 16 of each, but a guest access to an unimplemented one is UNDEFINED |
| With `hv_vcpu_set_trap_debug_reg_accesses(true)`? | Accesses exit with `EC = 0x18`, including `MDCCINT_EL1`, which `hv_vcpu.h` does not mention |
| Is the OS lock reachable? | No. `OSLAR_EL1` exits with `EC = 0x18` in either mode |

**Fix.** The trap is always on. `vm.rs` performs the access for the guest and notes writes. A restore
resets the 65 registers only if there was one. That costs a normal restore about 0.1 us, and one
after a debug write about 2 us more. Resetting them every time would cost every restore 2 us. Debug
registers the framework has no name for, such as the claim tags and `DBGDTR_EL0`, also kept their
values. They are now `IllegalInstruction`.

    cargo test -p noresidue-guests --test adversarial debug_registers -- --test-threads=1
    cargo test -p noresidue-guests --test adversarial breakpoints_and -- --test-threads=1

## 11. `CSSELR_EL1` and `ACTLR_EL1` leaked too

**Bug.** Found by writing every architected `op0 = 2` and `op0 = 3` system register that a guest can
access and reading it back after a restore. Besides the debug registers, two kept their values.
`ACTLR_EL1` matters: its bit 1 (`EnTSO`) switches the vCPU to a different memory model.

**Fix.** Both are in the restored set. The sweep is now a test. On the code before findings 10 and 11
it lists 27 leaking registers; now it finds 66 writable ones and none leaks.

    cargo test -p noresidue-guests --test adversarial no_system_register -- --test-threads=1 --nocapture

**On M4 the host cannot restore `CSSELR_EL1`.** The same audit on an Apple M4 Pro (macOS 27.3) shows
`CSSELR_EL1` leaking again, and the fix above does not hold there: `hv_vcpu_set_sys_reg(CSSELR_EL1, …)`
returns success but does not change the guest's copy, and `hv_vcpu_get_sys_reg` reads a value decoupled
from it. The host therefore cannot scrub the register; only a write from inside the guest can, and the
reset stays host-side and does not do that. So on M4 a guest can carry a few bits of cache-selector
state (`CSSELR_EL1` chooses the level `CCSIDR_EL1` reports) from one run to the next. It does not cross
VMs, and the register is absent on M1. Listed under "not covered", below. `ACTLR_EL1` restores
correctly on M4.

## 12. Scattered dirty pages make `hv_vm_protect` quadratic, in Apple's userspace code

**Symptom.** `full_restore_snapshot()` takes 11.5 ms for 3,967 adjacent dirty pages but 15.7 ms for
only 1,984 scattered ones. It copies the same 64 MiB each time, and it does **not** protect page by
page: it makes one `hv_vm_protect(RAM_BASE, ram_size, R+X)` call.

**Measurement.** The guest dirties pages, the bulk protect call is timed, then the rest of the restore
(copy, instruction cache, registers). Median of 41, us:

| Dirty pages | bulk protect, adjacent | bulk protect, scattered | rest, adjacent | rest, scattered |
|---|---|---|---|---|
| 64    | 4  | 81    | 2,753 | 2,445 |
| 512   | 19 | 1,022 | 3,562 | 3,424 |
| 1,024 | 34 | 2,906 | 4,580 | 4,598 |
| 1,984 | 69 | 8,679 | 6,748 | 6,847 |

- **Not instruction cache maintenance.** The rest costs the same for both patterns. It does grow with
  the number of dirty pages, by about 2.1 us each, which is why adjacent pages are not free either.
- **Not a stage-2 table walk in XNU.** With 1,984 single pages flipped by the host alone, so that the
  guest never touched them and stage 2 has no entries for them, the call still takes 7,002 us. RAM size makes no
  difference: 448 runs cost 480 us in 16 MiB, 64 MiB and 1 GiB.
- **It is the number of separate runs, roughly squared.** 448, 992 and 1,984 runs cost 480, 1,943 and
  7,002 us. 992 runs of two pages cost the same as 992 runs of one.

**Root cause.** Hypervisor.framework keeps a list of permission ranges in the calling process.
`sample` on a loop of such bulk calls (1,984 runs) puts 94% of the time in `memmove` under
`HvCore::HypervisorMemoryMap::protect`, including `std::vector<MappedRange>::insert`, and 6% in
`hv_trap`, the kernel call. `getrusage` agrees: 93% user time. Changing N ranges in a flat vector
moves up to N elements each time, hence the square.

**Consequences.**
- Nothing to fix in `full_restore_snapshot()`; it is unchanged. Both restore methods pay this cost.
- The write faults that make scattered pages writable pay it too, before the restore starts: creating
  1,984 runs took about 12 ms. Benchmarks here do not time that part.
- **A faster full copy exists.** `hv_vm_unmap` and `hv_vm_map` of all RAM took 3,770 us instead of
  6,947 us at 1,984 runs in a test outside the tree. By estimate, not measurement, a full copy built
  on it would beat the dirty-page restore somewhere between 1,024 and 1,984 scattered pages. Not
  used, because the baseline is defined as one bulk protect call, and correctness was not tested.

    cargo run --release -p noresidue-bench --example protect_cost

## 13. A breakpoint register reads 0 until something writes it, then `0x1e0`

**Bug.** Found by the audit. `DBGBCR<n>_EL1` has bits that always read as 1 on M1. In a new VM they
read as 0 all the same, until the first write to the register. Resetting the debug registers after a
guest had used them (finding 10) wrote the zeros back, and the guest then read `0x1e0`. A run could
tell that an earlier run had used the debug registers.

**Fix.** `Vm::new` writes each of them once, so they always read `0x1e0`.

    cargo test --release -p noresidue-audit --features sabotage -- --test-threads=1

## 14. Some of what a guest can read belongs to the physical core

These differ between two runs without any leak, so the audit ignores them:

| Register | What changes |
|---|---|
| `CCSIDR_EL1` | Cache geometry: `0x700fe03a` or `0x701fe03a`, for performance and efficiency cores |
| `MDSCR_EL1`, `MDCCSR_EL0`, bits 29 and 30 | Come and go with the core. Every guest access that could set them traps |
| `CNT*CT*_EL0`, `CNT*_TVAL_EL0` | Running time |

Consequence: a guest can tell which kind of core it runs on.

    cargo run --release -p noresidue-cli -- audit

## 15. Fuzzing a real C library: stb_image 2.08

An old release, from 2015, chosen because it has known bugs. These results say nothing about current
releases. With one million inputs from seed 1:

| Build | Time | Crash sites |
|---|---|---|
| plain | 37 s | 3, all of them failed assertions |
| `--asan` | 63 s | 17: 2 failed assertions and 15 memory errors in the heap, the stack and a global table |

The sanitizer's runtime and the line table reader are ours, so each of the 20 saved inputs was also run
on macOS under Apple's AddressSanitizer. All of them fail there too. For the 15 memory errors it names the
same kind of error and the same line.

Learning from comparisons is worth it even with good inputs to start from. With `--asan`, 300,000 inputs
and seeds 1 to 3 it found 15, 9 and 9 crash sites, and 11, 6 and 6 with `--no-compares`.

Mistakes on the way:
- All failed assertions stop at the same `HVC`, so they counted as one crash. The caller in `X30` is
  now part of a crash's identity.
- The compiler ignores `-fsanitize-coverage=trace-cmp` without a word unless it is also asked for some
  kind of coverage. The first measurement of learning compared it with itself.
- Before crashes were grouped by location, the built-in parser with 4 planted bugs reported 108
  "unique" ones. It now reports 4.

    sh targets/build.sh targets/stb_image
    cargo run --release -p noresidue-cli -- fuzz --target targets/stb_image/target.elf \
        --corpus targets/stb_image/seeds --iters 1000000

The same with `build.sh --asan` and `target-asan.elf` gives the other result.

## Security and isolation

What one run cannot pass to the next, each covered by a test:

- RAM contents, including host-injected input and self-modified code (findings 4 and 8).
- General, SIMD, system and pointer authentication registers (`registers_do_not_leak_between_runs`,
  finding 11).
- Breakpoints, watchpoints and other debug state (finding 10).
- Stage-1 translations (finding 6), whether debug registers were used before (finding 13), and a late watchdog cancel (finding 5).

What is **not** covered:

- **Implementation-defined registers** (`CRn` 11 and 15 with `op0 = 3`). The sweep skips them because
  writing undocumented registers on a machine in use is not safe. The two that were tried
  (`S3_0_C15_C0_0`, `S3_4_C15_C1_4`) trap.
- **Time.** The guest can read the running virtual counter, so runs can tell the time apart.
- **Microarchitectural state** (caches, branch predictors). Nothing flushes it for this purpose, and
  side channels were not tested.
- **`CSSELR_EL1` on M4.** The host cannot restore it there (finding 11): `hv_vcpu_set_sys_reg` reports
  success but does not change the guest's copy, so a guest can pass a few bits of cache-selector state
  between runs. Scrubbing it would need a write from inside the guest on every reset, which the
  host-side reset does not do. It does not cross VMs, and the register is absent on M1.
- **Hypervisor.framework and the kernel** are trusted. noresidue adds no sandbox around its own process.

## Design notes

- **More registers are restored than the original SPEC lists** (ADR-001, section 5). The listed set lets a guest carry state
  across a restore in `Q0..Q31`, `TPIDR_*`, `SP_EL0`, `FPSR` and others.
  Tests: `registers_do_not_leak_between_runs`, `no_system_register_survives_a_restore`.
- **Host writes count as dirty.** `write_guest_mem` bypasses stage-2 protection, so injected fuzz
  input would otherwise survive `restore_snapshot()`.
- **The full-restore baseline invalidates the instruction cache only for dirty pages.** That is all
  correctness needs, and doing more would flatter the dirty-page numbers.
- **Known ambiguity:** a guest that has handled an exception, then unmaps its vectors and jumps to
  one, would be reported as `IllegalInstruction` instead of `UnmappedMemoryFault`.
  Confirmed by `a_jump_to_an_unmapped_vector_after_an_exception_is_misreported`.
