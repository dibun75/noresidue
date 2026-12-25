# hvsnap — Technical Specification & Module Contract

## 1. Mission & Scope
`hvsnap` is a minimal, auditable ARM64 snapshot-and-reset microVMM for Apple Silicon built
directly on Apple's `Hypervisor.framework` (`hv_vm_*` / `hv_vcpu_*`).

Core engineering thesis: execute untrusted bare-metal ARM64 payloads inside hardware-isolated
EL1 guest memory, track every mutated 16 KiB guest page via `hv_vm_protect` stage-2 write
faults, and restore clean snapshot state in microseconds by copying back ONLY dirty pages.

### Explicit Non-Goals
- No Linux kernel boot, no VirtIO-PCI stack, no GUI/Electron/web server.
- No third-party hypervisor wrapper crates (`applevisor`, etc.); direct minimal FFI verified
  against the local macOS SDK headers ONLY.
- No macOS guest virtualization.

## 2. Physical Memory Map (Apple Silicon 16 KiB Page Granularity)
All IPA addresses and sizes MUST be aligned to `PAGE_SIZE = 16_384` (0x4000).

| IPA Range                   | Size   | Purpose                                         |
|-----------------------------|--------|-------------------------------------------------|
| `0x0000_0000 - 0x08FF_FFFF` | Unmapped | Guard region (access MUST trap as Data/Inst Abort) |
| `0x0900_0000 - 0x0900_3FFF` | 16 KiB | Emulated PL011-lite MMIO UART (TX at +0x00)     |
| `0x4000_0000 - (base+size)` | Configurable (default 16 MiB) | Guest RAM (code + stack + data + fuzz input) |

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
- Any other `HVC` immediate -> `ExitReason::UnknownHypercall(imm)`.

## 4. MMIO Serial Console Protocol (`0x0900_0000`)
- Unmapped in stage-2 page tables so every access triggers a Data Abort (`EC = 0x24`).
- Write to `0x0900_0000` (byte/word): append `(val & 0xFF) as u8` to the VM's bounded serial
  ring buffer (default 64 KiB cap; drop/count overflow bytes without panicking) and advance `PC += 4`.
- Read from `0x0900_0000`: return `0` in target register and advance `PC += 4`.
- Writes/reads to ANY other unmapped IPA -> `ExitReason::UnmappedMemoryFault { ipa, is_write }`.

## 5. Dirty-Page Snapshot & Reset Protocol (Core Invariant)
1. **Capture (`take_snapshot()`):**
   - Copies all Guest RAM bytes into an immutable host `baseline_ram` buffer.
   - Captures core vCPU state (`X0..X30`, `PC`, `CPSR`, `SP_EL1`, `VBAR_EL1`, `SCTLR_EL1`, `TTBR0_EL1`, `TCR_EL1`, `MAIR_EL1`).
   - Calls `hv_vm_protect(RAM_BASE, ram_size, HV_MEMORY_READ | HV_MEMORY_EXEC)` to strip write permission.
   - Clears `dirty_pages` bitmap/vec.
2. **During Execution:**
   - When guest writes to a write-protected RAM page, hardware exits with Data Abort (`EC = 0x24`, `WnR = 1`, `DFSC` permission fault) and faulting `IPA`.
   - VMM aligns `page_ipa = ipa & !(PAGE_SIZE - 1)`.
   - VMM marks `page_ipa` dirty, calls `hv_vm_protect(page_ipa, PAGE_SIZE, HV_MEMORY_READ | HV_MEMORY_WRITE | HV_MEMORY_EXEC)`, increments `Telemetry::dirty_page_faults`, and resumes vCPU at the SAME `PC` (do NOT advance `PC`, so the store retries cleanly).
3. **Reset (`restore_snapshot()`):**
   - For ONLY each page in `dirty_pages`:
     - `memcpy` 16 KiB from `baseline_ram` back into live guest RAM.
     - Re-protect that single page via `hv_vm_protect(page_ipa, PAGE_SIZE, HV_MEMORY_READ | HV_MEMORY_EXEC)`.
   - Restores saved vCPU registers.
   - Clears `dirty_pages` and serial output buffer.
   - **Correctness Invariant:** After `restore_snapshot()`, a byte-for-byte comparison between live guest RAM and `baseline_ram` MUST be identical.

## 6. Apple Silicon Hypervisor.framework Lifecycle Invariants
- Apple enforces ONE active VM per host process (`hv_vm_create`) and ONE vCPU per host thread (`hv_vcpu_create`).
- `hv_vcpu_destroy` MUST execute on the owning thread BEFORE `hv_vm_destroy`, otherwise `hv_vm_destroy` returns `HV_BUSY`.
- Enforce process-wide VM exclusivity with a global `Mutex<()>` guard inside `Vm`, and run integration tests with `--test-threads=1`.
- Enforce deterministic execution limits: every `run()` accepts a `RunLimits { max_exits: u64, timeout: Duration }`. Use a watchdog thread calling `hv_vcpus_exit(&vcpu_id, 1)` to preempt infinite guest loops cleanly (`ExitReason::Timeout`).

## 7. Pinned Public API (`crates/hvsnap-core`)
Streams 2 and 3 depend on these exact public types and methods:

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
    pub fn clear_serial_output(&mut self);
    pub fn telemetry(&self) -> TelemetrySnapshot;
    pub fn verify_ram_matches_snapshot(&self) -> bool;
}
```

## 8. File Ownership Rules (Parallel Streams)
- **Stream 1:** `crates/hvsnap-core/**`, `crates/hvsnap-cli/**`
- **Stream 2:** `crates/hvsnap-guests/**`, `tests/**`, appends findings to `FINDINGS.md`
- **Stream 3:** `crates/hvsnap-bench/**`, `benches/**`