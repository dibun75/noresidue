//! The VM: lifecycle, guest memory and register access, and the exit loop.

use crate::coverage::Coverage;
use crate::esr::{self, DataAbort, FaultStatus, Syndrome, TransferReg};
use crate::ffi::{self, HvVcpuExit, Q};
use crate::ram::GuestRam;
use crate::snapshot::{DirtyPages, RestoreStep, Snapshot, READ_WRITE_EXEC};
use crate::watchdog::Watchdog;
use std::cell::Cell;
use std::fmt;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub const PAGE_SIZE: usize = 16_384;
/// One page that the guest can execute but not read or write. See
/// [`Vcpu::flush_guest_tlb`].
const FLUSH_IPA: u64 = 0x0800_0000;
/// `tlbi vmalle1is`, `dsb ish`, `isb`, `hvc #0xf1`
const FLUSH_CODE: [u32; 4] = [0xd508_831f, 0xd503_3b9f, 0xd503_3fdf, 0xd400_1e22];
pub const UART_IPA: u64 = 0x0900_0000;
pub const RAM_BASE: u64 = 0x4000_0000;
pub const INPUT_IPA: u64 = 0x4010_0000;

/// EL1h with D, A, I and F masked.
const CPSR_EL1H_MASKED: u64 = 0x3c5;
/// Distance from the end of RAM to the initial stack pointer.
const STACK_HEADROOM: u64 = 0x1000;
/// RAM must end within the 36-bit IPA space every Apple Silicon Mac supports.
const MAX_RAM: usize = (1 << 36) - RAM_BASE as usize;

