//! `noresidue-core`: a snapshot-and-reset microVMM for Apple Silicon.
//!
//! The contract (memory map, hypercall ABI, reset protocol) is in `SPEC.md`.

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("noresidue-core only supports Apple Silicon Macs");

pub mod esr;
mod coverage;
mod ffi;
mod ram;
mod snapshot;
mod vm;
mod watchdog;

#[cfg(feature = "sabotage")]
pub use snapshot::RestoreStep;
pub use vm::{
    ExitReason, RunLimits, TelemetrySnapshot, Vm, VmConfig, VmError, INPUT_IPA, PAGE_SIZE,
    RAM_BASE, UART_IPA,
};
