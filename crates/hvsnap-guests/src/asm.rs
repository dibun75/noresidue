//! A small AArch64 encoder: only the instructions the guests and their tests use.
//!
//! Registers are numbers `0..=31`. What 31 means depends on the instruction, as
//! in the architecture: the stack pointer as a load/store base and in add/sub
//! immediate, the zero register everywhere else.
//!
//! Every operand that does not fit its field panics. A silently truncated
//! immediate or branch would produce a guest that does something else.

/// The zero register.
pub const XZR: u8 = 31;
/// The stack pointer, where the instruction can address it.
pub const SP: u8 = 31;

/// Access width of a load or store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    B = 0,
    H = 1,
    W = 2,
    X = 3,
}

impl Size {
    pub const fn bytes(self) -> u32 {
        1 << self as u32
    }
}

/// Condition of `B.cond`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    /// Unsigned higher or same.
    Hs = 2,
    /// Unsigned lower.
    Lo = 3,
    Mi = 4,
    Pl = 5,
    /// Unsigned higher.
    Hi = 8,
    /// Unsigned lower or same.
    Ls = 9,
    /// Signed greater or equal.
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

/// A system register, as the `op0, op1, CRn, CRm, op2` fields of `MRS`/`MSR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysReg(u32);

impl SysReg {
    pub const fn new(op0: u32, op1: u32, crn: u32, crm: u32, op2: u32) -> Self {
        assert!(op0 >= 2 && op0 <= 3 && op1 < 8 && crn < 16 && crm < 16 && op2 < 8);
        Self(((op0 - 2) << 19) | (op1 << 16) | (crn << 12) | (crm << 8) | (op2 << 5))
    }

    pub const SCTLR_EL1: Self = Self::new(3, 0, 1, 0, 0);
    pub const CPACR_EL1: Self = Self::new(3, 0, 1, 0, 2);
    pub const TTBR0_EL1: Self = Self::new(3, 0, 2, 0, 0);
    pub const TCR_EL1: Self = Self::new(3, 0, 2, 0, 2);
    pub const SP_EL0: Self = Self::new(3, 0, 4, 1, 0);
    pub const ESR_EL1: Self = Self::new(3, 0, 5, 2, 0);
    pub const FAR_EL1: Self = Self::new(3, 0, 6, 0, 0);
    pub const MAIR_EL1: Self = Self::new(3, 0, 10, 2, 0);
    pub const VBAR_EL1: Self = Self::new(3, 0, 12, 0, 0);
    pub const CONTEXTIDR_EL1: Self = Self::new(3, 0, 13, 0, 1);
    pub const TPIDR_EL1: Self = Self::new(3, 0, 13, 0, 4);
    pub const NZCV: Self = Self::new(3, 3, 4, 2, 0);
    pub const FPCR: Self = Self::new(3, 3, 4, 4, 0);
    pub const FPSR: Self = Self::new(3, 3, 4, 4, 1);
    pub const TPIDR_EL0: Self = Self::new(3, 3, 13, 0, 2);
    pub const TPIDRRO_EL0: Self = Self::new(3, 3, 13, 0, 3);
}

/// A position in the code, bound at most once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label(usize);

#[derive(Clone, Copy)]
enum Fixup {
    /// `B`, `BL`: 26-bit word offset.
    Imm26,
    /// `B.cond`, `CBZ`, `CBNZ`: 19-bit word offset.
    Imm19,
    /// `ADR`: 21-bit byte offset.
    Adr,
}

/// Two's complement encoding of `value` in `bits` bits.
fn signed_field(value: i64, bits: u32, what: &str) -> u32 {
    let limit = 1i64 << (bits - 1);
    assert!(
        (-limit..limit).contains(&value),
        "{what}: {value} does not fit a signed {bits}-bit field"
    );
    (value as u32) & ((1u32 << bits) - 1)
}

fn unsigned_field(value: u64, bits: u32, what: &str) -> u32 {
    assert!(value < 1 << bits, "{what}: {value} does not fit an unsigned {bits}-bit field");
    value as u32
}

