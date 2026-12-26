# noresidue — Technical Specification & Module Contract

This describes the implementation as verified on an Apple M1 with macOS 27.3. The specification it
was built from is kept unchanged in [ADR-001](docs/ADR-001-initial-spec.md). Where hardware behaved
differently, the text here follows the hardware and cites [FINDINGS.md](FINDINGS.md) as "F1", "F2"
and so on.

## 1. Mission & Scope
`noresidue` is a minimal, auditable ARM64 snapshot-and-reset microVMM for Apple Silicon built
directly on Apple's `Hypervisor.framework` (`hv_vm_*` / `hv_vcpu_*`).

Core engineering thesis: execute untrusted bare-metal ARM64 payloads inside hardware-isolated
EL1 guest memory, track every mutated 16 KiB guest page via `hv_vm_protect` stage-2 write
faults, and restore clean snapshot state by copying back ONLY dirty pages. That takes microseconds
for a few dirty pages and grows with their number (F8).

Second thesis: a reset is only useful if nothing survives it, and that can be tested. The audit
(section 9) compares what a guest can see after a reset with what it sees in a new VM.

### Explicit Non-Goals
- No Linux kernel boot, no VirtIO-PCI stack, no GUI/Electron/web server.
- No third-party hypervisor wrapper crates (`applevisor`, etc.); direct minimal FFI verified
  against the local macOS SDK headers ONLY.
- No macOS guest virtualization.

## 2. Physical Memory Map (Apple Silicon 16 KiB Page Granularity)
All IPA addresses and sizes MUST be aligned to `PAGE_SIZE = 16_384` (0x4000).

| IPA Range                   | Size   | Purpose                                         |
|-----------------------------|--------|-------------------------------------------------|
| `0x0800_0000 - 0x0800_3FFF` | 16 KiB | Execute-only. The four instructions a reset runs to flush the guest's TLB (F6) |
| Rest of `0x0000_0000 - 0x08FF_FFFF` | Unmapped | Guard region (access MUST trap as Data/Inst Abort). `VBAR_EL1` starts at 0, so guest exceptions land here (section 3) |
| `0x0900_0000 - 0x0900_3FFF` | 16 KiB | Emulated PL011-lite MMIO UART. Only offset +0x00 exists |
| `0x4000_0000 - (base+size)` | Configurable (default 16 MiB) | Guest RAM (code + stack + data + fuzz input) |

Every other IPA is unmapped too. RAM is mapped read, write and execute until the first snapshot.

### Guest RAM Layout (relative to `RAM_BASE = 0x4000_0000`)
- `0x4000_0000`: Entry point (`PC` starts here, `EL1h` / `CPSR = 0x3C5` — DAIF masked).
- `0x4000_0000 + ram_size - 0x1000`: Initial stack pointer (`SP_EL1`, 16-byte aligned).
- `0x4010_0000`: Default Fuzz Input Buffer (`INPUT_IPA`, 64 KiB max) where host injects mutated inputs before each `run()`.

## 3. Guest-to-Host Hypercall ABI (`HVC #imm16`)
Guest code communicates termination/status via AArch64 `HVC` instructions:
- `HVC #0x0001`: Clean halt (`ExitReason::Halted { code: x0 }`).
- `HVC #0x0002`: Snapshot checkpoint request (`ExitReason::SnapshotRequested`). Host captures
  clean RAM + vCPU register state at this exact PC (advanced past the HVC) and write-protects
  writable RAM pages for subsequent dirty-page tracking.
- `HVC #0x0003`: Guest self-reported crash/assertion failure (`ExitReason::GuestPanic { code: x0 }`).
- Any other `HVC` immediate -> `ExitReason::UnknownHypercall(imm)`. A guest that jumps to the flush
  page ends with `UnknownHypercall(0xf1)`.

On an `HVC` exit the hardware has already advanced `PC`; the VMM must not add 4 (F3).

### Guest exceptions
Undefined instructions, `BRK`, alignment faults and debug exceptions are taken to the guest's own
EL1 vectors. The host never sees them as `EC = 0x00` (F2).
- `VBAR_EL1` starts at 0, inside the guard region. The vector fetch then raises an instruction
  abort, and the VMM reports the original cause from `ESR_EL1` and `ELR_EL1` as
  `ExitReason::IllegalInstruction { esr, pc }`. The `esr` says which exception it was.
- A guest that installs its own vectors handles its own exceptions.
- `SMC` and trapped system registers (`EC = 0x17`, `0x18`) exit directly and are also reported as
  `IllegalInstruction`. Debug registers are the exception: see section 5.