#[derive(Debug, Clone)]
pub struct VmConfig {
    /// Must be a multiple of [`PAGE_SIZE`].
    pub ram_size: usize,
    /// Serial bytes past this are dropped until the output is cleared.
    pub serial_buffer_cap: usize,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self { ram_size: 16 * 1024 * 1024, serial_buffer_cap: 65_536 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RunLimits {
    pub max_exits: u64,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitReason {
    Halted { code: u64 },
    SnapshotRequested,
    GuestPanic { code: u64 },
    UnknownHypercall(u16),
    UnmappedMemoryFault { ipa: u64, is_write: bool },
    /// An UNDEFINED or trapped instruction, or any other synchronous EL1
    /// exception for which the guest has no handler mapped. `esr` tells which.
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

#[derive(Debug)]
pub enum VmError {
    /// A Hypervisor.framework call failed.
    Hypervisor { call: &'static str, code: i32 },
    /// A host OS call failed.
    Host(std::io::Error),
    InvalidConfig(&'static str),
    /// This thread already owns a live [`Vm`].
    AlreadyActive,
    /// The range is not entirely inside guest RAM.
    OutOfBounds { ipa: u64, len: usize },
    /// Only X0..=X30 are addressable; 31 would be XZR.
    InvalidRegister(u8),
    NoSnapshot,
    /// An exit that a correct guest and host cannot cause.
    UnexpectedExit { reason: u32, esr: u64, pc: u64 },
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hypervisor { call, code } => {
                let name = match *code as u32 {
                    0xfae9_4001 => "HV_ERROR",
                    0xfae9_4002 => "HV_BUSY",
                    0xfae9_4003 => "HV_BAD_ARGUMENT",
                    0xfae9_4004 => "HV_ILLEGAL_GUEST_STATE",
                    0xfae9_4005 => "HV_NO_RESOURCES",
                    0xfae9_4006 => "HV_NO_DEVICE",
                    0xfae9_4007 => "HV_DENIED: is the binary signed with entitlements.plist?",
                    0xfae9_4008 => "HV_EXISTS",
                    0xfae9_400f => "HV_UNSUPPORTED",
                    _ => "unknown error",
                };
                write!(f, "{call} failed: {:#x} ({name})", *code as u32)
            }
            Self::Host(err) => write!(f, "host call failed: {err}"),
            Self::InvalidConfig(why) => write!(f, "invalid VM configuration: {why}"),
            Self::AlreadyActive => f.write_str("this thread already owns a VM"),
            Self::OutOfBounds { ipa, len } => {
                write!(f, "{len} bytes at {ipa:#x} are not inside guest RAM")
            }
            Self::InvalidRegister(reg) => write!(f, "x{reg} is not a general-purpose register"),
            Self::NoSnapshot => f.write_str("no snapshot has been taken"),
            Self::UnexpectedExit { reason, esr, pc } => {
                write!(f, "unexpected exit {reason} (esr {esr:#x}, pc {pc:#x})")
            }
        }
    }
}

impl std::error::Error for VmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Host(err) => Some(err),
            _ => None,
        }
    }
}

pub(crate) fn hv(call: &'static str, code: ffi::HvReturn) -> Result<(), VmError> {
    match code {
        ffi::HV_SUCCESS => Ok(()),
        code => Err(VmError::Hypervisor { call, code }),
    }
}

/// Holds the right to own this process's only VM.
struct ProcessSlot(#[allow(dead_code)] MutexGuard<'static, ()>);

static PROCESS_VM: Mutex<()> = Mutex::new(());
thread_local!(static THREAD_HAS_VM: Cell<bool> = const { Cell::new(false) });

impl ProcessSlot {
    /// Waits for a VM on another thread, but fails for one on this thread,
    /// where waiting would deadlock.
    fn acquire() -> Result<Self, VmError> {
        if THREAD_HAS_VM.get() {
            return Err(VmError::AlreadyActive);
        }
        let guard = PROCESS_VM.lock().unwrap_or_else(PoisonError::into_inner);
        THREAD_HAS_VM.set(true);
        Ok(Self(guard))
    }
}

impl Drop for ProcessSlot {
    fn drop(&mut self) {
        THREAD_HAS_VM.set(false);
    }
}

/// `hv_vm_create` paired with `hv_vm_destroy`, plus the mapping of guest RAM.
struct Stage2 {
    mapped: usize,
    flush_page: GuestRam,
}

impl Stage2 {
    fn new(ram: &GuestRam) -> Result<Self, VmError> {
        // SAFETY: a null config selects the defaults.
        hv("hv_vm_create", unsafe { ffi::hv_vm_create(null_mut()) })?;
        let mut stage2 = Self { mapped: 0, flush_page: GuestRam::new(PAGE_SIZE)? };
        stage2.flush_page.write(0, FLUSH_CODE.map(u32::to_le_bytes).as_flattened());
        // SAFETY: a page aligned page that `stage2` owns.
        hv("hv_vm_map", unsafe {
            let page = stage2.flush_page.as_ptr();
            ffi::hv_vm_map(page, FLUSH_IPA, PAGE_SIZE, ffi::HV_MEMORY_EXEC)
        })?;
        // SAFETY: `ram` is page aligned and, by `Vm`'s field order, outlives us.
        hv("hv_vm_map", unsafe {
            ffi::hv_vm_map(ram.as_ptr(), RAM_BASE, ram.len(), READ_WRITE_EXEC)
        })?;
        stage2.mapped = ram.len();
        Ok(stage2)
    }
}

impl Drop for Stage2 {
    fn drop(&mut self) {
        // SAFETY: undoes `new`; the vCPU is gone already.
        unsafe {
            if self.mapped > 0 {
                let ret = ffi::hv_vm_unmap(RAM_BASE, self.mapped);
                debug_assert_eq!(ret, ffi::HV_SUCCESS, "hv_vm_unmap");
            }
            let ret = ffi::hv_vm_unmap(FLUSH_IPA, PAGE_SIZE);
            debug_assert_eq!(ret, ffi::HV_SUCCESS, "hv_vm_unmap");
            let ret = ffi::hv_vm_destroy();
            debug_assert_eq!(ret, ffi::HV_SUCCESS, "hv_vm_destroy");
        }
    }
}

/// A vCPU bound to the thread that created it. The raw pointer makes this type,
/// and so `Vm`, `!Send`, which is what upholds the framework's thread rules.
pub(crate) struct Vcpu {
    pub(crate) id: ffi::HvVcpu,
    exit: *const HvVcpuExit,
}

/// Calls the framework for a vCPU. For use inside `impl Vcpu` only.
macro_rules! vcpu_call {
    ($name:ident($($arg:expr),*)) => {
        // SAFETY: `Vcpu` is `!Send` and destroys the vCPU only when dropped, so it
        // is live and on its owning thread. Pointers are to locals of the right type.
        hv(stringify!($name), unsafe { ffi::$name($($arg),*) })
    };
}

impl Vcpu {
    fn new() -> Result<Self, VmError> {
        let (mut id, mut exit) = (0, null_mut());
        vcpu_call!(hv_vcpu_create(&mut id, &mut exit, null_mut()))?;
        Ok(Self { id, exit })
    }

    fn run(&self) -> Result<HvVcpuExit, VmError> {
        vcpu_call!(hv_vcpu_run(self.id))?;
        // SAFETY: the framework keeps this valid while the vCPU exists, and has
        // finished writing to it.
        Ok(unsafe { self.exit.read() })
    }

    /// Drops the guest's cached stage-1 translations. Without this, a guest that
    /// enables its MMU can read through a mapping left by the previous run.
    ///
    /// The guest does it, because the framework has no call for it. Clobbers
    /// `PC`, `CPSR` and `SCTLR_EL1`.
    pub(crate) fn flush_guest_tlb(&self) -> Result<(), VmError> {
        let mmu_off = self.sys_reg(ffi::HV_SYS_REG_SCTLR_EL1)? & !1;
        self.set_sys_reg(ffi::HV_SYS_REG_SCTLR_EL1, mmu_off)?;
        self.set_reg(ffi::HV_REG_CPSR, CPSR_EL1H_MASKED)?;
        self.set_reg(ffi::HV_REG_PC, FLUSH_IPA)?;
        let done = FLUSH_IPA + FLUSH_CODE.len() as u64 * 4;
        // A late watchdog can end the first attempt.
        for _ in 0..3 {
            self.run()?;
            if self.reg(ffi::HV_REG_PC)? == done {
                return Ok(());
            }
        }
        let (exit, pc) = (self.run()?, self.reg(ffi::HV_REG_PC)?);
        Err(VmError::UnexpectedExit { reason: exit.reason, esr: exit.exception.syndrome, pc })
    }

    pub(crate) fn reg(&self, reg: u32) -> Result<u64, VmError> {
        let mut value = 0;
        vcpu_call!(hv_vcpu_get_reg(self.id, reg, &mut value))?;
        Ok(value)
    }

    pub(crate) fn set_reg(&self, reg: u32, value: u64) -> Result<(), VmError> {
        vcpu_call!(hv_vcpu_set_reg(self.id, reg, value))
    }

    pub(crate) fn sys_reg(&self, reg: u16) -> Result<u64, VmError> {
        let mut value = 0;
        vcpu_call!(hv_vcpu_get_sys_reg(self.id, reg, &mut value))?;
        Ok(value)
    }

    pub(crate) fn set_sys_reg(&self, reg: u16, value: u64) -> Result<(), VmError> {
        vcpu_call!(hv_vcpu_set_sys_reg(self.id, reg, value))
    }

    pub(crate) fn simd_reg(&self, reg: u32) -> Result<Q, VmError> {
        let mut value = Q([0; 16]);
        vcpu_call!(hv_vcpu_get_simd_fp_reg(self.id, reg, &mut value))?;
        Ok(value)
    }

    pub(crate) fn set_simd_reg(&self, reg: u32, value: Q) -> Result<(), VmError> {
        vcpu_call!(set_simd_fp_reg(self.id, reg, value))
    }

    /// Number of breakpoints and watchpoints this CPU implements.
    fn debug_register_pairs(&self) -> Result<[u16; 2], VmError> {
        let dfr0 = self.sys_reg(ffi::HV_SYS_REG_ID_AA64DFR0_EL1)?;
        Ok([12, 20].map(|shift| (dfr0 >> shift & 0xf) as u16 + 1))
    }

    /// Reads a register named by an instruction; `XZR` reads as zero.
    fn transfer_in(&self, reg: TransferReg) -> Result<u64, VmError> {
        match reg {
            TransferReg::Gpr(n) => self.reg(n.into()),
            TransferReg::Zero => Ok(0),
        }
    }

    /// Writes a register named by an instruction; writes to `XZR` vanish.
    fn transfer_out(&self, reg: TransferReg, value: u64) -> Result<(), VmError> {
        match reg {
            TransferReg::Gpr(n) => self.set_reg(n.into(), value),
            TransferReg::Zero => Ok(()),
        }
    }

    fn skip_instruction(&self) -> Result<(), VmError> {
        self.set_reg(ffi::HV_REG_PC, self.reg(ffi::HV_REG_PC)? + 4)
    }
}

impl Drop for Vcpu {
    fn drop(&mut self) {
        // SAFETY: live until here, and `Vcpu` cannot have left its thread.
        let ret = unsafe { ffi::hv_vcpu_destroy(self.id) };
        debug_assert_eq!(ret, ffi::HV_SUCCESS, "hv_vcpu_destroy");
    }
}

/// A single-vCPU guest. Only one exists per process at a time, and it stays on
/// the thread that created it.
pub struct Vm {
    // Fields drop in declaration order, and the teardown order matters:
    // watchdog, vCPU, stage-2 mapping and VM, host memory, process slot.
    watchdog: Watchdog,
    pub(crate) vcpu: Vcpu,
    #[allow(dead_code)]
    stage2: Stage2,
    pub(crate) ram: GuestRam,
    pub(crate) snapshot: Option<Snapshot>,
    pub(crate) dirty: DirtyPages,
    /// Breakpoints and watchpoints implemented, in that order.
    debug_pairs: [u16; 2],
    /// Which [`OPTIONAL_SYS_REGS`](crate::snapshot::OPTIONAL_SYS_REGS) this chip
    /// and macOS support, hence snapshot and restore. Empty on, e.g., M1.
    pub(crate) optional_sys: Vec<u16>,
    /// Whether the guest wrote a debug register since the last snapshot or
    /// restore. Most never do, and restoring them all is not free.
    pub(crate) debug_dirty: bool,
    pub(crate) coverage: Coverage,
    /// The restore step to leave out. Always `None` without the `sabotage` feature.
    pub(crate) skipped: Option<RestoreStep>,
    pub(crate) telemetry: TelemetrySnapshot,
    serial: Vec<u8>,
    serial_cap: usize,
    serial_dropped: u64,
    #[allow(dead_code)]
    slot: ProcessSlot,
}

impl Vm {
    /// Creates a VM with zeroed RAM, ready to run at [`RAM_BASE`]. Blocks while
    /// another thread owns a VM.
    pub fn new(config: VmConfig) -> Result<Self, VmError> {
        let ram_size = config.ram_size;
        if ram_size == 0 || !ram_size.is_multiple_of(PAGE_SIZE) {
            return Err(VmError::InvalidConfig("ram_size must be a non-zero multiple of 16 KiB"));
        }
        if ram_size > MAX_RAM {
            return Err(VmError::InvalidConfig("ram_size exceeds the 36-bit guest address space"));
        }
        let slot = ProcessSlot::acquire()?;
        let ram = GuestRam::new(ram_size)?;
        let stage2 = Stage2::new(&ram)?;
        let vcpu = Vcpu::new()?;
        let watchdog = Watchdog::spawn(vcpu.id).map_err(VmError::Host)?;

        vcpu.set_reg(ffi::HV_REG_PC, RAM_BASE)?;
        vcpu.set_reg(ffi::HV_REG_CPSR, CPSR_EL1H_MASKED)?;
        let stack = RAM_BASE + ram_size as u64 - STACK_HEADROOM;
        vcpu.set_sys_reg(ffi::HV_SYS_REG_SP_EL1, stack)?;
        // Vectors in the unmapped guard region: an exception the guest does not
        // handle faults on the vector fetch and so reaches us. `ESR_EL1 = 0`
        // means that no exception has been taken yet.
        vcpu.set_sys_reg(ffi::HV_SYS_REG_VBAR_EL1, 0)?;
        vcpu.set_sys_reg(ffi::HV_SYS_REG_ESR_EL1, 0)?;
        // Trapped so that we know when they need restoring, and so that the ones
        // the framework cannot restore stay out of reach.
        // SAFETY: live vCPU on its owning thread.
        hv("hv_vcpu_set_trap_debug_reg_accesses", unsafe {
            ffi::hv_vcpu_set_trap_debug_reg_accesses(vcpu.id, true)
        })?;
        // No timer is emulated, and wall-clock exits would not be repeatable.
        // SAFETY: live vCPU on its owning thread.
        hv("hv_vcpu_set_vtimer_mask", unsafe {
            ffi::hv_vcpu_set_vtimer_mask(vcpu.id, true)
        })?;
        // `DBGBCRn_EL1` reads as 0 until something writes it, and as 0x1e0 from
        // then on. Without this a guest could tell whether an earlier run used
        // a debug register, because the restore writes them all.
        for reg in crate::snapshot::DEBUG_REGS {
            vcpu.set_sys_reg(reg, vcpu.sys_reg(reg)?)?;
        }
        // Some registers a guest can carry state through exist only on newer
        // chips or macOS. Snapshot and restore the ones this machine has; a
        // failing read means the register is absent here.
        let optional_sys = crate::snapshot::OPTIONAL_SYS_REGS
            .iter()
            .copied()
            .filter(|&reg| vcpu.sys_reg(reg).is_ok())
            .collect();

        Ok(Self {
            watchdog,
            debug_pairs: vcpu.debug_register_pairs()?,
            optional_sys,
            debug_dirty: false,
            coverage: Coverage::default(),
            skipped: None,
            vcpu,
            stage2,
            dirty: DirtyPages::new(ram_size / PAGE_SIZE),
            ram,
            snapshot: None,
            telemetry: TelemetrySnapshot::default(),
            serial: Vec::new(),
            serial_cap: config.serial_buffer_cap,
            serial_dropped: 0,
            slot,
        })
    }

    /// Copies `bytes` to `offset` bytes past [`RAM_BASE`].
    pub fn load_binary(&mut self, offset: usize, bytes: &[u8]) -> Result<(), VmError> {
        self.write_guest_mem(RAM_BASE.saturating_add(offset as u64), bytes)
    }

    /// Writes guest RAM. After a snapshot, the pages touched count as dirty.
    pub fn write_guest_mem(&mut self, ipa: u64, bytes: &[u8]) -> Result<(), VmError> {
        let offset = self.ram_range(ipa, bytes.len())?;
        self.note_host_write(offset, bytes.len());
        self.ram.write(offset, bytes);
        Ok(())
    }

    pub fn read_guest_mem(&self, ipa: u64, buf: &mut [u8]) -> Result<(), VmError> {
        let offset = self.ram_range(ipa, buf.len())?;
        buf.copy_from_slice(&self.ram.bytes()[offset..offset + buf.len()]);
        Ok(())
    }

    /// Translates a guest range to an offset into RAM.
    pub(crate) fn ram_range(&self, ipa: u64, len: usize) -> Result<usize, VmError> {
        ipa.checked_sub(RAM_BASE)
            .map(|offset| offset as usize)
            .filter(|offset| offset.checked_add(len).is_some_and(|end| end <= self.ram.len()))
            .ok_or(VmError::OutOfBounds { ipa, len })
    }

    pub fn set_pc(&mut self, pc: u64) -> Result<(), VmError> {
        self.vcpu.set_reg(ffi::HV_REG_PC, pc)
    }

    /// The first address after guest RAM.
    pub fn ram_end(&self) -> u64 {
        RAM_BASE + self.ram.len() as u64
    }

    /// Where the guest stopped: the faulting instruction, or the one after an
    /// `HVC`. For an unhandled guest exception this is the vector that could not
    /// be fetched; [`ExitReason::IllegalInstruction`] has the cause.
    pub fn pc(&self) -> Result<u64, VmError> {
        self.vcpu.reg(ffi::HV_REG_PC)
    }

    pub fn set_reg(&mut self, reg: u8, val: u64) -> Result<(), VmError> {
        self.vcpu.set_reg(gpr(reg)?, val)
    }

    pub fn get_reg(&self, reg: u8) -> Result<u64, VmError> {
        self.vcpu.reg(gpr(reg)?)
    }

    /// Serial bytes since the last clear or restore, up to the configured cap.
    pub fn serial_output(&self) -> &[u8] {
        &self.serial
    }

    /// How many bytes did not fit in [`serial_output`](Self::serial_output).
    pub fn serial_dropped(&self) -> u64 {
        self.serial_dropped
    }

    pub fn clear_serial_output(&mut self) {
        self.serial.clear();
        self.serial_dropped = 0;
    }

    /// Counters since the VM was created.
    pub fn telemetry(&self) -> TelemetrySnapshot {
        self.telemetry.clone()
    }

    /// Runs the guest until it stops for a reason the caller must see. The
    /// guest can be resumed afterwards by calling `run` again.
    pub fn run(&mut self, limits: RunLimits) -> Result<ExitReason, VmError> {
        self.watchdog.arm(limits.timeout);
        let result = self.run_until_stop(limits.max_exits);
        self.watchdog.disarm();
        result
    }

    fn run_until_stop(&mut self, max_exits: u64) -> Result<ExitReason, VmError> {
        let mut exits = 0;
        while exits < max_exits {
            let exit = self.vcpu.run()?;
            if exit.reason == ffi::HV_EXIT_REASON_CANCELED {
                if self.watchdog.fired() {
                    self.telemetry.total_exits += 1;
                    self.telemetry.other_exits += 1;
                    return Ok(ExitReason::Timeout);
                }
                // The framework remembers a cancel that arrives while the vCPU
                // is stopped. This one was aimed at an earlier run that ended
                // by itself just as its watchdog fired, so it means nothing.
                continue;
            }
            exits += 1;
            self.telemetry.total_exits += 1;
            let stop = match exit.reason {
                ffi::HV_EXIT_REASON_EXCEPTION => self.handle_exception(&exit)?,
                ffi::HV_EXIT_REASON_VTIMER_ACTIVATED => {
                    self.telemetry.other_exits += 1;
                    None
                }
                reason => return Err(self.unexpected(reason, exit.exception.syndrome)),
            };
            if let Some(reason) = stop {
                return Ok(reason);
            }
        }
        Ok(ExitReason::ExitLimitExceeded)
    }

    /// Returns `None` if the guest should simply continue.
    fn handle_exception(&mut self, exit: &HvVcpuExit) -> Result<Option<ExitReason>, VmError> {
        let esr = exit.exception.syndrome;
        let ipa = exit.exception.physical_address;
        match esr::decode(esr) {
            Syndrome::Hvc(imm) => {
                // PC already points past the HVC.
                self.telemetry.hvc_exits += 1;
                Ok(Some(match imm {
                    1 => ExitReason::Halted { code: self.vcpu.reg(0)? },
                    2 => ExitReason::SnapshotRequested,
                    3 => ExitReason::GuestPanic { code: self.vcpu.reg(0)? },
                    imm => ExitReason::UnknownHypercall(imm),
                }))
            }
            Syndrome::DataAbort(abort) => self.handle_data_abort(abort, ipa),
            Syndrome::InstructionAbort(_) => {
                self.telemetry.other_exits += 1;
                Ok(Some(match self.unhandled_guest_exception()? {
                    Some(illegal) => illegal,
                    None => ExitReason::UnmappedMemoryFault { ipa, is_write: false },
                }))
            }
            Syndrome::WaitFor => {
                // No interrupt can ever arrive, so waiting is a no-op and the
                // run limits bound a guest that waits in a loop.
                self.telemetry.other_exits += 1;
                self.vcpu.skip_instruction()?;
                Ok(None)
            }
            Syndrome::SystemRegister(access) if self.is_debug_register(access.sys_reg) => {
                self.telemetry.other_exits += 1;
                if access.is_read {
                    let value = self.vcpu.sys_reg(access.sys_reg)?;
                    self.vcpu.transfer_out(access.reg, value)?;
                } else {
                    let value = self.vcpu.transfer_in(access.reg)?;
                    self.debug_dirty = true;
                    self.vcpu.set_sys_reg(access.sys_reg, value)?;
                }
                self.vcpu.skip_instruction()?;
                Ok(None)
            }
            Syndrome::Undefined | Syndrome::Smc(_) | Syndrome::SystemRegister(_) => {
                self.telemetry.other_exits += 1;
                let pc = self.vcpu.reg(ffi::HV_REG_PC)?;
                Ok(Some(ExitReason::IllegalInstruction { esr, pc }))
            }
            Syndrome::Other { ec: 0x30..=0x35 | 0x3c } => {
                self.telemetry.other_exits += 1;
                self.on_debug_exception(esr)
            }
            Syndrome::Other { .. } => {
                self.telemetry.other_exits += 1;
                Err(self.unexpected(exit.reason, esr))
            }
        }
    }

    /// Whether a trapped register is one we access on the guest's behalf.
    fn is_debug_register(&self, sys_reg: u16) -> bool {
        let [breakpoints, watchpoints] = self.debug_pairs;
        let n = sys_reg.wrapping_sub(ffi::HV_SYS_REG_DBGBVR0_EL1) / 8;
        match sys_reg {
            ffi::HV_SYS_REG_MDCCINT_EL1 | ffi::HV_SYS_REG_MDSCR_EL1 => true,
            0x8000..=0x807f => match sys_reg & 7 {
                4 | 5 => n < breakpoints,
                6 | 7 => n < watchpoints,
                _ => false,
            },
            _ => false,
        }
    }

    fn handle_data_abort(
        &mut self,
        abort: DataAbort,
        ipa: u64,
    ) -> Result<Option<ExitReason>, VmError> {
        if let Ok(offset) = self.ram_range(ipa, 1) {
            // RAM is always readable, so a permission fault is a write, whatever
            // WnR says about a fault on a stage-1 table walk. The kernel fills
            // stage 2 lazily: the first store to a protected page that the guest
            // has not touched yet reports a translation fault instead.
            let write_protected = match abort.status {
                FaultStatus::Permission => true,
                FaultStatus::Translation => abort.is_write || abort.on_table_walk,
                _ => false,
            };
            if write_protected {
                // PC stays put, so the access is retried.
                self.on_write_protect_fault(offset)?;
                return Ok(None);
            }
        } else if ipa == UART_IPA {
            if let Some(transfer) = abort.transfer {
                self.uart_access(abort.is_write, transfer.reg)?;
                self.vcpu.skip_instruction()?;
                return Ok(None);
            }
        }
        self.telemetry.other_exits += 1;
        Ok(Some(ExitReason::UnmappedMemoryFault { ipa, is_write: abort.is_write }))
    }

    fn uart_access(&mut self, is_write: bool, reg: TransferReg) -> Result<(), VmError> {
        if !is_write {
            self.telemetry.other_exits += 1;
            return self.vcpu.transfer_out(reg, 0);
        }
        let value = self.vcpu.transfer_in(reg)?;
        self.telemetry.mmio_uart_writes += 1;
        if self.serial.len() < self.serial_cap {
            self.serial.push(value as u8);
        } else {
            self.serial_dropped += 1;
        }
        Ok(())
    }

    /// Hypervisor.framework delivers UNDEFINED instructions and other EL1
    /// synchronous exceptions to the guest's own vectors, not to us. When those
    /// are unmapped we see an instruction abort on the vector instead, with the
    /// original cause in `ESR_EL1`/`ELR_EL1`.
    fn unhandled_guest_exception(&self) -> Result<Option<ExitReason>, VmError> {
        let pc = self.vcpu.reg(ffi::HV_REG_PC)?;
        let vbar = self.vcpu.sys_reg(ffi::HV_SYS_REG_VBAR_EL1)?;
        let esr = self.vcpu.sys_reg(ffi::HV_SYS_REG_ESR_EL1)?;
        // Synchronous vectors: SP_EL0, SP_ELx, lower EL AArch64, lower EL AArch32.
        let at_vector = matches!(pc.wrapping_sub(vbar), 0 | 0x200 | 0x400 | 0x600);
        if !at_vector || esr == 0 {
            return Ok(None);
        }
        let pc = self.vcpu.sys_reg(ffi::HV_SYS_REG_ELR_EL1)?;
        Ok(Some(ExitReason::IllegalInstruction { esr, pc }))
    }

    fn unexpected(&self, reason: u32, esr: u64) -> VmError {
        let pc = self.vcpu.reg(ffi::HV_REG_PC).unwrap_or(0);
        VmError::UnexpectedExit { reason, esr, pc }
    }
}

fn gpr(reg: u8) -> Result<u32, VmError> {
    match reg {
        0..=30 => Ok(reg.into()),
        _ => Err(VmError::InvalidRegister(reg)),
    }
}
