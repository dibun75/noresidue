# noresidue audit

- Chip: Apple M1
- macOS: 27.3
- noresidue: 0.1.0
- Registers compared: 135 system registers, of which a guest can change 64, plus X0-X30, PC, SP and Q0-Q31
- Also compared: all of RAM, the instruction cache and the TLB
- Trials: 10000 random programs, seed 1

**No residue.** After every reset the guest saw what it sees in a new VM.

## Self-test

Each line is an audit of a reset with one step left out on purpose.

| step left out | result | shortest program that shows it |
|---|---|---|
| LastDirtyPage | caught in trial 1 | `halt` |
| HostWriteTracking | caught in trial 1 | `halt` |
| InstructionCache | caught in trial 13 | `patch and call a function to return 0xf29e` |
| WriteProtection | caught in trial 3 | `halt` |
| TranslationFlush | caught in trial 11 | `read through another mapping of an address` |
| DebugRegisters | caught in trial 1 | `msr DBGWCR2_EL1, 0x110ab99f` |
| X0 | caught in trial 2 | `halt` |
| X1 | caught in trial 1 | `halt` |
| X2 | caught in trial 1 | `halt` |
| X3 | caught in trial 2 | `halt` |
| X4 | caught in trial 2 | `halt` |
| X5 | caught in trial 2 | `patch and call a function to return 0xc9bc` |
| X6 | caught in trial 7 | `mov x6, 0x528f9e0312cacff9` |
| X7 | caught in trial 22 | `mov x7, 0xc36c5f3a9fa8ae35` |
| X8 | caught in trial 37 | `mov x8, 0x52e8ca171a012edd` |
| X9 | caught in trial 2 | `halt` |
| X10 | caught in trial 4 | `mov x10, 0x9b679c859acd7aaf` |
| X11 | caught in trial 5 | `mov x11, 0xb0eb094e6f1dcf73` |
| X12 | caught in trial 26 | `mov x12, 0x4555f016f1759bdd` |
| X13 | caught in trial 67 | `mov x13, 0xc78044715a231a11` |
| X14 | caught in trial 30 | `mov x14, 0xfac08fed3e4b0669` |
| X15 | caught in trial 114 | `mov x15, 0xc0676f1f06630c85` |
| X16 | caught in trial 61 | `mov x16, 0xec773dc32621f415` |
| X17 | caught in trial 20 | `mov x17, 0xf7621bf43fbc8965` |
| X18 | caught in trial 31 | `mov x18, 0xc6027306612a8c43` |
| X19 | caught in trial 60 | `mov x19, 0xd0f4ae660045ef1d` |
| X20 | caught in trial 33 | `mov x20, 0x5fed3c355379d12f` |
| X21 | caught in trial 26 | `mov x21, 0x447b3b47ee9e6f7f` |
| X22 | caught in trial 87 | `mov x22, 0x4fef20fecb20a4ad` |
| X23 | caught in trial 77 | `mov x23, 0xe8dd69e792267ab7` |
| X24 | caught in trial 85 | `mov x24, 0x4b6685065daa8497` |
| X25 | caught in trial 174 | `mov x25, 0x39de718aed189bed` |
| X26 | caught in trial 45 | `mov x26, 0x5e050c57e9a975b5` |
| X27 | caught in trial 8 | `mov x27, 0x5a6821d3d440b5a7` |
| X28 | caught in trial 198 | `mov x28, 0xf7bdce55c75e78c5` |
| X29 | caught in trial 54 | `mov x29, 0xd497298ab4005401` |
| X30 | caught in trial 2 | `halt` |
| PC | caught in trial 1 | `halt` |
| FPCR | caught in trial 18 | `msr FPCR, 0x2c00c00` |
| FPSR | caught in trial 20 | `msr FPSR, 0x800008f` |
| CPSR | caught in trial 1 | `halt` |
| Q0 | caught in trial 49 | `movi v0.16b, 0x80` |
| Q1 | caught in trial 56 | `movi v1.16b, 0xe9` |
| Q2 | caught in trial 27 | `movi v2.16b, 0xf3` |
| Q3 | caught in trial 35 | `movi v3.16b, 0xec` |
| Q4 | caught in trial 7 | `movi v4.16b, 0xbd` |
| Q5 | caught in trial 25 | `movi v5.16b, 0x8e` |
| Q6 | caught in trial 171 | `movi v6.16b, 0xc4` |
| Q7 | caught in trial 51 | `movi v7.16b, 0xcb` |
| Q8 | caught in trial 1 | `movi v8.16b, 0xc6` |
| Q9 | caught in trial 5 | `movi v9.16b, 0xb1` |
| Q10 | caught in trial 66 | `movi v10.16b, 0x88` |
| Q11 | caught in trial 6 | `movi v11.16b, 0xef` |
| Q12 | caught in trial 90 | `movi v12.16b, 0xe2` |
| Q13 | caught in trial 12 | `movi v13.16b, 0xd8` |
| Q14 | caught in trial 5 | `movi v14.16b, 0xdc` |
| Q15 | caught in trial 41 | `movi v15.16b, 0xeb` |
| Q16 | caught in trial 26 | `movi v16.16b, 0x88` |
| Q17 | caught in trial 77 | `movi v17.16b, 0x93` |
| Q18 | caught in trial 19 | `movi v18.16b, 0x99` |
| Q19 | caught in trial 7 | `movi v19.16b, 0xa3` |
| Q20 | caught in trial 55 | `movi v20.16b, 0xd2` |
| Q21 | caught in trial 55 | `movi v21.16b, 0xca` |
| Q22 | caught in trial 10 | `movi v22.16b, 0x85` |
| Q23 | caught in trial 51 | `movi v23.16b, 0xa1` |
| Q24 | caught in trial 87 | `movi v24.16b, 0xe6` |
| Q25 | caught in trial 32 | `movi v25.16b, 0xa9` |
| Q26 | caught in trial 47 | `movi v26.16b, 0x84` |
| Q27 | caught in trial 49 | `movi v27.16b, 0x9a` |
| Q28 | caught in trial 2 | `movi v28.16b, 0x97` |
| Q29 | caught in trial 41 | `movi v29.16b, 0xc3` |
| Q30 | caught in trial 37 | `movi v30.16b, 0xe9` |
| Q31 | caught in trial 86 | `movi v31.16b, 0xe7` |
| SP_EL1 | caught in trial 3 | `mov sp, 0x4d4673ef77ba0570` |
| VBAR_EL1 | caught in trial 7 | `msr VBAR_EL1, 0xceed949a2ef12800` |
| SCTLR_EL1 | caught in trial 1 | `msr SCTLR_EL1, 0x88a8aa0a` |
| TTBR0_EL1 | caught in trial 2 | `halt` |
| TTBR1_EL1 | caught in trial 50 | `msr TTBR1_EL1, 0xfffffffffffff1` |
| TCR_EL1 | caught in trial 2 | `halt` |
| MAIR_EL1 | caught in trial 2 | `halt` |
| AMAIR_EL1 | nothing to catch: a guest cannot change it here |  |
| CPACR_EL1 | caught in trial 184 | `msr CPACR_EL1, 0x100000` |
| ACTLR_EL1 | caught in trial 16 | `msr ACTLR_EL1, 0x2` |
| CSSELR_EL1 | caught in trial 2 | `msr CSSELR_EL1, 0xf` |
| MDSCR_EL1 | caught in trial 47 | `msr MDSCR_EL1, 0xb001` |
| SP_EL0 | caught in trial 5 | `msr SP_EL0, 0xffffffffffffffff` |
| ELR_EL1 | caught in trial 24 | `msr ELR_EL1, 0x77d02b7542c355d6` |
| SPSR_EL1 | caught in trial 34 | `msr SPSR_EL1, 0xe0c01088` |
| ESR_EL1 | caught in trial 44 | `msr ESR_EL1, 0xffffffff` |
| FAR_EL1 | caught in trial 25 | `msr FAR_EL1, 0xffffffffffffffff` |
| AFSR0_EL1 | nothing to catch: a guest cannot change it here |  |
| AFSR1_EL1 | caught in trial 6 | `msr AFSR1_EL1, 0x1ffffff` |
| PAR_EL1 | caught in trial 41 | `msr PAR_EL1, 0xff0003fffffff3ff` |
| CONTEXTIDR_EL1 | caught in trial 63 | `msr CONTEXTIDR_EL1, 0xd2d377a5` |
| TPIDR_EL1 | caught in trial 66 | `msr TPIDR_EL1, 0xffffffffffffffff` |
| TPIDR_EL0 | caught in trial 40 | `msr TPIDR_EL0, 0xffffffffffffffff` |
| TPIDRRO_EL0 | caught in trial 30 | `msr TPIDRRO_EL0, 0x4000` |
| CNTKCTL_EL1 | caught in trial 35 | `msr CNTKCTL_EL1, 0x3ff` |
| CNTV_CTL_EL0 | caught in trial 5 | `msr CNTV_CTL_EL0, 0x3` |
| CNTV_CVAL_EL0 | caught in trial 19 | `msr CNTV_CVAL_EL0, 0x8000` |
| APIAKeyLo_EL1 | caught in trial 74 | `msr APIAKeyLo_EL1, 0x57f3546e792b3423` |
| APIAKeyHi_EL1 | caught in trial 25 | `msr APIAKeyHi_EL1, 0xffffffffffffffff` |
| APIBKeyLo_EL1 | caught in trial 6 | `msr APIBKeyLo_EL1, 0xffffffffffffffff` |
| APIBKeyHi_EL1 | caught in trial 6 | `msr APIBKeyHi_EL1, 0x3782f608dcd26b70` |
| APDAKeyLo_EL1 | caught in trial 12 | `msr APDAKeyLo_EL1, 0xac8248b0629de91d` |
| APDAKeyHi_EL1 | caught in trial 5 | `msr APDAKeyHi_EL1, 0xffffffffffffffff` |
| APDBKeyLo_EL1 | caught in trial 5 | `msr APDBKeyLo_EL1, 0x8000000000000` |
| APDBKeyHi_EL1 | caught in trial 18 | `msr APDBKeyHi_EL1, 0x800000000000` |
| APGAKeyLo_EL1 | caught in trial 12 | `msr APGAKeyLo_EL1, 0xd3c4d30994a2fb8d` |
| APGAKeyHi_EL1 | caught in trial 1 | `msr APGAKeyHi_EL1, 0xffffffffffffffff` |

108 caught, 0 missed.
