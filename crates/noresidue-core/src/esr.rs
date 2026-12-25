//! `ESR_ELx` syndrome decoding (Arm ARM, D24.2.40).

/// The register an MMIO load or store transfers.
///
/// `SRT = 31` names `XZR`/`WZR` here, never a general-purpose register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferReg {
    Gpr(u8),
    Zero,
}

/// Class of a fault status code (`DFSC` / `IFSC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultStatus {
    AddressSize,
    Translation,
    AccessFlag,
    Permission,
    Other(u8),
}

impl FaultStatus {
    fn from_fsc(fsc: u8) -> Self {
        match fsc >> 2 {
            0b0000 => Self::AddressSize,
            0b0001 => Self::Translation,
            0b0010 => Self::AccessFlag,
            0b0011 => Self::Permission,
            _ => Self::Other(fsc),
        }
    }
}

/// Load/store details. Hardware supplies them only when `ISV = 1`, which
/// excludes pairs, writeback addressing, SIMD and cache maintenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transfer {
    pub reg: TransferReg,
    pub size_bytes: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataAbort {
    pub status: FaultStatus,
    /// `WnR`. Also set for cache maintenance instructions.
    pub is_write: bool,
    /// The fault hit a stage-1 table walk, not the access itself.
    pub on_table_walk: bool,
    pub transfer: Option<Transfer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysRegAccess {
    /// `op0:op1:CRn:CRm:op2`, which is also how `hv_sys_reg_t` numbers registers.
    pub sys_reg: u16,
    pub is_read: bool,
    pub reg: TransferReg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syndrome {
    /// `EC = 0x00`: unknown reason, which is how UNDEFINED instructions report.
    Undefined,
    /// `EC = 0x01`: trapped WFI/WFE.
    WaitFor,
    /// `EC = 0x16`
    Hvc(u16),
    /// `EC = 0x17`
    Smc(u16),
    /// `EC = 0x18`: trapped MSR, MRS or system instruction.
    SystemRegister(SysRegAccess),
    /// `EC = 0x20`
    InstructionAbort(FaultStatus),
    /// `EC = 0x24`
    DataAbort(DataAbort),
    Other {
        ec: u8,
    },
}

/// Exception class, `ESR_ELx[31:26]`.
pub const fn exception_class(esr: u64) -> u8 {
    ((esr >> 26) & 0x3f) as u8
}

const fn transfer_reg(number: u64) -> TransferReg {
    match (number & 0x1f) as u8 {
        31 => TransferReg::Zero,
        n => TransferReg::Gpr(n),
    }
}

const fn bit(esr: u64, n: u32) -> bool {
    (esr >> n) & 1 == 1
}

pub fn decode(esr: u64) -> Syndrome {
    let fsc = (esr & 0x3f) as u8;
    match exception_class(esr) {
        0x00 => Syndrome::Undefined,
        0x01 => Syndrome::WaitFor,
        0x16 => Syndrome::Hvc(esr as u16),
        0x17 => Syndrome::Smc(esr as u16),
        0x18 => {
            let field = |low: u32, width: u32| (esr >> low) as u16 & ((1 << width) - 1);
            let (op0, op1, crn, crm, op2) =
                (field(20, 2), field(14, 3), field(10, 4), field(1, 4), field(17, 3));
            Syndrome::SystemRegister(SysRegAccess {
                sys_reg: op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2,
                is_read: bit(esr, 0),
                reg: transfer_reg(esr >> 5),
            })
        }
        0x20 => Syndrome::InstructionAbort(FaultStatus::from_fsc(fsc)),
        0x24 => Syndrome::DataAbort(DataAbort {
            status: FaultStatus::from_fsc(fsc),
            is_write: bit(esr, 6),
            on_table_walk: bit(esr, 7),
            transfer: bit(esr, 24).then(|| Transfer {
                reg: transfer_reg(esr >> 16),
                size_bytes: 1 << ((esr >> 22) & 0b11),
            }),
        }),
        ec => Syndrome::Other { ec },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn dabt(iss: u64) -> u64 {
        (0x24 << 26) | (1 << 25) | iss
    }
    const ISV: u64 = 1 << 24;
    const WNR: u64 = 1 << 6;

    fn data_abort(esr: u64) -> DataAbort {
        match decode(esr) {
            Syndrome::DataAbort(d) => d,
            other => panic!("expected a data abort, got {other:?}"),
        }
    }

    #[test]
    fn hvc_and_smc_immediates() {
        assert_eq!(decode(0x5a00_0001), Syndrome::Hvc(1));
        assert_eq!(decode(0x5a00_ffff), Syndrome::Hvc(0xffff));
        assert_eq!(decode((0x17 << 26) | 0x42), Syndrome::Smc(0x42));
    }

    #[test]
    fn mmio_byte_store_names_its_register() {
        let d = data_abort(dabt(ISV | (5 << 16) | WNR | 0x06));
        assert!(d.is_write);
        assert_eq!(d.status, FaultStatus::Translation);
        assert_eq!(
            d.transfer,
            Some(Transfer { reg: TransferReg::Gpr(5), size_bytes: 1 })
        );
    }

    #[test]
    fn srt_31_is_the_zero_register() {
        for wnr in [0, WNR] {
            let d = data_abort(dabt(ISV | (0b10 << 22) | (31 << 16) | wnr | 0x07));
            assert_eq!(
                d.transfer,
                Some(Transfer { reg: TransferReg::Zero, size_bytes: 4 })
            );
        }
    }

    #[test]
    fn every_gpr_and_size_decodes() {
        for srt in 0..31u64 {
            for sas in 0..4u64 {
                let d = data_abort(dabt(ISV | (sas << 22) | (srt << 16) | 0x07));
                assert_eq!(
                    d.transfer,
                    Some(Transfer { reg: TransferReg::Gpr(srt as u8), size_bytes: 1 << sas })
                );
                assert!(!d.is_write);
            }
        }
    }

    #[test]
    fn srt_is_ignored_without_isv() {
        assert_eq!(data_abort(dabt((7 << 16) | WNR | 0x07)).transfer, None);
    }

    #[test]
    fn fault_status_at_every_level() {
        for level in 0..4 {
            assert_eq!(data_abort(dabt(level)).status, FaultStatus::AddressSize);
            assert_eq!(data_abort(dabt(0x04 | level)).status, FaultStatus::Translation);
            assert_eq!(data_abort(dabt(0x08 | level)).status, FaultStatus::AccessFlag);
            assert_eq!(data_abort(dabt(0x0c | level)).status, FaultStatus::Permission);
        }
        assert_eq!(data_abort(dabt(0x21)).status, FaultStatus::Other(0x21));
    }

    #[test]
    fn stage2_write_permission_fault() {
        let d = data_abort(dabt(ISV | (0b11 << 22) | (2 << 16) | WNR | 0x0f));
        assert!(d.is_write && !d.on_table_walk);
        assert_eq!(d.status, FaultStatus::Permission);
        assert!(data_abort(dabt((1 << 7) | 0x0f)).on_table_walk);
    }

    #[test]
    fn remaining_classes() {
        assert_eq!(decode(0x0200_0000), Syndrome::Undefined);
        assert_eq!(decode(0x01 << 26), Syndrome::WaitFor);
        assert_eq!(
            decode((0x20 << 26) | 0x06),
            Syndrome::InstructionAbort(FaultStatus::Translation)
        );
        assert_eq!(decode(0x3c << 26), Syndrome::Other { ec: 0x3c });
    }

    #[test]
    fn system_register_accesses_name_the_register() {
        // The first three were captured from hardware; the last is built by hand.
        for (esr, sys_reg, is_read, reg) in [
            (0x6228_0020, 0x8004, false, TransferReg::Gpr(1)), // msr dbgbvr0_el1, x1
            (0x6220_0024, 0x8010, false, TransferReg::Gpr(1)), // msr mdccint_el1, x1
            (0x6232_f845, 0xdf11, true, TransferReg::Gpr(2)),  // mrs x2, cntp_ctl_el0
            (0x6228_03ea, 0x802c, false, TransferReg::Zero),   // msr dbgbvr5_el1, xzr
        ] {
            let access = SysRegAccess { sys_reg, is_read, reg };
            assert_eq!(decode(esr), Syndrome::SystemRegister(access), "{esr:#x}");
        }
    }

    #[test]
    fn bits_above_32_do_not_disturb_the_class() {
        assert_eq!(decode((0x1f << 32) | 0x5a00_0002), Syndrome::Hvc(2));
    }
}