- `WFI`/`WFE` are skipped. No interrupt is ever delivered, and the virtual timer is masked.
- With the guest's MMU off all memory is Device memory, so unaligned accesses fault (F7).

## 4. MMIO Serial Console Protocol (`0x0900_0000`)
- Unmapped in stage-2 page tables so every access triggers a Data Abort (`EC = 0x24`).
- Write to `0x0900_0000` (any single-register width): append `(val & 0xFF) as u8` to the VM's
  bounded serial buffer (default 64 KiB cap) and advance `PC += 4`. Once it is full, new bytes are
  dropped and counted by `serial_dropped()`. Clearing the buffer or restoring a snapshot resets the count.
- `SRT = 31` in the syndrome is `XZR`: a store of it writes 0, a load into it is discarded.
- Read from `0x0900_0000`: return `0` in target register and advance `PC += 4`.
- Accesses for which hardware gives no register (`ISV = 0`: pairs, writeback, SIMD) are not
  emulated and count as unmapped.
- Writes/reads to ANY other unmapped IPA, including the rest of the UART page -> `ExitReason::UnmappedMemoryFault { ipa, is_write }`.

## 5. Dirty-Page Snapshot & Reset Protocol (Core Invariant)
1. **Capture (`take_snapshot()`):**
   - Copies all Guest RAM bytes into an immutable host `baseline_ram` buffer.
   - Captures the vCPU state listed under "Isolated register set".
   - Calls `hv_vm_protect(RAM_BASE, ram_size, HV_MEMORY_READ | HV_MEMORY_EXEC)` to strip write permission.
   - Clears the dirty-page list.
2. **During Execution:**
   - A guest write to a protected RAM page exits with a Data Abort (`EC = 0x24`) and the faulting
     `IPA`. The status is a *permission* fault only if the guest has touched the page before.
     Stage-2 tables are filled lazily, so the first store to an untouched page is a *translation*
     fault (F1). Inside RAM both mean the same. Faults on a stage-1 table walk are treated as
     writes too.
   - The VMM marks the page dirty, calls `hv_vm_protect(page_ipa, PAGE_SIZE, READ | WRITE | EXEC)`,
     increments `dirty_page_faults` and resumes at the SAME `PC`, so the store retries.
   - Host writes (`write_guest_mem`, `load_binary`) after a snapshot also mark pages dirty, but do
     not unprotect them.
3. **Reset (`restore_snapshot()`):**
   - Sorts the dirty pages and merges adjacent ones into extents.
   - For each extent, copies the bytes back from `baseline_ram` and calls `sys_icache_invalidate`.
     Without the latter the guest can execute stale instructions although RAM is correct (F4).
   - For each extent of *guest-written* pages, calls `hv_vm_protect(start, len, READ | EXEC)` once.
   - Always flushes the guest's TLB, by running `TLBI VMALLE1IS; DSB ISH; ISB; HVC` on the vCPU with
     the MMU off. Stage-1 translations would otherwise reach the next run. No call of the framework
     that exists on macOS 15 does this reliably (F6).
   - Restores the registers, then clears the dirty-page list, the serial buffer and its drop count.
   - Returns the number of dirty pages.
   - `full_restore_snapshot()` gives the same guarantees but copies all of RAM.
   - **Correctness Invariant:** After either restore, live guest RAM MUST equal `baseline_ram` byte
     for byte. This is necessary, not sufficient: F4, F6 and F10 were leaks with identical RAM.

### Isolated register set
Restored on every reset:
- `X0..X30`, `PC`, `CPSR`, `FPCR`, `FPSR`, `Q0..Q31`.
- `SP_EL0`, `SP_EL1`, `ELR_EL1`, `SPSR_EL1`, `ESR_EL1`, `FAR_EL1`, `AFSR0_EL1`, `AFSR1_EL1`,
  `PAR_EL1`, `VBAR_EL1`.
- `SCTLR_EL1`, `ACTLR_EL1` (`EnTSO`), `CPACR_EL1`, `TTBR0_EL1`, `TTBR1_EL1`, `TCR_EL1`,
  `MAIR_EL1`, `AMAIR_EL1`, `CONTEXTIDR_EL1`, `CSSELR_EL1`.
- `TPIDR_EL0`, `TPIDR_EL1`, `TPIDRRO_EL0`, `CNTKCTL_EL1`, `CNTV_CTL_EL0`, `CNTV_CVAL_EL0`.
- `MDSCR_EL1` and the ten pointer authentication key registers.

Written once when the VM is created (F13), then restored only if the guest wrote a debug register
(F10):
- `DBGBVR<n>_EL1`, `DBGBCR<n>_EL1`, `DBGWVR<n>_EL1`, `DBGWCR<n>_EL1`, `MDCCINT_EL1`.
- `hv_vcpu_set_trap_debug_reg_accesses` is always on. The VMM performs these accesses for the guest,
  which counts one `other_exits` each, and notes writes. Debug registers that the framework cannot
  restore, or that the CPU does not implement, are `IllegalInstruction`.