fn reg(r: u8) -> u32 {
    assert!(r <= 31, "register number {r} is out of range");
    r.into()
}

/// A byte offset that the instruction stores divided by `scale`.
fn scaled(offset: i64, scale: u32, what: &str) -> i64 {
    assert!(offset % i64::from(scale) == 0, "{what}: offset {offset} is not a multiple of {scale}");
    offset / i64::from(scale)
}

#[derive(Default)]
pub struct Asm {
    words: Vec<u32>,
    labels: Vec<Option<usize>>,
    fixups: Vec<(usize, Label, Fixup)>,
}

impl Asm {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() - 1)
    }

    /// Places `label` at the next instruction.
    pub fn bind(&mut self, label: Label) {
        let slot = &mut self.labels[label.0];
        assert!(slot.is_none(), "label {} bound twice", label.0);
        *slot = Some(self.words.len());
    }

    /// A new label bound here.
    pub fn here(&mut self) -> Label {
        let label = self.label();
        self.bind(label);
        label
    }

    /// Byte offset of the next instruction.
    pub fn offset(&self) -> usize {
        self.words.len() * 4
    }

    pub fn emit(&mut self, word: u32) {
        self.words.push(word);
    }

    /// Resolves all branches and returns the little-endian machine code.
    pub fn finish(mut self) -> Vec<u8> {
        for &(at, label, kind) in &self.fixups {
            let target = self.labels[label.0]
                .unwrap_or_else(|| panic!("label {} was never bound", label.0));
            let delta = target as i64 - at as i64;
            self.words[at] |= match kind {
                Fixup::Imm26 => signed_field(delta, 26, "branch"),
                Fixup::Imm19 => signed_field(delta, 19, "conditional branch") << 5,
                Fixup::Adr => {
                    let imm = signed_field(delta * 4, 21, "adr");
                    ((imm & 3) << 29) | ((imm >> 2) << 5)
                }
            };
        }
        self.words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn branch(&mut self, word: u32, label: Label, kind: Fixup) {
        self.fixups.push((self.words.len(), label, kind));
        self.emit(word);
    }

    // Moves and arithmetic, all 64-bit.

    fn mov_wide(&mut self, base: u32, rd: u8, imm: u16, shift: u32) {
        assert!(shift < 64 && shift.is_multiple_of(16), "move-wide shift {shift}");
        self.emit(base | ((shift / 16) << 21) | (u32::from(imm) << 5) | reg(rd));
    }

    pub fn movz(&mut self, rd: u8, imm: u16, shift: u32) {
        self.mov_wide(0xd280_0000, rd, imm, shift);
    }

    pub fn movk(&mut self, rd: u8, imm: u16, shift: u32) {
        self.mov_wide(0xf280_0000, rd, imm, shift);
    }

    pub fn movn(&mut self, rd: u8, imm: u16, shift: u32) {
        self.mov_wide(0x9280_0000, rd, imm, shift);
    }

    /// Loads any constant with `MOVZ` and as many `MOVK` as it needs.
    pub fn mov_imm(&mut self, rd: u8, value: u64) {
        self.movz(rd, value as u16, 0);
        for shift in [16, 32, 48] {
            let part = (value >> shift) as u16;
            if part != 0 {
                self.movk(rd, part, shift);
            }
        }
    }

    /// `MOV Xd, Xm`. Register 31 is `XZR`; use [`Asm::add_imm`] to read `SP`.
    pub fn mov(&mut self, rd: u8, rm: u8) {
        self.orr(rd, XZR, rm);
    }

    fn add_sub_imm(&mut self, base: u32, rd: u8, rn: u8, imm: u32) {
        let (imm12, shift) = if imm < 4096 {
            (imm, 0)
        } else {
            assert!(imm & 0xfff == 0, "add/sub immediate {imm:#x} is not encodable");
            (imm >> 12, 1)
        };
        let imm12 = unsigned_field(imm12.into(), 12, "add/sub immediate");
        self.emit(base | (shift << 22) | (imm12 << 10) | (reg(rn) << 5) | reg(rd));
    }

    pub fn add_imm(&mut self, rd: u8, rn: u8, imm: u32) {
        self.add_sub_imm(0x9100_0000, rd, rn, imm);
    }

    pub fn sub_imm(&mut self, rd: u8, rn: u8, imm: u32) {
        self.add_sub_imm(0xd100_0000, rd, rn, imm);
    }

    pub fn subs_imm(&mut self, rd: u8, rn: u8, imm: u32) {
        self.add_sub_imm(0xf100_0000, rd, rn, imm);
    }

    pub fn cmp_imm(&mut self, rn: u8, imm: u32) {
        self.subs_imm(XZR, rn, imm);
    }

    /// The shifted-register form with `LSL #amount` on `rm`.
    fn shifted(&mut self, base: u32, rd: u8, rn: u8, rm: u8, amount: u32) {
        let amount = unsigned_field(amount.into(), 6, "shift amount");
        self.emit(base | (reg(rm) << 16) | (amount << 10) | (reg(rn) << 5) | reg(rd));
    }

    pub fn add(&mut self, rd: u8, rn: u8, rm: u8) {
        self.shifted(0x8b00_0000, rd, rn, rm, 0);
    }

    pub fn add_lsl(&mut self, rd: u8, rn: u8, rm: u8, amount: u32) {
        self.shifted(0x8b00_0000, rd, rn, rm, amount);
    }

    pub fn sub(&mut self, rd: u8, rn: u8, rm: u8) {
        self.shifted(0xcb00_0000, rd, rn, rm, 0);
    }

    pub fn cmp(&mut self, rn: u8, rm: u8) {
        self.shifted(0xeb00_0000, XZR, rn, rm, 0);
    }

    pub fn and(&mut self, rd: u8, rn: u8, rm: u8) {
        self.shifted(0x8a00_0000, rd, rn, rm, 0);
    }

    pub fn orr(&mut self, rd: u8, rn: u8, rm: u8) {
        self.shifted(0xaa00_0000, rd, rn, rm, 0);
    }

    pub fn eor(&mut self, rd: u8, rn: u8, rm: u8) {
        self.shifted(0xca00_0000, rd, rn, rm, 0);
    }

    fn bitfield(&mut self, base: u32, rd: u8, rn: u8, immr: u32, imms: u32) {
        self.emit(base | (immr << 16) | (imms << 10) | (reg(rn) << 5) | reg(rd));
    }

    pub fn lsl(&mut self, rd: u8, rn: u8, amount: u32) {
        assert!(amount < 64, "lsl amount {amount}");
        self.bitfield(0xd340_0000, rd, rn, (64 - amount) % 64, 63 - amount);
    }

    pub fn lsr(&mut self, rd: u8, rn: u8, amount: u32) {
        assert!(amount < 64, "lsr amount {amount}");
        self.bitfield(0xd340_0000, rd, rn, amount, 63);
    }

    /// `SXTB Xd, Wn`.
    pub fn sxtb(&mut self, rd: u8, rn: u8) {
        self.bitfield(0x9340_0000, rd, rn, 0, 7);
    }

    // Loads and stores. Loads zero-extend.

    fn scaled_offset(&mut self, opc: u32, size: Size, rt: u8, rn: u8, offset: u32) {
        let imm = scaled(offset.into(), size.bytes(), "load/store");
        let imm = unsigned_field(imm as u64, 12, "load/store offset");
        self.emit(
            ((size as u32) << 30) | 0x3900_0000 | (opc << 22) | (imm << 10) | (reg(rn) << 5) | reg(rt),
        );
    }

    /// `STR{B,H} Rt, [Xn|SP, #offset]`.
    pub fn str(&mut self, size: Size, rt: u8, rn: u8, offset: u32) {
        self.scaled_offset(0, size, rt, rn, offset);
    }

    pub fn ldr(&mut self, size: Size, rt: u8, rn: u8, offset: u32) {
        self.scaled_offset(1, size, rt, rn, offset);
    }

    fn register_offset(&mut self, opc: u32, size: Size, rt: u8, rn: u8, rm: u8) {
        self.emit(
            ((size as u32) << 30)
                | 0x3820_6800
                | (opc << 22)
                | (reg(rm) << 16)
                | (reg(rn) << 5)
                | reg(rt),
        );
    }

    /// `STR Rt, [Xn, Xm]`, without scaling `Xm`.
    pub fn str_reg(&mut self, size: Size, rt: u8, rn: u8, rm: u8) {
        self.register_offset(0, size, rt, rn, rm);
    }

    pub fn ldr_reg(&mut self, size: Size, rt: u8, rn: u8, rm: u8) {
        self.register_offset(1, size, rt, rn, rm);
    }

    fn writeback(&mut self, opc: u32, mode: u32, size: Size, rt: u8, rn: u8, offset: i32) {
        let imm = signed_field(offset.into(), 9, "pre/post-index offset");
        self.emit(
            ((size as u32) << 30)
                | 0x3800_0000
                | (opc << 22)
                | (imm << 12)
                | (mode << 10)
                | (reg(rn) << 5)
                | reg(rt),
        );
    }

    /// `STR Rt, [Xn|SP, #offset]!`
    pub fn str_pre(&mut self, size: Size, rt: u8, rn: u8, offset: i32) {
        self.writeback(0, 0b11, size, rt, rn, offset);
    }

    /// `STR Rt, [Xn|SP], #offset`
    pub fn str_post(&mut self, size: Size, rt: u8, rn: u8, offset: i32) {
        self.writeback(0, 0b01, size, rt, rn, offset);
    }

    /// `LDR Rt, [Xn|SP], #offset`
    pub fn ldr_post(&mut self, size: Size, rt: u8, rn: u8, offset: i32) {
        self.writeback(1, 0b01, size, rt, rn, offset);
    }

    fn pair(&mut self, base: u32, rt: u8, rt2: u8, rn: u8, offset: i32) {
        let imm = signed_field(scaled(offset.into(), 8, "pair"), 7, "pair offset");
        self.emit(base | (imm << 15) | (reg(rt2) << 10) | (reg(rn) << 5) | reg(rt));
    }

    /// `STP Xt, Xt2, [Xn|SP, #offset]`
    pub fn stp(&mut self, rt: u8, rt2: u8, rn: u8, offset: i32) {
        self.pair(0xa900_0000, rt, rt2, rn, offset);
    }

    pub fn ldp(&mut self, rt: u8, rt2: u8, rn: u8, offset: i32) {
        self.pair(0xa940_0000, rt, rt2, rn, offset);
    }

    /// `STP Xt, Xt2, [Xn|SP, #offset]!`
    pub fn stp_pre(&mut self, rt: u8, rt2: u8, rn: u8, offset: i32) {
        self.pair(0xa980_0000, rt, rt2, rn, offset);
    }

    // Exclusives and atomics, 64-bit.

    fn atomic(&mut self, base: u32, rs: u8, rt: u8, rn: u8) {
        self.emit(base | (reg(rs) << 16) | (reg(rn) << 5) | reg(rt));
    }

    pub fn ldxr(&mut self, rt: u8, rn: u8) {
        self.atomic(0xc85f_7c00, 0, rt, rn);
    }

    /// `STXR Ws, Xt, [Xn]`. `Ws` receives 0 on success.
    pub fn stxr(&mut self, rs: u8, rt: u8, rn: u8) {
        self.atomic(0xc800_7c00, rs, rt, rn);
    }

    pub fn ldadd(&mut self, rs: u8, rt: u8, rn: u8) {
        self.atomic(0xf820_0000, rs, rt, rn);
    }

    pub fn swp(&mut self, rs: u8, rt: u8, rn: u8) {
        self.atomic(0xf820_8000, rs, rt, rn);
    }

    /// `CAS Xs, Xt, [Xn]`: compares with `Xs`, stores `Xt`.
    pub fn cas(&mut self, rs: u8, rt: u8, rn: u8) {
        self.atomic(0xc8a0_7c00, rs, rt, rn);
    }

    // Branches.

    pub fn b(&mut self, label: Label) {
        self.branch(0x1400_0000, label, Fixup::Imm26);
    }

    pub fn bl(&mut self, label: Label) {
        self.branch(0x9400_0000, label, Fixup::Imm26);
    }

    pub fn b_cond(&mut self, cond: Cond, label: Label) {
        self.branch(0x5400_0000 | cond as u32, label, Fixup::Imm19);
    }

    pub fn cbz(&mut self, rt: u8, label: Label) {
        self.branch(0xb400_0000 | reg(rt), label, Fixup::Imm19);
    }

    pub fn cbnz(&mut self, rt: u8, label: Label) {
        self.branch(0xb500_0000 | reg(rt), label, Fixup::Imm19);
    }

    pub fn adr(&mut self, rd: u8, label: Label) {
        self.branch(0x1000_0000 | reg(rd), label, Fixup::Adr);
    }

    pub fn br(&mut self, rn: u8) {
        self.emit(0xd61f_0000 | (reg(rn) << 5));
    }

    pub fn blr(&mut self, rn: u8) {
        self.emit(0xd63f_0000 | (reg(rn) << 5));
    }

    pub fn ret(&mut self) {
        self.emit(0xd65f_03c0);
    }

    // Exceptions, barriers, system instructions.

    pub fn hvc(&mut self, imm: u16) {
        self.emit(0xd400_0002 | (u32::from(imm) << 5));
    }

    pub fn smc(&mut self, imm: u16) {
        self.emit(0xd400_0003 | (u32::from(imm) << 5));
    }

    pub fn brk(&mut self, imm: u16) {
        self.emit(0xd420_0000 | (u32::from(imm) << 5));
    }

    pub fn udf(&mut self, imm: u16) {
        self.emit(imm.into());
    }

    pub fn nop(&mut self) {
        self.emit(0xd503_201f);
    }

    pub fn wfi(&mut self) {
        self.emit(0xd503_207f);
    }

    pub fn isb(&mut self) {
        self.emit(0xd503_3fdf);
    }

    pub fn dsb_ish(&mut self) {
        self.emit(0xd503_3b9f);
    }

    pub fn tlbi_vmalle1(&mut self) {
        self.emit(0xd508_871f);
    }

    pub fn dc_cvau(&mut self, rt: u8) {
        self.emit(0xd50b_7b20 | reg(rt));
    }

    pub fn dc_civac(&mut self, rt: u8) {
        self.emit(0xd50b_7e20 | reg(rt));
    }

    pub fn dc_zva(&mut self, rt: u8) {
        self.emit(0xd50b_7420 | reg(rt));
    }

    pub fn ic_ivau(&mut self, rt: u8) {
        self.emit(0xd50b_7520 | reg(rt));
    }

    pub fn mrs(&mut self, rt: u8, sys: SysReg) {
        self.emit(0xd530_0000 | sys.0 | reg(rt));
    }

    pub fn msr(&mut self, sys: SysReg, rt: u8) {
        self.emit(0xd510_0000 | sys.0 | reg(rt));
    }

    // SIMD, only to prove that vector registers do not leak between runs.

    /// `MOVI Vd.16B, #imm`
    pub fn movi_16b(&mut self, vd: u8, imm: u8) {
        let imm = u32::from(imm);
        self.emit(0x4f00_e400 | ((imm >> 5) << 16) | ((imm & 0x1f) << 5) | reg(vd));
    }

    /// `UMOV Xd, Vn.D[1]`
    pub fn umov_high(&mut self, rd: u8, vn: u8) {
        self.emit(0x4e18_3c00 | (reg(vn) << 5) | reg(rd));
    }
}

#[cfg(test)]
mod tests;
