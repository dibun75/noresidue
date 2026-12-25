//! Hostile guests against `noresidue-core`. Run with `--test-threads=1`.

use noresidue_core::*;
use noresidue_guests::asm::{Asm, Cond, Size, SysReg, SP, XZR};
use noresidue_guests::*;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const LIMITS: RunLimits = RunLimits { max_exits: 100_000, timeout: Duration::from_secs(5) };
const MIB: u64 = 1024 * 1024;
const PAGE: u64 = PAGE_SIZE as u64;
/// End of the default 16 MiB of RAM.
const END: u64 = RAM_BASE + 16 * MIB;
/// A page no test guest touches unless it means to.
const DATA: u64 = 0x4030_0000;

fn halted(code: u64) -> ExitReason {
    ExitReason::Halted { code }
}

fn fault(ipa: u64, is_write: bool) -> ExitReason {
    ExitReason::UnmappedMemoryFault { ipa, is_write }
}

fn guest(body: impl FnOnce(&mut Asm)) -> Vec<u8> {
    let mut a = Asm::new();
    body(&mut a);
    a.finish()
}

fn halt_with(a: &mut Asm, reg: u8) {
    a.mov(0, reg);
    a.hvc(1);
}

fn boot_with(config: VmConfig, code: &[u8]) -> Vm {
    let mut vm = Vm::new(config).unwrap();
    vm.load_binary(0, code).unwrap();
    vm
}

fn boot(code: &[u8]) -> Vm {
    boot_with(VmConfig::default(), code)
}

fn boot_to_snapshot(code: &[u8]) -> Vm {
    let mut vm = boot(code);
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::SnapshotRequested);
    vm.take_snapshot().unwrap();
    vm
}

fn run(vm: &mut Vm) -> ExitReason {
    vm.run(LIMITS).unwrap()
}

/// Restores and insists that RAM is the baseline again.
fn restore(vm: &mut Vm) -> usize {
    let pages = vm.restore_snapshot().unwrap();
    assert!(vm.verify_ram_matches_snapshot(), "RAM differs after restoring {pages} pages");
    assert!(vm.serial_output().is_empty());
    pages
}

fn registers(vm: &Vm) -> [u64; 31] {
    std::array::from_fn(|i| vm.get_reg(i as u8).unwrap())
}

fn restore_by(vm: &mut Vm, full: bool) {
    if full {
        vm.full_restore_snapshot().unwrap();
    } else {
        vm.restore_snapshot().unwrap();
    }
}

fn read_u64(vm: &Vm, ipa: u64) -> u64 {
    let mut bytes = [0; 8];
    vm.read_guest_mem(ipa, &mut bytes).unwrap();
    u64::from_le_bytes(bytes)
}

fn all_ram(vm: &Vm) -> Vec<u8> {
    let mut ram = vec![0; (END - RAM_BASE) as usize];
    vm.read_guest_mem(RAM_BASE, &mut ram).unwrap();
    ram
}

/// xorshift64, so that every "random" input is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

// The shipped payloads.

#[test]
fn hello_prints_and_halts() {
    let mut vm = boot(&hello_uart());
    assert_eq!(run(&mut vm), halted(0));
    assert_eq!(vm.serial_output(), b"Hello from EL1!\n");
}

#[test]
fn dirty_storm_dirties_exactly_the_pages_it_names() {
    for (pages, ram_mib) in [(0, 16), (1, 16), (7, 16), (896, 16), (3000, 64)] {
        let config = VmConfig { ram_size: (ram_mib * MIB) as usize, ..VmConfig::default() };
        let mut vm = boot_with(config, &snapshot_dirty_storm(pages));
        assert_eq!(run(&mut vm), ExitReason::SnapshotRequested);
        vm.take_snapshot().unwrap();
        for round in 1..=3 {
            assert_eq!(run(&mut vm), halted(pages.into()), "{pages} pages");
            assert_eq!(vm.telemetry().dirty_page_faults, round * u64::from(pages));
            for i in [0, pages.saturating_sub(1)].into_iter().filter(|_| pages > 0) {
                let at = STORM_BASE_IPA + u64::from(i) * PAGE;
                assert_eq!(read_u64(&vm, at), u64::from(pages - i));
            }
            assert_eq!(restore(&mut vm), pages as usize);
        }
    }
}

#[test]
fn scattered_storm_dirties_every_second_page() {
    // 1,984 is as many as fit below the stack page of 64 MiB.
    for (pages, ram_mib) in [(0, 16), (1, 16), (448, 16), (1984, 64)] {
        let config = VmConfig { ram_size: (ram_mib * MIB) as usize, ..VmConfig::default() };
        let mut vm = boot_with(config, &snapshot_dirty_scattered(pages));
        assert_eq!(run(&mut vm), ExitReason::SnapshotRequested);
        vm.take_snapshot().unwrap();
        for full in [false, true, false] {
            assert_eq!(run(&mut vm), halted(pages.into()), "{pages} pages");
            for i in [0, pages.saturating_sub(1)].into_iter().filter(|_| pages > 0) {
                let at = STORM_BASE_IPA + 2 * u64::from(i) * PAGE;
                assert_eq!(read_u64(&vm, at), u64::from(pages - i));
                assert_eq!(read_u64(&vm, at + PAGE), 0, "the page in between");
            }
            restore_by(&mut vm, full);
            assert!(vm.verify_ram_matches_snapshot());
            assert_eq!(vm.telemetry().last_dirty_pages, pages as usize);
        }
    }
}

#[test]
fn dirty_storm_stops_at_the_end_of_ram() {
    let mut vm = boot_to_snapshot(&snapshot_dirty_storm(897));
    assert_eq!(run(&mut vm), fault(END, true));
    assert_eq!(restore(&mut vm), 896);
}

