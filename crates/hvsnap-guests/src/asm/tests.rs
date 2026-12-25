//! Expected words come from `clang -c -target arm64-apple-macos` and `otool -t`.

use super::*;

fn words(a: Asm) -> Vec<u32> {
    a.finish().chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

type Case = (&'static str, fn(&mut Asm), u32);

const CASES: &[Case] = &[
    ("movz x0, #0", |a| a.movz(0, 0, 0), 0xd280_0000),
    ("movz x5, #0xffff, lsl #48", |a| a.movz(5, 0xffff, 48), 0xd2ff_ffe5),
    ("movz x30, #0x1234, lsl #16", |a| a.movz(30, 0x1234, 16), 0xd2a2_469e),
    ("movk x1, #0xabcd, lsl #32", |a| a.movk(1, 0xabcd, 32), 0xf2d5_79a1),
    ("movn x2, #7", |a| a.movn(2, 7, 0), 0x9280_00e2),
    ("mov x3, x4", |a| a.mov(3, 4), 0xaa04_03e3),
    ("mov x3, xzr", |a| a.mov(3, XZR), 0xaa1f_03e3),
    ("add x1, x2, #4095", |a| a.add_imm(1, 2, 4095), 0x913f_fc41),
    ("add x1, x1, #4, lsl #12", |a| a.add_imm(1, 1, 0x4000), 0x9140_1021),
    ("mov x9, sp", |a| a.add_imm(9, SP, 0), 0x9100_03e9),
    ("sub sp, sp, #16", |a| a.sub_imm(SP, SP, 16), 0xd100_43ff),
    ("subs x2, x2, #1", |a| a.subs_imm(2, 2, 1), 0xf100_0442),
    ("cmp x7, #8", |a| a.cmp_imm(7, 8), 0xf100_20ff),
    ("add x1, x2, x3", |a| a.add(1, 2, 3), 0x8b03_0041),
    ("add x1, x2, x3, lsl #14", |a| a.add_lsl(1, 2, 3, 14), 0x8b03_3841),
    ("sub x4, x5, x6", |a| a.sub(4, 5, 6), 0xcb06_00a4),
    ("cmp x4, x5", |a| a.cmp(4, 5), 0xeb05_009f),
    ("and x1, x2, x3", |a| a.and(1, 2, 3), 0x8a03_0041),
    ("orr x1, x2, x3", |a| a.orr(1, 2, 3), 0xaa03_0041),
    ("eor x1, x2, x3", |a| a.eor(1, 2, 3), 0xca03_0041),
    ("lsl x1, x2, #14", |a| a.lsl(1, 2, 14), 0xd372_c441),
    ("lsl x1, x2, #0", |a| a.lsl(1, 2, 0), 0xd340_fc41),
    ("lsl x1, x2, #63", |a| a.lsl(1, 2, 63), 0xd341_0041),
    ("lsr x3, x4, #8", |a| a.lsr(3, 4, 8), 0xd348_fc83),
    ("sxtb x5, w6", |a| a.sxtb(5, 6), 0x9340_1cc5),
    ("strb w0, [x1]", |a| a.str(Size::B, 0, 1, 0), 0x3900_0020),
    ("strh w2, [x3, #8190]", |a| a.str(Size::H, 2, 3, 8190), 0x793f_fc62),
    ("str wzr, [x1, #4]", |a| a.str(Size::W, XZR, 1, 4), 0xb900_043f),
    ("str xzr, [sp, #32760]", |a| a.str(Size::X, XZR, SP, 32760), 0xf93f_ffff),
    ("ldrb w5, [x6, #4095]", |a| a.ldr(Size::B, 5, 6, 4095), 0x397f_fcc5),
    ("ldrh w5, [x6, #2]", |a| a.ldr(Size::H, 5, 6, 2), 0x7940_04c5),
    ("ldr wzr, [x1]", |a| a.ldr(Size::W, XZR, 1, 0), 0xb940_003f),
    ("ldr x7, [x8, #8]", |a| a.ldr(Size::X, 7, 8, 8), 0xf940_0507),
    ("strb w1, [x2, x3]", |a| a.str_reg(Size::B, 1, 2, 3), 0x3823_6841),
    ("str x1, [x2, x3]", |a| a.str_reg(Size::X, 1, 2, 3), 0xf823_6841),
    ("ldrb w4, [x5, x6]", |a| a.ldr_reg(Size::B, 4, 5, 6), 0x3866_68a4),
    ("ldr x4, [x5, x6]", |a| a.ldr_reg(Size::X, 4, 5, 6), 0xf866_68a4),
    ("str x19, [sp, #-16]!", |a| a.str_pre(Size::X, 19, SP, -16), 0xf81f_0ff3),
    ("strb w2, [x3], #255", |a| a.str_post(Size::B, 2, 3, 255), 0x380f_f462),
    ("ldrb w2, [x3], #1", |a| a.ldr_post(Size::B, 2, 3, 1), 0x3840_1462),
    ("ldr x2, [x3], #-256", |a| a.ldr_post(Size::X, 2, 3, -256), 0xf850_0462),
    ("stp x1, x2, [x3]", |a| a.stp(1, 2, 3, 0), 0xa900_0861),
    ("stp x1, x2, [x3, #-512]", |a| a.stp(1, 2, 3, -512), 0xa920_0861),
    ("ldp x4, x5, [sp, #504]", |a| a.ldp(4, 5, SP, 504), 0xa95f_97e4),
    ("stp x29, x30, [sp, #-16]!", |a| a.stp_pre(29, 30, SP, -16), 0xa9bf_7bfd),
    ("ldxr x1, [x2]", |a| a.ldxr(1, 2), 0xc85f_7c41),
    ("stxr w3, x4, [x5]", |a| a.stxr(3, 4, 5), 0xc803_7ca4),
    ("ldadd x1, x2, [x3]", |a| a.ldadd(1, 2, 3), 0xf821_0062),
    ("swp x1, x2, [x3]", |a| a.swp(1, 2, 3), 0xf821_8062),
    ("cas x1, x2, [x3]", |a| a.cas(1, 2, 3), 0xc8a1_7c62),
    ("br x9", |a| a.br(9), 0xd61f_0120),
    ("blr x9", |a| a.blr(9), 0xd63f_0120),
    ("ret", |a| a.ret(), 0xd65f_03c0),
    ("hvc #0", |a| a.hvc(0), 0xd400_0002),
    ("hvc #0xffff", |a| a.hvc(0xffff), 0xd41f_ffe2),
    ("smc #1", |a| a.smc(1), 0xd400_0023),
    ("brk #7", |a| a.brk(7), 0xd420_00e0),
    ("udf #0", |a| a.udf(0), 0x0000_0000),
    ("nop", |a| a.nop(), 0xd503_201f),
    ("wfi", |a| a.wfi(), 0xd503_207f),
    ("isb", |a| a.isb(), 0xd503_3fdf),
    ("dsb ish", |a| a.dsb_ish(), 0xd503_3b9f),
    ("tlbi vmalle1", |a| a.tlbi_vmalle1(), 0xd508_871f),
    ("dc cvau, x9", |a| a.dc_cvau(9), 0xd50b_7b29),
    ("dc civac, x9", |a| a.dc_civac(9), 0xd50b_7e29),
    ("dc zva, x3", |a| a.dc_zva(3), 0xd50b_7423),
    ("ic ivau, x9", |a| a.ic_ivau(9), 0xd50b_7529),
    ("movi v7.16b, #0", |a| a.movi_16b(7, 0), 0x4f00_e407),
    ("movi v31.16b, #0xa5", |a| a.movi_16b(31, 0xa5), 0x4f05_e4bf),
    ("mov x3, v7.d[1]", |a| a.umov_high(3, 7), 0x4e18_3ce3),
    ("mrs x0, sctlr_el1", |a| a.mrs(0, SysReg::SCTLR_EL1), 0xd538_1000),
    ("msr sctlr_el1, x0", |a| a.msr(SysReg::SCTLR_EL1, 0), 0xd518_1000),
    ("mrs x1, cpacr_el1", |a| a.mrs(1, SysReg::CPACR_EL1), 0xd538_1041),
    ("msr cpacr_el1, x1", |a| a.msr(SysReg::CPACR_EL1, 1), 0xd518_1041),
    ("mrs x2, ttbr0_el1", |a| a.mrs(2, SysReg::TTBR0_EL1), 0xd538_2002),
    ("msr ttbr0_el1, x2", |a| a.msr(SysReg::TTBR0_EL1, 2), 0xd518_2002),
    ("mrs x3, tcr_el1", |a| a.mrs(3, SysReg::TCR_EL1), 0xd538_2043),
    ("msr tcr_el1, x3", |a| a.msr(SysReg::TCR_EL1, 3), 0xd518_2043),
    ("mrs x4, sp_el0", |a| a.mrs(4, SysReg::SP_EL0), 0xd538_4104),
    ("msr sp_el0, x4", |a| a.msr(SysReg::SP_EL0, 4), 0xd518_4104),
    ("mrs x5, esr_el1", |a| a.mrs(5, SysReg::ESR_EL1), 0xd538_5205),
    ("msr esr_el1, x5", |a| a.msr(SysReg::ESR_EL1, 5), 0xd518_5205),
    ("mrs x6, far_el1", |a| a.mrs(6, SysReg::FAR_EL1), 0xd538_6006),
    ("msr far_el1, x6", |a| a.msr(SysReg::FAR_EL1, 6), 0xd518_6006),
    ("mrs x7, mair_el1", |a| a.mrs(7, SysReg::MAIR_EL1), 0xd538_a207),
    ("msr mair_el1, x7", |a| a.msr(SysReg::MAIR_EL1, 7), 0xd518_a207),
    ("mrs x8, vbar_el1", |a| a.mrs(8, SysReg::VBAR_EL1), 0xd538_c008),
    ("msr vbar_el1, x8", |a| a.msr(SysReg::VBAR_EL1, 8), 0xd518_c008),
    ("mrs x9, contextidr_el1", |a| a.mrs(9, SysReg::CONTEXTIDR_EL1), 0xd538_d029),
    ("msr contextidr_el1, x9", |a| a.msr(SysReg::CONTEXTIDR_EL1, 9), 0xd518_d029),
    ("mrs x10, tpidr_el1", |a| a.mrs(10, SysReg::TPIDR_EL1), 0xd538_d08a),
    ("msr tpidr_el1, x10", |a| a.msr(SysReg::TPIDR_EL1, 10), 0xd518_d08a),
    ("mrs x11, nzcv", |a| a.mrs(11, SysReg::NZCV), 0xd53b_420b),
    ("msr nzcv, x11", |a| a.msr(SysReg::NZCV, 11), 0xd51b_420b),
    ("mrs x12, fpcr", |a| a.mrs(12, SysReg::FPCR), 0xd53b_440c),
    ("msr fpcr, x12", |a| a.msr(SysReg::FPCR, 12), 0xd51b_440c),
    ("mrs x13, fpsr", |a| a.mrs(13, SysReg::FPSR), 0xd53b_442d),
    ("msr fpsr, x13", |a| a.msr(SysReg::FPSR, 13), 0xd51b_442d),
    ("mrs x14, tpidr_el0", |a| a.mrs(14, SysReg::TPIDR_EL0), 0xd53b_d04e),
    ("msr tpidr_el0, x14", |a| a.msr(SysReg::TPIDR_EL0, 14), 0xd51b_d04e),
    ("mrs x15, tpidrro_el0", |a| a.mrs(15, SysReg::TPIDRRO_EL0), 0xd53b_d06f),
    ("msr tpidrro_el0, x15", |a| a.msr(SysReg::TPIDRRO_EL0, 15), 0xd51b_d06f),
];

#[test]
fn every_instruction_matches_the_system_assembler() {
    for &(text, encode, expected) in CASES {
        let mut a = Asm::new();
        encode(&mut a);
        assert_eq!(words(a), [expected], "{text}");
    }
}

#[test]
fn labels_resolve_forwards_and_backwards() {
    let mut a = Asm::new();
    let top = a.here();
    let (fwd, odd) = (a.label(), a.label());
    a.nop();
    a.b(top);
    a.b(fwd);
    a.bl(top);
    a.b_cond(Cond::Eq, top);
    a.b_cond(Cond::Ne, fwd);
    a.b_cond(Cond::Hs, top);
    a.b_cond(Cond::Lo, top);
    a.b_cond(Cond::Mi, top);
    a.b_cond(Cond::Pl, top);
    a.b_cond(Cond::Hi, top);
    a.b_cond(Cond::Ls, top);
    a.b_cond(Cond::Ge, top);
    a.b_cond(Cond::Lt, top);
    a.b_cond(Cond::Gt, top);
    a.b_cond(Cond::Le, fwd);
    a.cbz(3, top);
    a.cbnz(30, fwd);
    a.adr(9, top);
    a.adr(10, fwd);
    a.adr(11, odd);
    a.bind(fwd);
    a.nop();
    a.bind(odd);
    a.ret();
    let expected = [
        0xd503_201f,
        0x17ff_ffff,
        0x1400_0013,
        0x97ff_fffd,
        0x54ff_ff80,
        0x5400_0201,
        0x54ff_ff42,
        0x54ff_ff23,
        0x54ff_ff04,
        0x54ff_fee5,
        0x54ff_fec8,
        0x54ff_fea9,
        0x54ff_fe8a,
        0x54ff_fe6b,
        0x54ff_fe4c,
        0x5400_00cd,
        0xb4ff_fe03,
        0xb500_009e,
        0x10ff_fdc9,
        0x1000_004a,
        0x1000_004b,
        0xd503_201f,
        0xd65f_03c0,
    ];
    assert_eq!(words(a), expected);
}

#[test]
fn mov_imm_uses_only_the_halves_it_needs() {
    for (value, len) in [(0, 1), (0xffff, 1), (0x4020_0000, 2), (u64::MAX, 4), (1 << 48, 2)] {
        let mut a = Asm::new();
        a.mov_imm(1, value);
        assert_eq!(words(a).len(), len, "{value:#x}");
    }
}

#[test]
fn signed_fields_accept_exactly_their_range() {
    assert_eq!(signed_field(-1, 26, "b"), 0x03ff_ffff);
    assert_eq!(signed_field((1 << 25) - 1, 26, "b"), 0x01ff_ffff);
    assert_eq!(signed_field(-(1 << 25), 26, "b"), 0x0200_0000);
}

// Unconditional branches reach 128 MiB, too far to build in a test.
#[test]
#[should_panic(expected = "does not fit")]
fn branch_too_far_forward() {
    signed_field(1 << 25, 26, "b");
}

#[test]
#[should_panic(expected = "does not fit")]
fn branch_too_far_backward() {
    signed_field(-(1 << 25) - 1, 26, "b");
}

macro_rules! rejects {
    ($($name:ident: $message:literal, |$a:ident| $body:expr;)*) => { $(
        #[test]
        #[should_panic(expected = $message)]
        fn $name() {
            let mut $a = Asm::new();
            $body;
            $a.finish();
        }
    )* };
}

rejects! {
    conditional_branch_out_of_range: "does not fit", |a| {
        let far = a.label();
        a.cbz(0, far);
        (0..1 << 18).for_each(|_| a.nop());
        a.bind(far)
    };
    adr_out_of_range: "does not fit", |a| {
        let top = a.here();
        (0..(1 << 18) + 1).for_each(|_| a.nop());
        a.adr(0, top)
    };
    unbound_label: "never bound", |a| { let l = a.label(); a.b(l) };
    label_bound_twice: "bound twice", |a| { let l = a.here(); a.bind(l) };
    bad_register: "out of range", |a| a.mov(32, 0);
    add_immediate_too_wide: "not encodable", |a| a.add_imm(0, 0, 4097);
    add_immediate_too_big: "does not fit", |a| a.add_imm(0, 0, 0x100_0000);
    offset_too_big: "does not fit", |a| a.str(Size::X, 0, 1, 32768);
    offset_unaligned: "not a multiple", |a| a.ldr(Size::W, 0, 1, 2);
    post_index_too_big: "does not fit", |a| a.str_post(Size::B, 0, 1, 256);
    pair_offset_too_small: "does not fit", |a| a.stp(0, 1, 2, -520);
    shift_too_big: "lsl amount", |a| a.lsl(0, 1, 64);
    register_shift_too_big: "does not fit", |a| a.add_lsl(0, 1, 2, 64);
    move_shift_odd: "move-wide shift", |a| a.movz(0, 1, 8);
}