The test `no_system_register_survives_a_restore` writes every architected `op0 = 2` and `op0 = 3`
register the guest can access and checks that a restore undoes it.

## 6. Apple Silicon Hypervisor.framework Lifecycle Invariants
- Apple enforces ONE active VM per host process (`hv_vm_create`) and ONE vCPU per host thread (`hv_vcpu_create`).
- `hv_vcpu_destroy` MUST execute on the owning thread BEFORE `hv_vm_destroy`, otherwise `hv_vm_destroy` returns `HV_BUSY`.
- Enforce process-wide VM exclusivity with a global `Mutex<()>` guard inside `Vm`, and run integration tests with `--test-threads=1`.
- Enforce deterministic execution limits: every `run()` accepts a `RunLimits { max_exits: u64, timeout: Duration }`. Use a watchdog thread calling `hv_vcpus_exit(&vcpu_id, 1)` to preempt infinite guest loops cleanly (`ExitReason::Timeout`).
- `hv_vcpus_exit` is sticky: a cancel that arrives while the vCPU is stopped ends the *next* run.
  `run()` ignores a cancel unless the watchdog fired during that same run (F5).
- Timeouts are late by 1 to 2 ms in the median (F9).
- `Vm` is `!Send`. `Vm::new` waits while another thread owns a VM, and returns
  `VmError::AlreadyActive` if this thread does.

## 7. Pinned Public API (`crates/noresidue-core`)
The other crates depend on these exact public types and methods:

```rust
pub const PAGE_SIZE: usize = 16_384;
pub const UART_IPA: u64 = 0x0900_0000;
pub const RAM_BASE: u64 = 0x4000_0000;
pub const INPUT_IPA: u64 = 0x4010_0000;

#[derive(Debug, Clone)]
pub struct VmConfig {
    pub ram_size: usize,            // multiple of PAGE_SIZE, default 16 * 1024 * 1024
    pub serial_buffer_cap: usize,   // default 65_536
}

#[derive(Debug, Clone, Copy)]
pub struct RunLimits {
    pub max_exits: u64,
    pub timeout: std::time::Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    Halted { code: u64 },
    SnapshotRequested,
    GuestPanic { code: u64 },
    UnknownHypercall(u16),
    UnmappedMemoryFault { ipa: u64, is_write: bool },
    IllegalInstruction { esr: u64, pc: u64 },
    ExitLimitExceeded,
    Timeout,
}

#[derive(Debug, Default, Clone)]
pub struct TelemetrySnapshot {
    pub total_exits: u64,
    pub mmio_uart_writes: u64,
    pub dirty_page_faults: u64,
    pub hvc_exits: u64,
    pub other_exits: u64,
    pub last_dirty_pages: usize,
    pub total_resets: u64,
}

pub struct Vm { /* ... */ }
impl Vm {
    pub fn new(config: VmConfig) -> Result<Self, VmError>;
    pub fn load_binary(&mut self, offset: usize, bytes: &[u8]) -> Result<(), VmError>;
    pub fn write_guest_mem(&mut self, ipa: u64, bytes: &[u8]) -> Result<(), VmError>;
    pub fn read_guest_mem(&self, ipa: u64, buf: &mut [u8]) -> Result<(), VmError>;
    pub fn set_pc(&mut self, pc: u64) -> Result<(), VmError>;
    pub fn set_reg(&mut self, reg: u8, val: u64) -> Result<(), VmError>;
    pub fn get_reg(&self, reg: u8) -> Result<u64, VmError>;
    pub fn take_snapshot(&mut self) -> Result<(), VmError>;
    pub fn restore_snapshot(&mut self) -> Result<usize, VmError>; // returns count of dirty pages restored
    pub fn full_restore_snapshot(&mut self) -> Result<(), VmError>; // baseline comparison: copies ALL RAM
    pub fn run(&mut self, limits: RunLimits) -> Result<ExitReason, VmError>;
    pub fn serial_output(&self) -> &[u8];
    pub fn serial_dropped(&self) -> u64; // bytes lost to the cap since the buffer was last cleared
    pub fn clear_serial_output(&mut self);
    pub fn telemetry(&self) -> TelemetrySnapshot;
    pub fn verify_ram_matches_snapshot(&self) -> bool;
    pub fn pc(&self) -> Result<u64, VmError>;
    pub fn ram_end(&self) -> u64;
    // Coverage: the first execution of each of these instructions is reported once.
    pub fn set_coverage_points(&mut self, points: &[u64]) -> Result<(), VmError>;
    pub fn take_new_coverage(&mut self) -> Vec<u64>;
    // Only with the feature `sabotage`: leaves one step out of every restore.
    pub fn sabotage(&mut self, step: RestoreStep);
}
```