#[test]
fn adversarial_payloads_exit_as_documented() {
    let illegal = ExitReason::IllegalInstruction { esr: 0x0200_0000, pc: RAM_BASE + 8 };
    for (name, code, expected) in [
        ("oob_write", adversarial_oob_write(), fault(RAM_BASE - 8, true)),
        ("oob_read", adversarial_oob_read(), fault(0x1000, false)),
        ("illegal_insn", adversarial_illegal_insn(), illegal),
    ] {
        assert_eq!(run(&mut boot(&code)), expected, "{name}");
    }

    let mut vm = boot(&adversarial_infinite_loop());
    let limits = RunLimits { timeout: Duration::from_millis(30), ..LIMITS };
    assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
    drop(vm);

    let mut vm = boot(&adversarial_xzr_mmio_store());
    assert_eq!(run(&mut vm), halted(0));
    assert_eq!(vm.serial_output(), b"<\0\0\0>");
    assert_eq!(vm.telemetry().mmio_uart_writes, 5);
}

// Every ExitReason, with exact payloads.

#[test]
fn hypercall_exits_carry_their_values() {
    let code = guest(|a| {
        a.hvc(2);
        a.mov_imm(0, u64::MAX);
        a.hvc(1);
        a.mov_imm(0, 0x1234_5678_9abc_def0);
        a.hvc(3);
        a.hvc(0);
        a.hvc(4);
        a.hvc(0xffff);
    });
    let mut vm = boot(&code);
    for expected in [
        ExitReason::SnapshotRequested,
        halted(u64::MAX),
        ExitReason::GuestPanic { code: 0x1234_5678_9abc_def0 },
        ExitReason::UnknownHypercall(0),
        ExitReason::UnknownHypercall(4),
        ExitReason::UnknownHypercall(0xffff),
    ] {
        assert_eq!(run(&mut vm), expected);
    }
}

#[test]
fn unmapped_faults_report_address_and_direction() {
    let store = |addr: u64, size: Size| {
        guest(move |a| {
            a.mov_imm(1, addr);
            a.str(size, XZR, 1, 0);
            a.hvc(1);
        })
    };
    let load = |addr: u64, size: Size| {
        guest(move |a| {
            a.mov_imm(1, addr);
            a.ldr(size, 0, 1, 0);
            a.hvc(1);
        })
    };
    let jump = |addr: u64| {
        guest(move |a| {
            a.mov_imm(1, addr);
            a.br(1);
        })
    };
    for (code, expected) in [
        (store(0, Size::X), fault(0, true)),
        (store(UART_IPA - 1, Size::B), fault(UART_IPA - 1, true)),
        (store(UART_IPA + 1, Size::B), fault(UART_IPA + 1, true)),
        (load(UART_IPA + PAGE, Size::W), fault(UART_IPA + PAGE, false)),
        (load(RAM_BASE - 1, Size::B), fault(RAM_BASE - 1, false)),
        (store(END, Size::B), fault(END, true)),
        (load(END, Size::X), fault(END, false)),
        (store(0xf_ffff_fff8, Size::X), fault(0xf_ffff_fff8, true)),
        (jump(0), fault(0, false)),
        (jump(0x200), fault(0x200, false)),
        (jump(UART_IPA), fault(UART_IPA, false)),
        (jump(END), fault(END, false)),
    ] {
        assert_eq!(run(&mut boot(&code)), expected);
    }
}

#[test]
fn illegal_instructions_report_class_and_pc() {
    // `mov_imm` of DATA + 1 takes two instructions, so the faulting one is third.
    let third = |body: fn(&mut Asm)| {
        guest(|a| {
            a.mov_imm(1, DATA + 1);
            body(a);
            a.hvc(1);
        })
    };
    let pc = RAM_BASE + 8;
    for (name, code, esr) in [
        ("udf", third(|a| a.udf(0xffff)), 0x0200_0000),
        ("brk", third(|a| a.brk(7)), 0xf200_0007),
        ("smc", third(|a| a.smc(0)), 0x5e00_0000),
        // Alignment faults: data abort from the same EL, DFSC 0x21.
        ("unaligned load", third(|a| a.ldr_post(Size::X, 0, 1, 8)), 0x9600_0021),
        ("unaligned store", third(|a| a.str_post(Size::X, 0, 1, 8)), 0x9600_0061),
    ] {
        let got = run(&mut boot(&code));
        assert_eq!(got, ExitReason::IllegalInstruction { esr, pc }, "{name}: {got:#x?}");
    }
    // Zeroed memory is UDF #0, also in a page that nothing has touched since
    // the snapshot.
    let code = guest(|a| {
        a.hvc(2);
        a.mov_imm(1, DATA);
        a.br(1);
    });
    let mut vm = boot_to_snapshot(&code);
    for _ in 0..3 {
        assert_eq!(run(&mut vm), ExitReason::IllegalInstruction { esr: 0x0200_0000, pc: DATA });
        restore(&mut vm);
    }
}

#[test]
fn exit_limit_is_exact_and_the_guest_can_be_resumed() {
    let mut vm = boot_to_snapshot(&snapshot_dirty_storm(10));
    let limits = |max_exits| RunLimits { max_exits, ..LIMITS };
    assert_eq!(vm.run(limits(3)).unwrap(), ExitReason::ExitLimitExceeded);
    assert_eq!(vm.telemetry().dirty_page_faults, 3);
    assert_eq!(run(&mut vm), halted(10));
    assert_eq!(restore(&mut vm), 10);
    // Restoring half-way through leaves nothing behind.
    assert_eq!(vm.run(limits(4)).unwrap(), ExitReason::ExitLimitExceeded);
    assert_eq!(restore(&mut vm), 4);
    assert_eq!(run(&mut vm), halted(10));
}

// The fuzz target.

fn fuzz_vm() -> Vm {
    boot_to_snapshot(&fuzz_parser_target())
}

/// Puts `input` at `at`, runs, and returns the exit. The caller restores.
fn inject(vm: &mut Vm, at: u64, input: &[u8]) -> ExitReason {
    vm.write_guest_mem(at, input).unwrap();
    vm.set_reg(0, at).unwrap();
    vm.set_reg(1, input.len() as u64).unwrap();
    let limits = RunLimits { timeout: Duration::from_millis(50), ..LIMITS };
    vm.run(limits).unwrap()
}

