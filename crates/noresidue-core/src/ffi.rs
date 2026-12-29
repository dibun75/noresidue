//! Minimal FFI for Hypervisor.framework (arm64).
//!
//! Checked against the macOS 27.3 SDK headers `hv_vm.h`, `hv_vcpu.h`,
//! `hv_vcpu_types.h` and `arm64/hv/hv_kern_types.h`.

use std::arch::aarch64::uint8x16_t;
use std::ffi::c_void;

/// `mach_error_t`, a C `int`.
pub type HvReturn = i32;
pub type HvVcpu = u64;

pub const HV_SUCCESS: HvReturn = 0;

pub const HV_MEMORY_READ: u64 = 1 << 0;
pub const HV_MEMORY_WRITE: u64 = 1 << 1;
pub const HV_MEMORY_EXEC: u64 = 1 << 2;

// hv_exit_reason_t (uint32_t). Kept as constants, not a Rust enum, so that an
// unexpected value from the kernel cannot be undefined behaviour.
pub const HV_EXIT_REASON_CANCELED: u32 = 0;
pub const HV_EXIT_REASON_EXCEPTION: u32 = 1;
pub const HV_EXIT_REASON_VTIMER_ACTIVATED: u32 = 2;

// hv_reg_t (uint32_t): X0..X30 are 0..=30.
pub const HV_REG_PC: u32 = 31;
// 32 and 33 are FPCR and FPSR.
pub const HV_REG_CPSR: u32 = 34;

// hv_sys_reg_t (uint16_t)
/// `DBGB{V,C}R<n>_EL1` and `DBGW{V,C}R<n>_EL1` are at `+ {0,1,2,3} + 8 * n`, for
/// n < 16.
pub const HV_SYS_REG_DBGBVR0_EL1: u16 = 0x8004;
pub const HV_SYS_REG_MDCCINT_EL1: u16 = 0x8010;
pub const HV_SYS_REG_MDSCR_EL1: u16 = 0x8012;
pub const HV_SYS_REG_ID_AA64DFR0_EL1: u16 = 0xc028;
pub const HV_SYS_REG_SCTLR_EL1: u16 = 0xc080;
/// Only `EnTSO`, bit 1. macOS 15.
pub const HV_SYS_REG_ACTLR_EL1: u16 = 0xc081;
pub const HV_SYS_REG_CPACR_EL1: u16 = 0xc082;
pub const HV_SYS_REG_TTBR0_EL1: u16 = 0xc100;
pub const HV_SYS_REG_TTBR1_EL1: u16 = 0xc101;
pub const HV_SYS_REG_TCR_EL1: u16 = 0xc102;
/// AP{IA,IB,DA,DB,GA}KEY{LO,HI}_EL1.
pub const HV_SYS_REG_PAC_KEYS: [u16; 10] = [
    0xc108, 0xc109, 0xc10a, 0xc10b, 0xc110, 0xc111, 0xc112, 0xc113, 0xc118, 0xc119,
];
pub const HV_SYS_REG_SPSR_EL1: u16 = 0xc200;
pub const HV_SYS_REG_ELR_EL1: u16 = 0xc201;
pub const HV_SYS_REG_SP_EL0: u16 = 0xc208;
pub const HV_SYS_REG_AFSR0_EL1: u16 = 0xc288;
pub const HV_SYS_REG_AFSR1_EL1: u16 = 0xc289;
pub const HV_SYS_REG_ESR_EL1: u16 = 0xc290;
pub const HV_SYS_REG_FAR_EL1: u16 = 0xc300;
pub const HV_SYS_REG_PAR_EL1: u16 = 0xc3a0;
pub const HV_SYS_REG_MAIR_EL1: u16 = 0xc510;
pub const HV_SYS_REG_AMAIR_EL1: u16 = 0xc518;
pub const HV_SYS_REG_VBAR_EL1: u16 = 0xc600;
pub const HV_SYS_REG_CONTEXTIDR_EL1: u16 = 0xc681;
pub const HV_SYS_REG_TPIDR_EL1: u16 = 0xc684;
pub const HV_SYS_REG_CNTKCTL_EL1: u16 = 0xc708;
pub const HV_SYS_REG_CSSELR_EL1: u16 = 0xd000;
/// SME streaming-mode priority. macOS 15.2; absent on chips without SME (M1).
pub const HV_SYS_REG_SMPRI_EL1: u16 = 0xc094;
pub const HV_SYS_REG_TPIDR_EL0: u16 = 0xde82;
pub const HV_SYS_REG_TPIDRRO_EL0: u16 = 0xde83;
pub const HV_SYS_REG_CNTV_CTL_EL0: u16 = 0xdf19;
pub const HV_SYS_REG_CNTV_CVAL_EL0: u16 = 0xdf1a;
pub const HV_SYS_REG_SP_EL1: u16 = 0xe208;