`ExitReason::IllegalInstruction` covers every guest exception described in section 3, not only
undefined instructions.

## 8. Fuzz Targets
`noresidue fuzz --target FILE` accepts a statically linked, little-endian AArch64 ELF64 (`ET_EXEC`)
whose segments lie in guest RAM, or raw code loaded and entered at `RAM_BASE`.
- The target runs from its entry point to `HVC #2`, which is where the snapshot is taken.
- Before each run the host places the input so that it *ends* at the end of RAM, and sets `X0` to its
  address and `X1` to its length. A read past the end of the input is then an unmapped access.
- The run ends with `HVC #1`. `HVC #3`, an unmapped access or an exception is a crash, a timeout is a
  hang.
- A crash is identified by its kind and `PC`, and for `HVC #3` also by `X30`, the caller. Its input is
  then shortened, and what remains zeroed, for as long as that crash stays the same. It is
  reported only after the same input was run again in a new VM and after a reset. The report says if either did not crash.
- Coverage points are the targets of direct branches in executable segments, and the instruction after
  each conditional one. Data in an executable segment could be mistaken for code.

`targets/build.sh DIR` builds C code that defines `LLVMFuzzerTestOneInput` into such an ELF. The guest
has a small libc. Constructors run before the snapshot.

**AddressSanitizer.** `targets/build.sh --asan DIR` has the compiler check the shadow byte of each
access, at `(address >> 3) + 0x38DC_0000`. The shadow of all 16 MiB of RAM lies at `0x40DC_0000`,
between heap and stack. `targets/asan.c` maintains it and reports an error with `HVC #3`:
`X0 = 0xA5A1`, `X1` = address, `X2` = size, `X3` = 0 for a read, 1 for a write and 2 for `free`,
`X4` = the shadow byte that forbids it, `X30` = where. Not noticed: an access that skips over a redzone
into other valid memory, one of the up to 7 bytes before an input that does not start on a multiple of
8, and a stack overflow, which runs into the shadow.

**Names and lines.** Functions come from the ELF symbol table, lines from a DWARF 4 `.debug_line`
section, which `build.sh` asks for. Both are optional. Code that the compiler shared between lines has
no line.

**Comparisons.** `build.sh` has the compiler call `targets/compares.c` before each comparison
(`-fsanitize-coverage=trace-cmp`). It records nothing unless the host sets `on` in the table at the
symbol `noresidue_compares`: `u32 on`, `u32 count`, then 1000 records of `u64 size, a, b`. The host does
that for one extra run of each input that reached new code. Wherever the input holds one of the two
values, in either byte order, it then tries the other one, and its neighbours. If one is the length of
the input, it tries the other length. Half of the later inputs come from this, while there are any.
`--no-compares` turns it off.

**Resuming.** `--resume DIR` names a directory with one file for each input that reached new code. They
run first the next time, and their number changes the seed.

**Coverage page.** `--coverage-html FILE` counts a line as reached if any block with code from it ran. It
assumes that calls return. Code in a block that no direct branch leads to is left out.

**Several processes.** `--jobs N` starts N copies of the program, because a process can have one VM
only. Each has its own seed and a share of the inputs. They report to the parent through pipes, and it
passes on inputs that reach code that is new to all of them. Which worker is first depends on timing,
so only `--jobs 1` is reproducible.

## 9. The Audit (`crates/noresidue-audit`)
Everything a guest can observe is compared between two runs of the same probe: in a new VM where
nothing else ran, and after a random guest program and a reset.
- **Compared:** `X0..X30`, `PC`, `SP`, `Q0..Q31`, all of RAM, every system register encoding with
  `op0` 2 or 3 that can be read at EL1 (found by trying each), the result of running code that the
  program had patched (instruction cache), and memory behind a virtual address that the program had
  mapped elsewhere (TLB).
- **Excluded:** implementation-defined registers (`op0 = 3`, `CRn` 11 and 15), running counters and
  timer values, and bits that belong to the physical core (F14).
- A difference is shrunk to the shortest program that still causes it.
- **Self-test:** the audit is repeated with each step of the restore left out in turn. Each must be
  reported, except those that restore a register no guest can change on this CPU.
- Any VMM can be audited by implementing the trait `Subject`.

An audit without findings is evidence and not proof. It covers the state listed here, on the chip and
macOS version where it ran. Results by chip are in `reports/`.