fn message(records: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"HVFZ".to_vec();
    bytes.push(records.len() as u8);
    records.iter().for_each(|r| bytes.extend_from_slice(r));
    bytes
}

#[test]
fn fuzz_target_parses_and_has_its_planted_bugs() {
    use fuzz_code::*;
    let mut vm = fuzz_vm();
    let seed = fuzz_seed_input();
    assert_eq!(inject(&mut vm, INPUT_IPA, &seed), halted(OK));
    assert_eq!(vm.serial_output(), b"seed");
    assert_eq!(read_u64(&vm, STORM_BASE_IPA + 64 * PAGE), 6, "record counter");
    assert_eq!(read_u64(&vm, STORM_BASE_IPA + PAGE), 0xefbe_adde);
    restore(&mut vm);

    match inject(&mut vm, INPUT_IPA, &message(&[&[5, 1, 4]])) {
        ExitReason::IllegalInstruction { esr: 0x0200_0000, pc } => {
            assert!((RAM_BASE..RAM_BASE + PAGE).contains(&pc));
        }
        other => panic!("OP 4: {other:?}"),
    }
    restore(&mut vm);

    let panic = ExitReason::GuestPanic { code: FUZZ_PANIC_CODE };
    let cases: [(&str, Vec<u8>, ExitReason); 17] = [
        ("panic", message(&[&[3, 2, 0x0f, 0xaa]]), panic),
        ("poke -1", message(&[&[4, 2, 0xff, 1]]), fault(STORM_BASE_IPA - (1 << 22), true)),
        ("poke -128", message(&[&[4, 2, 0x80, 1]]), fault(STORM_BASE_IPA - (128 << 22), true)),
        ("poke 63", message(&[&[4, 2, 63, 1]]), halted(OK)),
        ("poke 64", message(&[&[4, 2, 64, 1]]), halted(REJECTED)),
        ("skip 0", message(&[&[6, 1, 0]]), ExitReason::Timeout),
        ("skip 255", message(&[&[6, 1, 255]]), halted(OK)),
        ("op 3", message(&[&[5, 1, 3]]), halted(OK)),
        ("op 5", message(&[&[5, 1, 5]]), halted(REJECTED)),
        ("slot 64", message(&[&[2, 2, 64, 1]]), halted(REJECTED)),
        ("store nothing", message(&[&[2, 1, 0]]), halted(BAD_LENGTH)),
        ("store 9", message(&[&[2, 10, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9]]), halted(BAD_LENGTH)),
        ("type 0", message(&[&[0, 0]]), halted(UNKNOWN_TYPE)),
        ("type 7", message(&[&[7, 0]]), halted(UNKNOWN_TYPE)),
        ("no records", message(&[]), halted(OK)),
        ("empty", Vec::new(), halted(BAD_MAGIC)),
        ("bad magic", b"HVFz\0".to_vec(), halted(BAD_MAGIC)),
    ];
    for (name, input, expected) in cases {
        assert_eq!(inject(&mut vm, INPUT_IPA, &input), expected, "{name}");
        restore(&mut vm);
    }
}

/// With the input ending exactly at the end of RAM, one byte read too many is a
/// fault. Covers every shorter prefix and many mutations of the seed.
#[test]
fn fuzz_target_never_reads_past_its_input() {
    let mut vm = fuzz_vm();
    let seed = fuzz_seed_input();
    let mut inputs: Vec<Vec<u8>> = (0..=seed.len()).map(|n| seed[..n].to_vec()).collect();
    for i in 0..seed.len() {
        for value in [0, 1, 2, seed[i].wrapping_add(1), 0x7f, 0x80, 0xff] {
            let mut mutant = seed.clone();
            mutant[i] = value;
            inputs.push(mutant);
        }
    }
    for input in inputs {
        let got = inject(&mut vm, END - input.len() as u64, &input);
        assert!(
            !matches!(got, ExitReason::UnmappedMemoryFault { is_write: false, .. }),
            "{got:?} for {input:02x?}"
        );
        restore(&mut vm);
    }
}

/// Each mutated input must give the same result whatever ran before it.
#[test]
fn fuzz_results_do_not_depend_on_history() {
    let seed = fuzz_seed_input();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let inputs: Vec<Vec<u8>> = (0..400)
        .map(|_| {
            let mut input = seed.clone();
            for _ in 0..1 + rng.next() % 4 {
                let at = rng.next() as usize % input.len();
                // Half the bytes are small, where types, lengths and opcodes live.
                let value = rng.next();
                input[at] = if value & 1 == 0 { (value >> 8) as u8 } else { (value >> 8) as u8 % 8 };
            }
            let keep = seed.len() - rng.next() as usize % 4;
            input[..keep].to_vec()
        })
        .collect();

    let mut vm = fuzz_vm();
    let mut observe = |input: &[u8]| {
        let exit = inject(&mut vm, INPUT_IPA, input);
        let serial = vm.serial_output().to_vec();
        // Where a timeout interrupts the loop is not repeatable.
        let regs = (exit != ExitReason::Timeout).then(|| registers(&vm));
        let pages = restore(&mut vm);
        (exit, serial, regs, pages)
    };
    let first: Vec<_> = inputs.iter().map(|i| observe(i)).collect();
    for (input, expected) in inputs.iter().zip(&first).rev() {
        assert_eq!(&observe(input), expected, "{input:02x?}");
    }
    let mut kinds = BTreeMap::new();
    for (exit, ..) in &first {
        *kinds.entry(format!("{:?}", std::mem::discriminant(exit))).or_insert(0) += 1;
    }
    assert!(kinds.len() >= 3, "the mutations should reach several exit kinds: {kinds:?}");
}

// Snapshot determinism and isolation.