/// `hv_vcpu_exit_exception_t`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvVcpuExitException {
    pub syndrome: u64,
    pub virtual_address: u64,
    pub physical_address: u64,
}

/// `hv_vcpu_exit_t`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvVcpuExit {
    pub reason: u32,
    pub exception: HvVcpuExitException,
}

/// `hv_simd_fp_uchar16_t` storage.
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Q(pub [u8; 16]);

#[link(name = "Hypervisor", kind = "framework")]
extern "C" {
    pub fn hv_vm_create(config: *mut c_void) -> HvReturn;
    pub fn hv_vm_destroy() -> HvReturn;
    pub fn hv_vm_map(addr: *mut c_void, ipa: u64, size: usize, flags: u64) -> HvReturn;
    pub fn hv_vm_unmap(ipa: u64, size: usize) -> HvReturn;
    pub fn hv_vm_protect(ipa: u64, size: usize, flags: u64) -> HvReturn;
    pub fn hv_vcpu_create(
        vcpu: *mut HvVcpu,
        exit: *mut *mut HvVcpuExit,
        config: *mut c_void,
    ) -> HvReturn;
    pub fn hv_vcpu_destroy(vcpu: HvVcpu) -> HvReturn;
    pub fn hv_vcpu_run(vcpu: HvVcpu) -> HvReturn;
    pub fn hv_vcpus_exit(vcpus: *mut HvVcpu, vcpu_count: u32) -> HvReturn;
    pub fn hv_vcpu_get_reg(vcpu: HvVcpu, reg: u32, value: *mut u64) -> HvReturn;
    pub fn hv_vcpu_set_reg(vcpu: HvVcpu, reg: u32, value: u64) -> HvReturn;
    pub fn hv_vcpu_get_sys_reg(vcpu: HvVcpu, reg: u16, value: *mut u64) -> HvReturn;
    pub fn hv_vcpu_set_sys_reg(vcpu: HvVcpu, reg: u16, value: u64) -> HvReturn;
    pub fn hv_vcpu_get_simd_fp_reg(vcpu: HvVcpu, reg: u32, value: *mut Q) -> HvReturn;
    /// Takes a third argument in `q0`; call it through [`set_simd_fp_reg`].
    fn hv_vcpu_set_simd_fp_reg();
    pub fn hv_vcpu_set_trap_debug_reg_accesses(vcpu: HvVcpu, value: bool) -> HvReturn;
    pub fn hv_vcpu_set_trap_debug_exceptions(vcpu: HvVcpu, value: bool) -> HvReturn;
    pub fn hv_vcpu_set_vtimer_mask(vcpu: HvVcpu, masked: bool) -> HvReturn;
}

/// Calls `hv_vcpu_set_simd_fp_reg`. Stable Rust cannot declare a foreign
/// function that takes a SIMD vector by value, so the call is made by hand.
///
/// # Safety
/// `vcpu` must be a live vCPU owned by the calling thread.
pub unsafe fn set_simd_fp_reg(vcpu: HvVcpu, reg: u32, value: Q) -> HvReturn {
    let vector: uint8x16_t = std::mem::transmute(value);
    let ret: u64;
    std::arch::asm!(
        "bl {f}",
        f = sym hv_vcpu_set_simd_fp_reg,
        inout("x0") vcpu => ret,
        in("w1") reg,
        in("v0") vector,
        clobber_abi("C"),
    );
    // An `int` return leaves the upper half of x0 unspecified.
    ret as HvReturn
}

// libSystem: <sys/mman.h>, <libkern/OSCacheControl.h>
pub const PROT_READ: i32 = 0x01;
pub const PROT_WRITE: i32 = 0x02;
pub const MAP_PRIVATE: i32 = 0x0002;
pub const MAP_ANON: i32 = 0x1000;

extern "C" {
    pub fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, len: usize) -> i32;
    pub fn sys_icache_invalidate(start: *mut c_void, len: usize);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn exit_struct_matches_c_layout() {
        assert_eq!(size_of::<HvVcpuExit>(), 32);
        assert_eq!(offset_of!(HvVcpuExit, reason), 0);
        assert_eq!(offset_of!(HvVcpuExit, exception), 8);
        assert_eq!(offset_of!(HvVcpuExitException, syndrome), 0);
        assert_eq!(offset_of!(HvVcpuExitException, virtual_address), 8);
        assert_eq!(offset_of!(HvVcpuExitException, physical_address), 16);
    }
}