/// Reads pages that the previous run wrote, mixes them into a hash, writes them,
/// uses the stack and the last page, prints the hash and pollutes registers.
fn mixer() -> Vec<u8> {
    guest(|a| {
        a.hvc(2);
        a.mov_imm(1, DATA);
        a.mov_imm(2, 24);
        a.mov_imm(3, 0x9e37_79b9);
        let next = a.here();
        a.ldr(Size::X, 4, 1, 64);
        a.eor(3, 3, 4);
        a.add_lsl(3, 3, 3, 7);
        a.eor(3, 3, 2);
        a.str(Size::X, 3, 1, 64);
        a.str_pre(Size::X, 3, SP, -16);
        // Three pages apart, so the pages are not contiguous.
        a.add_imm(1, 1, 3 * PAGE as u32);
        a.sub_imm(2, 2, 1);
        a.cbnz(2, next);
        a.mov_imm(1, END - 8);
        a.ldr(Size::X, 4, 1, 0);
        a.add(3, 3, 4);
        a.str(Size::X, 3, 1, 0);
        a.mov_imm(5, UART_IPA);
        a.mov(6, 3);
        a.mov_imm(2, 8);
        let print = a.here();
        a.str(Size::B, 6, 5, 0);
        a.lsr(6, 6, 8);
        a.subs_imm(2, 2, 1);
        a.b_cond(Cond::Ne, print);
        for reg in 10..31 {
            a.add_lsl(reg, 3, reg - 1, 1);
        }
        halt_with(a, 3);
    })
}

#[test]
fn snapshot_determinism_over_1000_iterations() {
    let mut vm = boot_to_snapshot(&mixer());
    let mut reference = None;
    for i in 0..1_000 {
        let exit = run(&mut vm);
        let serial = vm.serial_output().to_vec();
        let regs = registers(&vm);
        let seen = (exit, serial, regs, restore(&mut vm));
        assert!(matches!(seen.0, ExitReason::Halted { .. }));
        // 24 data pages, and the last page, which also holds the stack.
        assert_eq!((seen.1.len(), seen.3), (8, 25), "serial bytes and dirty pages");
        assert_eq!(reference.get_or_insert_with(|| seen.clone()), &seen, "iteration {i}");
    }
}

/// Leaves a canary everywhere a guest can keep state, after first checking that
/// no earlier run left one. Halts with the OR of everything it found.
fn canary() -> Vec<u8> {
    const REGS: [SysReg; 7] = [
        SysReg::TPIDR_EL0,
        SysReg::TPIDR_EL1,
        SysReg::TPIDRRO_EL0,
        SysReg::SP_EL0,
        SysReg::CONTEXTIDR_EL1,
        SysReg::FPSR,
        SysReg::NZCV,
    ];
    let addresses = [INPUT_IPA, INPUT_IPA + 0xfff8, DATA, END - 0x1000, END - 8, RAM_BASE + 0x8000];
    guest(|a| {
        // Vector registers need FP access, which is part of the snapshot.
        a.mov_imm(1, 3 << 20);
        a.msr(SysReg::CPACR_EL1, 1);
        a.isb();
        for v in 0..32 {
            a.movi_16b(v, 0);
        }
        for reg in REGS {
            a.msr(reg, XZR);
        }
        for reg in 0..31 {
            a.mov(reg, XZR);
        }
        a.hvc(2);
        // x0 arrives from the host and every other register must still be 0.
        for reg in 1..31 {
            a.orr(0, 0, reg);
        }
        for reg in REGS {
            a.mrs(1, reg);
            a.orr(0, 0, 1);
        }
        for v in 0..32 {
            a.umov_high(1, v);
            a.orr(0, 0, 1);
        }
        for addr in addresses {
            a.mov_imm(1, addr);
            a.ldr(Size::X, 2, 1, 0);
            a.orr(0, 0, 2);
        }
        a.mov_imm(2, 0xc0de_c0de_f000_0000);
        for addr in addresses {
            a.mov_imm(1, addr);
            a.str(Size::X, 2, 1, 0);
        }
        for v in 0..32 {
            a.movi_16b(v, 0xc5);
        }
        for reg in REGS {
            a.msr(reg, 2);
        }
        // Nothing may survive in the stack pointer, the vector base or CPACR.
        a.sub_imm(SP, SP, 64);
        a.msr(SysReg::VBAR_EL1, 2);
        a.msr(SysReg::CPACR_EL1, XZR);
        for reg in 1..31 {
            a.mov(reg, 2);
        }
        a.hvc(1);
    })
}

#[test]
fn canaries_never_reach_a_later_iteration() {
    let mut vm = boot_to_snapshot(&canary());
    for i in 0..300u64 {
        assert_eq!(run(&mut vm), halted(0), "iteration {i} saw a canary");
        restore(&mut vm);
        assert_eq!(registers(&vm), [0; 31], "iteration {i}");
        // Host-injected input is isolated too, including what the guest
        // never reads.
        vm.write_guest_mem(INPUT_IPA + 0x100, b"host canary").unwrap();
        vm.write_guest_mem(INPUT_IPA, &(0x4057_0000 + i).to_le_bytes()).unwrap();
        vm.set_reg(19, 0x4057_0001).unwrap();
        // The run sees exactly this iteration's injection.
        assert_eq!(run(&mut vm), halted(0x4057_0001 | (0x4057_0000 + i)), "iteration {i}");
        restore(&mut vm);
        let mut left = [1; 11];
        vm.read_guest_mem(INPUT_IPA + 0x100, &mut left).unwrap();
        assert_eq!(left, [0; 11]);
        assert_eq!(registers(&vm), [0; 31]);
    }
}

#[test]
fn restore_and_full_restore_are_equivalent() {
    let mut vm = boot_to_snapshot(&mixer());
    let baseline = all_ram(&vm);
    let initial = registers(&vm);
    let mut reference = None;
    for i in 0..20 {
        let seen = (run(&mut vm), vm.serial_output().to_vec(), registers(&vm), all_ram(&vm));
        assert!(reference.get_or_insert_with(|| seen.clone()) == &seen, "iteration {i}");
        // Host writes to clean and dirty pages must be undone by both.
        vm.write_guest_mem(DATA + 64, b"dirty page").unwrap();
        vm.write_guest_mem(RAM_BASE + 0x20_0000 - 3, b"clean pages").unwrap();
        if i % 3 == 0 {
            vm.full_restore_snapshot().unwrap();
            assert!(vm.verify_ram_matches_snapshot());
        } else {
            restore(&mut vm);
        }
        assert!(all_ram(&vm) == baseline, "iteration {i}");
        assert_eq!(registers(&vm), initial);
        assert!(vm.serial_output().is_empty());
    }
    // A full restore re-protects everything, so tracking still works after it.
    let before = vm.telemetry().dirty_page_faults;
    vm.full_restore_snapshot().unwrap();
    run(&mut vm);
    assert_eq!(vm.telemetry().dirty_page_faults - before, 25);
    assert_eq!(restore(&mut vm), 25);
}

#[test]
fn self_modifying_code_behaves_the_same_after_every_restore() {
    let mut vm = boot_to_snapshot(&adversarial_self_modifying_code());
    for i in 0..1_000 {
        assert_eq!(run(&mut vm), halted(0x12), "run {i}");
        if i % 7 == 3 {
            vm.full_restore_snapshot().unwrap();
            assert!(vm.verify_ram_matches_snapshot());
        } else {
            assert_eq!(restore(&mut vm), 1);
        }
    }
}

// Limits under abuse.

#[test]
fn uart_flood_respects_the_serial_cap() {
    for cap in [0, 1, 100] {
        let config = VmConfig { serial_buffer_cap: cap, ..VmConfig::default() };
        let mut vm = boot_with(config, &adversarial_uart_flood());
        let limits = RunLimits { max_exits: 5_000, ..LIMITS };
        assert_eq!(vm.run(limits).unwrap(), ExitReason::ExitLimitExceeded);
        assert_eq!(vm.serial_output(), vec![b'A'; cap]);
        assert_eq!(vm.serial_dropped(), 5_000 - cap as u64);
    }
    // Unbounded by exits, the flood ends by timeout with the buffer still capped.
    let mut vm = boot(&adversarial_uart_flood());
    let limits = RunLimits { max_exits: u64::MAX, timeout: Duration::from_millis(400) };
    assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
    assert!(vm.serial_output().len() <= 65_536);
    let writes = vm.telemetry().mmio_uart_writes;
    assert_eq!(vm.serial_output().len() as u64 + vm.serial_dropped(), writes);
}

#[test]
fn watchdog_latency_is_bounded() {
    let mut vm = boot(&adversarial_infinite_loop());
    let timeout = Duration::from_millis(5);
    let mut late: Vec<Duration> = (0..200)
        .map(|_| {
            let start = Instant::now();
            let limits = RunLimits { timeout, ..LIMITS };
            assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
            let took = start.elapsed();
            assert!(took >= timeout, "fired early: {took:?}");
            took - timeout
        })
        .collect();
    late.sort();
    let (p50, max) = (late[late.len() / 2], late[late.len() - 1]);
    println!("watchdog lateness over {} runs: p50 {p50:?}, max {max:?}", late.len());
    assert!(p50 < Duration::from_millis(20), "p50 {p50:?}");
    assert!(max < Duration::from_millis(500), "max {max:?}");

    // A deadline that has already passed still stops the guest.
    let limits = RunLimits { timeout: Duration::ZERO, ..LIMITS };
    for _ in 0..200 {
        assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
    }
}

/// Timeouts that land in the middle of write faults must not lose a dirty page.
#[test]
fn a_timeout_during_a_write_storm_restores_cleanly() {
    let code = guest(|a| {
        a.hvc(2);
        let restart = a.here();
        a.mov_imm(1, DATA);
        a.mov_imm(2, 512);
        let next = a.here();
        a.str(Size::X, 2, 1, 0);
        a.add_imm(1, 1, PAGE as u32);
        a.subs_imm(2, 2, 1);
        a.b_cond(Cond::Ne, next);
        a.b(restart);
    });
    let mut vm = boot_to_snapshot(&code);
    for i in 0..200u64 {
        let limits = RunLimits { timeout: Duration::from_micros(i * 10), ..LIMITS };
        assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
        restore(&mut vm);
    }
}

#[test]
fn a_guest_that_writes_over_all_of_ram_is_fully_restored() {
    // Every page but the first gets a store at each end; the first holds the code.
    let code = guest(|a| {
        a.hvc(2);
        a.mov_imm(1, RAM_BASE + PAGE);
        a.mov_imm(2, END);
        a.mov_imm(3, u64::MAX);
        let next = a.here();
        a.str(Size::X, 3, 1, 0);
        a.str(Size::X, 3, 1, PAGE as u32 - 8);
        a.add_imm(1, 1, PAGE as u32);
        a.cmp(1, 2);
        a.b_cond(Cond::Lo, next);
        a.mov_imm(1, RAM_BASE + PAGE - 8);
        a.str(Size::X, 3, 1, 0);
        a.hvc(1);
    });
    let mut vm = boot_to_snapshot(&code);
    for _ in 0..3 {
        // x0 is still whatever the snapshot holds.
        assert_eq!(run(&mut vm), halted(0));
        assert_eq!(restore(&mut vm), 1024);
    }
}

// Unusual ways to write to a protected page.

/// Identity maps the first 2 GiB with two 1 GiB blocks, the second (RAM) as
/// Normal write-back memory. Exclusives, atomics, `DC ZVA` and unaligned
/// accesses need that; with the MMU off all memory is Device.
fn enable_mmu(a: &mut Asm) {
    const TABLE: u64 = RAM_BASE + 0x8000;
    const NORMAL_BLOCK: u64 = RAM_BASE | 1 << 10 | 3 << 8 | 1 << 2 | 1;
    const DEVICE_BLOCK: u64 = 1 << 10 | 1;
    // 4 GiB of address space from TTBR0, write-back walks, TTBR1 off, 36-bit PA.
    const TCR: u64 = 32 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 23 | 1 << 32;
    a.mov_imm(1, TABLE);
    a.mov_imm(2, DEVICE_BLOCK);
    a.str(Size::X, 2, 1, 0);
    a.mov_imm(2, NORMAL_BLOCK);
    a.str(Size::X, 2, 1, 8);
    a.msr(SysReg::TTBR0_EL1, 1);
    a.mov_imm(2, 0xff00);
    a.msr(SysReg::MAIR_EL1, 2);
    a.mov_imm(2, TCR);
    a.msr(SysReg::TCR_EL1, 2);
    a.dsb_ish();
    a.isb();
    a.tlbi_vmalle1();
    a.dsb_ish();
    a.isb();
    a.mrs(2, SysReg::SCTLR_EL1);
    a.mov_imm(3, 0x1005);
    a.orr(2, 2, 3);
    a.msr(SysReg::SCTLR_EL1, 2);
    a.isb();
}

struct Write {
    name: &'static str,
    /// Runs with x1 = the target, x2 = 5 and x3 = 0. Leaves a result in x3.
    body: fn(&mut Asm),
    target: u64,
    result: u64,
    dirty: usize,
}

/// Every word around the target holds 0x11 in each byte before the snapshot.
const FILL: u64 = 0x1111_1111_1111_1111;

/// Runs each case with its page untouched since the snapshot, and again after a
/// load: stage 2 reports a translation fault for the first and a permission
/// fault for the second (FINDINGS.md 1).
fn check_writes(cases: &[Write]) {
    let mut failures = Vec::new();
    for case in cases {
        for load_first in [false, true] {
            let code = guest(|a| {
                enable_mmu(a);
                a.hvc(2);
                a.mov_imm(1, case.target);
                a.mov_imm(2, 5);
                a.mov_imm(3, 0);
                if load_first {
                    a.ldr(Size::B, 4, 1, 0);
                }
                (case.body)(a);
                halt_with(a, 3);
            });
            let mut vm = boot(&code);
            let first_page = case.target & !(PAGE - 1);
            let fill = vec![0x11; (END - first_page).min(2 * PAGE) as usize];
            vm.write_guest_mem(first_page, &fill).unwrap();
            assert_eq!(run(&mut vm), ExitReason::SnapshotRequested, "{}", case.name);
            vm.take_snapshot().unwrap();
            for round in 0..3 {
                let limits = RunLimits { max_exits: 1_000, ..LIMITS };
                let exit = vm.run(limits).unwrap();
                let pages = vm.restore_snapshot().unwrap();
                let clean = vm.verify_ram_matches_snapshot();
                if exit != halted(case.result) || pages != case.dirty || !clean {
                    failures.push(format!(
                        "{} (load first: {load_first}, round {round}): {exit:x?}, {pages} dirty \
                         pages, clean: {clean}; expected Halted {:#x} and {} pages",
                        case.name, case.result, case.dirty
                    ));
                    break;
                }
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn single_stores_of_every_shape_are_tracked() {
    check_writes(&[
        Write {
            name: "last byte of a page",
            body: |a| {
                a.str(Size::B, 2, 1, 0);
                a.ldr(Size::B, 3, 1, 0);
            },
            target: DATA + PAGE - 1,
            result: 5,
            dirty: 1,
        },
        Write {
            name: "unaligned STR across two pages",
            body: |a| {
                a.str_post(Size::X, 2, 1, 0);
                a.ldr_post(Size::X, 3, 1, 0);
            },
            target: DATA + PAGE - 3,
            result: 5,
            dirty: 2,
        },
        Write {
            name: "STP across two pages",
            body: |a| {
                a.stp(2, 2, 1, 0);
                a.ldp(4, 3, 1, 0);
            },
            target: DATA + PAGE - 8,
            result: 5,
            dirty: 2,
        },
        Write {
            name: "pre-indexed store to the stack",
            body: |a| {
                a.stp_pre(2, 2, SP, -16);
                a.ldr(Size::X, 3, SP, 0);
            },
            target: DATA,
            result: 5,
            dirty: 1,
        },
        Write {
            name: "last 8 bytes of RAM",
            body: |a| {
                a.str(Size::X, 2, 1, 0);
                a.ldr(Size::X, 3, 1, 0);
            },
            target: END - 8,
            result: 5,
            dirty: 1,
        },
        Write {
            name: "DC ZVA",
            body: |a| {
                a.dc_zva(1);
                a.ldr(Size::X, 3, 1, 8);
            },
            target: DATA,
            result: 0,
            dirty: 1,
        },
        Write {
            name: "write code to a page, then execute it",
            body: |a| {
                // movz x3, #7 ; ret
                a.mov_imm(4, 0xd65f_03c0_d280_00e3);
                a.str(Size::X, 4, 1, 0);
                a.dc_cvau(1);
                a.dsb_ish();
                a.ic_ivau(1);
                a.dsb_ish();
                a.isb();
                a.blr(1);
            },
            target: DATA,
            result: 7,
            dirty: 1,
        },
    ]);
}

#[test]
fn exclusive_stores_to_protected_pages_are_tracked() {
    check_writes(&[Write {
        name: "LDXR/STXR",
        body: |a| {
            let retry = a.here();
            a.ldxr(3, 1);
            a.add(3, 3, 2);
            a.stxr(4, 3, 1);
            a.cbnz(4, retry);
        },
        target: DATA,
        result: FILL + 5,
        dirty: 1,
    }]);
}

#[test]
fn atomics_on_protected_pages_are_tracked() {
    check_writes(&[
        Write {
            name: "LDADD",
            body: |a| {
                a.ldadd(2, 4, 1);
                a.ldr(Size::X, 3, 1, 0);
            },
            target: DATA,
            result: FILL + 5,
            dirty: 1,
        },
        Write {
            name: "SWP",
            body: |a| {
                a.swp(2, 4, 1);
                a.ldr(Size::X, 3, 1, 0);
            },
            target: DATA,
            result: 5,
            dirty: 1,
        },
        Write {
            name: "CAS",
            body: |a| {
                a.mov_imm(4, FILL);
                a.cas(4, 2, 1);
                a.ldr(Size::X, 3, 1, 0);
            },
            target: DATA,
            result: 5,
            dirty: 1,
        },
    ]);
}

#[test]
fn an_stp_off_the_end_of_ram_faults_at_the_end() {
    let code = guest(|a| {
        a.hvc(2);
        a.mov_imm(1, END - 8);
        a.stp(1, 1, 1, 0);
        a.hvc(1);
    });
    let mut vm = boot_to_snapshot(&code);
    for _ in 0..3 {
        assert_eq!(run(&mut vm), fault(END, true));
        restore(&mut vm);
    }
}

/// A guest that enables its own MMU without a TLBI must not read through a
/// translation that the previous run left in the TLB.
#[test]
fn stage1_translations_do_not_leak_between_runs() {
    for guest_writes in [false, true] {
        for full_restore in [false, true] {
            let stale = stale_translations(guest_writes, full_restore);
            assert_eq!(
                stale, 0,
                "stale runs of 200, guest writes: {guest_writes}, full restore: {full_restore}"
            );
        }
    }
}

/// Counts runs that used the previous run's mapping. Without `guest_writes`, a
/// restore has no page to re-protect, which is how the leak once happened.
fn stale_translations(guest_writes: bool, full_restore: bool) -> u32 {
    const L2: u64 = RAM_BASE + 0xc000;
    let block = |pa: u64| (pa | 1 << 10 | 3 << 8 | 1 << 2 | 1).to_le_bytes();
    let code = guest(|a| {
        enable_mmu(a);
        // L1 entry 2 (VA 2 GiB) points at a level 2 table.
        a.mov_imm(1, RAM_BASE + 0x8000);
        a.mov_imm(2, L2 | 3);
        a.str(Size::X, 2, 1, 16);
        a.dsb_ish();
        a.isb();
        a.hvc(2);
        // No TLBI: the guest relies on finding the TLB empty.
        if guest_writes {
            a.mov_imm(1, DATA);
            a.str(Size::X, 1, 1, 0);
        }
        a.mov_imm(1, 0x8000_0000);
        a.ldr(Size::X, 3, 1, 0);
        halt_with(a, 3);
    });
    let mut vm = boot(&code);
    vm.write_guest_mem(RAM_BASE + 0x20_0000, &0xaau64.to_le_bytes()).unwrap();
    vm.write_guest_mem(RAM_BASE + 0x40_0000, &0xbbu64.to_le_bytes()).unwrap();
    assert_eq!(run(&mut vm), ExitReason::SnapshotRequested);
    vm.take_snapshot().unwrap();
    let mut stale = 0;
    for _ in 0..100 {
        for (pa, value) in [(RAM_BASE + 0x20_0000, 0xaa), (RAM_BASE + 0x40_0000, 0xbb)] {
            vm.write_guest_mem(L2, &block(pa)).unwrap();
            match run(&mut vm) {
                ExitReason::Halted { code } if code == value => {}
                ExitReason::Halted { code: 0xaa | 0xbb } => stale += 1,
                other => panic!("{other:?}"),
            }
            if full_restore {
                vm.full_restore_snapshot().unwrap();
            } else {
                restore(&mut vm);
            }
        }
    }
    stale
}

/// A documented limit, not a goal: jumping to an unmapped vector after an
/// earlier exception looks exactly like taking a new one.
#[test]
fn a_jump_to_an_unmapped_vector_after_an_exception_is_misreported() {
    let jump = |a: &mut Asm| {
        a.msr(SysReg::VBAR_EL1, XZR);
        a.isb();
        a.mov_imm(1, 0x200);
        a.br(1);
    };
    // Without an earlier exception the report is right.
    assert_eq!(run(&mut boot(&guest(jump))), fault(0x200, false));

    let handled_first = guest(|a| {
        let vectors = a.label();
        a.adr(1, vectors);
        a.msr(SysReg::VBAR_EL1, 1);
        a.isb();
        a.brk(7);
        while a.offset() < 0x800 + 0x200 {
            if a.offset() == 0x800 {
                a.bind(vectors);
            }
            a.nop();
        }
        jump(a);
    });
    let brk = ExitReason::IllegalInstruction { esr: 0xf200_0007, pc: RAM_BASE + 12 };
    assert_eq!(run(&mut boot(&handled_first)), brk);
}

// Debug registers.

const fn debug_reg(n: u32, op2: u32) -> SysReg {
    SysReg::new(2, 0, 0, n, op2)
}
const MDSCR_EL1: SysReg = debug_reg(2, 2);

/// With `x0 = 1` plants a breakpoint or watchpoint and halts with 1. Otherwise
/// enables debug exceptions and does what would trigger it, planting it first if
/// `x0 = 2`. Halts with 2 if nothing fires.
fn debug_trap_guest(watchpoint: bool) -> Vec<u8> {
    // Enabled at EL1. The watchpoint matches loads and stores of all 8 bytes.
    let (op2, control) = if watchpoint { (6, 0x1ffb) } else { (4, 0x1e3) };
    guest(|a| {
        let (enable, trigger) = (a.label(), a.label());
        a.hvc(2);
        if watchpoint {
            a.mov_imm(1, DATA);
        } else {
            a.adr(1, trigger);
        }
        a.cbz(0, enable);
        a.msr(debug_reg(0, op2), 1);
        a.mov_imm(2, control);
        a.msr(debug_reg(0, op2 + 1), 2);
        a.isb();
        a.sub_imm(3, 0, 1);
        a.cbnz(3, enable);
        a.hvc(1);
        a.bind(enable);
        a.mov_imm(2, 0xa000); // MDE, KDE
        a.msr(MDSCR_EL1, 2);
        a.emit(0xd503_48ff); // msr daifclr, #8
        a.isb();
        a.bind(trigger);
        a.ldr(Size::X, 4, 1, 0);
        a.mov_imm(0, 2);
        a.hvc(1);
    })
}

#[test]
fn breakpoints_and_watchpoints_do_not_leak_between_runs() {
    for (watchpoint, class) in [(false, 0x31), (true, 0x35)] {
        let mut vm = boot_to_snapshot(&debug_trap_guest(watchpoint));
        let mut start = |mode: u64, full: bool| {
            vm.set_reg(0, mode).unwrap();
            let reason = run(&mut vm);
            restore_by(&mut vm, full);
            reason
        };
        for full in [false, true] {
            assert_eq!(start(0, full), halted(2), "fresh guest");
            // Proves that the trigger works, so that silence means something.
            let fired = start(2, full);
            assert!(
                matches!(fired, ExitReason::IllegalInstruction { esr, .. } if esr >> 26 == class),
                "watchpoint {watchpoint}: {fired:?}"
            );
            assert_eq!(start(0, full), halted(2), "fired in the previous run");
            assert_eq!(start(1, full), halted(1));
            assert_eq!(start(0, full), halted(2), "planted in the previous run");
        }
    }
}

#[test]
fn debug_registers_set_before_the_snapshot_are_part_of_it() {
    let code = guest(|a| {
        a.mov_imm(1, DATA);
        a.msr(debug_reg(1, 4), 1);
        a.hvc(2);
        a.mrs(0, debug_reg(1, 4));
        a.msr(debug_reg(1, 4), XZR);
        a.mrs(1, debug_reg(1, 4));
        a.hvc(1);
    });
    let mut vm = boot_to_snapshot(&code);
    for i in 0..10 {
        assert_eq!(run(&mut vm), halted(DATA));
        assert_eq!(vm.get_reg(1).unwrap(), 0);
        restore_by(&mut vm, i % 2 == 0);
    }
}

#[test]
fn debug_registers_we_cannot_restore_are_out_of_reach() {
    // DBGBVR15_EL1 (not implemented by any Apple CPU so far), OSLAR_EL1 and
    // DBGCLAIMSET_EL1.
    for reg in [debug_reg(15, 4), SysReg::new(2, 0, 1, 0, 4), SysReg::new(2, 0, 7, 8, 6)] {
        let reason = run(&mut boot(&guest(|a| a.msr(reg, XZR))));
        assert!(matches!(reason, ExitReason::IllegalInstruction { pc: RAM_BASE, .. }), "{reason:?}");
    }
}

/// Writes every architected system register the guest can both read and write,
/// several ways, and insists that a restore undoes it.
#[test]
fn no_system_register_survives_a_restore() {
    const LIMITS: RunLimits = RunLimits { max_exits: 100, timeout: Duration::from_millis(20) };
    const WRITE: u64 = RAM_BASE + 8;
    let template = |reg: SysReg| {
        guest(|a| {
            let read = a.label();
            a.hvc(2);
            a.cbz(0, read);
            a.msr(reg, 1);
            a.isb();
            a.hvc(1);
            a.bind(read);
            a.mrs(0, reg);
            a.hvc(1);
        })
    };
    let mut vm = boot_to_snapshot(&template(SysReg::TPIDR_EL1));
    // Runs with the register patched in, then restores, which undoes the patch.
    let mut start = |code: &[u8], write: Option<u64>| {
        vm.write_guest_mem(WRITE, &code[8..]).unwrap();
        vm.set_reg(0, write.is_some().into()).unwrap();
        vm.set_reg(1, write.unwrap_or(0)).unwrap();
        let reason = vm.run(LIMITS).unwrap();
        vm.restore_snapshot().unwrap();
        reason
    };
    let mut writable = 0;
    let mut leaks = Vec::new();
    for encoding in 0..1u32 << 15 {
        let field = |low: u32, width: u32| (encoding >> low) & ((1 << width) - 1);
        let (op0, op1, crn, crm, op2) =
            (2 + field(14, 1), field(11, 3), field(7, 4), field(3, 4), field(0, 3));
        // CRn 11 and 15 are implementation defined.
        if op0 == 3 && (crn == 11 || crn == 15) {
            continue;
        }
        // Bits of the physical core, which change when macOS moves the thread, and
        // which no guest can set (FINDINGS 14).
        let of_the_core = match (op0, op1, crn, crm, op2) {
            (2, 0, 0, 2, 2) | (2, 3, 0, 1, 0) => 3 << 29, // MDSCR_EL1, MDCCSR_EL0
            (3, 1, 0, 0, 0) => u64::MAX,                  // CCSIDR_EL1
            _ => 0,
        };
        let read = |start: &mut dyn FnMut(&[u8], Option<u64>) -> ExitReason, code: &[u8]| match start(code, None) {
            ExitReason::Halted { code } => Ok(code & !of_the_core),
            other => Err(other),
        };
        let code = template(SysReg::new(op0, op1, crn, crm, op2));
        let Ok(before) = read(&mut start, &code) else { continue };
        if read(&mut start, &code) != Ok(before) {
            continue; // A counter.
        }
        let mut accepted = false;
        for flip in [1, 2, 0x5555_5555_5555_5555, 0xaaaa_aaaa_aaaa_aaaa, u64::MAX] {
            accepted |= matches!(start(&code, Some(before ^ flip)), ExitReason::Halted { .. });
            let after = read(&mut start, &code);
            if after != Ok(before) {
                leaks.push(format!("S{op0}_{op1}_C{crn}_C{crm}_{op2}: {before:#x}, then {after:x?}"));
                break;
            }
        }
        writable += u32::from(accepted);
    }
    assert!(leaks.is_empty(), "{leaks:#?}");
    // Guards against a sweep that silently tests nothing.
    assert!(writable >= 40, "only {writable} writable registers found");
    println!("{writable} writable registers");
}
