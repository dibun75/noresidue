//! Hardware smoke tests with guests assembled inline by rustc.

use noresidue_core::*;
use std::arch::global_asm;
use std::time::{Duration, Instant};

/// Assembles a guest and defines a function returning its machine code.
macro_rules! guest {
    ($name:ident, $($line:literal),+ $(,)?) => {
        global_asm!(
            ".p2align 2",
            concat!("_guest_", stringify!($name), "_start:"),
            $($line,)+
            concat!("_guest_", stringify!($name), "_end:"),
        );
        fn $name() -> &'static [u8] {
            extern "C" {
                #[link_name = concat!("guest_", stringify!($name), "_start")]
                static START: u8;
                #[link_name = concat!("guest_", stringify!($name), "_end")]
                static END: u8;
            }
            // SAFETY: both symbols are in the assembly above, in this order.
            unsafe {
                let start = &raw const START;
                std::slice::from_raw_parts(start, (&raw const END).offset_from(start) as usize)
            }
        }
    };
}

const LIMITS: RunLimits = RunLimits { max_exits: 100_000, timeout: Duration::from_secs(5) };
const MIB: usize = 1024 * 1024;

fn boot(code: &[u8]) -> Vm {
    let mut vm = Vm::new(VmConfig::default()).unwrap();
    vm.load_binary(0, code).unwrap();
    vm
}

fn boot_to_snapshot(code: &[u8]) -> Vm {
    let mut vm = boot(code);
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::SnapshotRequested);
    vm.take_snapshot().unwrap();
    vm
}

guest!(uart_ok,
    "mov x1, #0x09000000",
    "mov w0, #'O'", "strb w0, [x1]",
    "mov w0, #'K'", "str w0, [x1]",
    "strb wzr, [x1]",
    "mov x5, #7", "ldr x5, [x1]", "ldr wzr, [x1]",
    "add x0, x5, #42",
    "hvc #1",
    "mov x0, #9", "hvc #3",
    "hvc #0x1234",
);

#[test]
fn uart_and_hypercalls() {
    let mut vm = boot(uart_ok());
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 42 });
    assert_eq!(vm.serial_output(), b"OK\0");
    let t = vm.telemetry();
    assert_eq!((t.mmio_uart_writes, t.other_exits, t.hvc_exits, t.total_exits), (3, 2, 1, 6));
    // PC is already past each HVC, so the guest resumes at the next one.
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::GuestPanic { code: 9 });
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::UnknownHypercall(0x1234));
}

// Dirties three pages (one twice), the stack page, and registers.
guest!(dirty,
    "mov x19, #0x1111",
    "hvc #2",
    "mov x1, #0x40200000",
    "mov x2, #0x4000",
    "str x19, [x1]", "str x19, [x1, #8]",
    "add x1, x1, x2", "str x19, [x1]",
    "add x1, x1, x2", "stp x19, x19, [x1]",
    "str x19, [sp, #-16]!",
    "mov x19, #0x2222",
    "mov x0, #0", "hvc #1",
);

#[test]
fn restore_copies_only_dirty_pages() {
    let mut vm = boot(dirty());
    assert!(!vm.verify_ram_matches_snapshot());
    assert!(matches!(vm.restore_snapshot(), Err(VmError::NoSnapshot)));
    assert!(matches!(vm.full_restore_snapshot(), Err(VmError::NoSnapshot)));
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::SnapshotRequested);
    vm.take_snapshot().unwrap();
    assert!(vm.verify_ram_matches_snapshot());

    for i in 1..=100u64 {
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 });
        assert_eq!(vm.telemetry().dirty_page_faults, 4 * i);
        assert!(!vm.verify_ram_matches_snapshot());
        assert_eq!(vm.get_reg(19).unwrap(), 0x2222);
        if i % 2 == 0 {
            vm.full_restore_snapshot().unwrap();
        } else {
            assert_eq!(vm.restore_snapshot().unwrap(), 4);
        }
        assert!(vm.verify_ram_matches_snapshot());
        assert_eq!(vm.get_reg(19).unwrap(), 0x1111);
    }
    let t = vm.telemetry();
    assert_eq!((t.total_resets, t.last_dirty_pages), (100, 4));
    assert_eq!(vm.restore_snapshot().unwrap(), 0);
}

guest!(load_then_store,
    "hvc #2", "mov x1, #0x40200000", "ldr x3, [x1]", "str x1, [x1]", "hvc #1",
);
guest!(store_only, "hvc #2", "mov x1, #0x40200000", "str x1, [x1]", "hvc #1");

/// The two raise different faults (permission and translation) on hardware.
#[test]
fn first_store_is_tracked_whether_or_not_the_page_was_read() {
    for code in [load_then_store(), store_only()] {
        let mut vm = boot_to_snapshot(code);
        for _ in 0..3 {
            assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 });
            assert_eq!(vm.restore_snapshot().unwrap(), 1);
            assert!(vm.verify_ram_matches_snapshot());
        }
    }
}

#[test]
fn host_writes_are_rolled_back_too() {
    let mut vm = boot_to_snapshot(dirty());
    // Straddles a page boundary.
    vm.write_guest_mem(INPUT_IPA + PAGE_SIZE as u64 - 2, b"abcd").unwrap();
    assert!(!vm.verify_ram_matches_snapshot());
    assert_eq!(vm.restore_snapshot().unwrap(), 2);
    assert!(vm.verify_ram_matches_snapshot());

    // The guest writes a page that the host dirtied first.
    vm.write_guest_mem(0x4020_0000, b"host").unwrap();
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 });
    assert_eq!(vm.restore_snapshot().unwrap(), 4);
    assert!(vm.verify_ram_matches_snapshot());
    assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 });
    assert_eq!(vm.restore_snapshot().unwrap(), 4);
}

guest!(oob_read, "mov x1, #0x1234", "ldrb w0, [x1]");
guest!(oob_write, "mov x1, #0x80000000", "str x0, [x1, #8]");
guest!(uart_offset, "mov x1, #0x09000000", "str w0, [x1, #4]");
guest!(uart_pair, "mov x1, #0x09000000", "stp x0, x0, [x1]");
guest!(wild_jump, "mov x1, #0x5000", "br x1");

#[test]
fn unmapped_accesses_report_the_exact_address() {
    for (code, ipa, is_write) in [
        (oob_read(), 0x1234, false),
        (oob_write(), 0x8000_0008, true),
        (uart_offset(), UART_IPA + 4, true),
        (uart_pair(), UART_IPA, true),
        (wild_jump(), 0x5000, false),
    ] {
        let got = boot(code).run(LIMITS).unwrap();
        assert_eq!(got, ExitReason::UnmappedMemoryFault { ipa, is_write });
    }
}

guest!(undefined, "nop", "udf #0");
guest!(smc, "smc #0");
guest!(breakpoint, "brk #7");

#[test]
fn illegal_instructions_report_their_own_pc() {
    for (code, class, pc) in [
        (undefined(), 0x00, RAM_BASE + 4),
        (smc(), 0x17, RAM_BASE),
        (breakpoint(), 0x3c, RAM_BASE),
    ] {
        match boot(code).run(LIMITS).unwrap() {
            ExitReason::IllegalInstruction { esr, pc: at } => {
                assert_eq!((esr::exception_class(esr), at), (class, pc));
            }
            other => panic!("class {class:#x}: {other:?}"),
        }
    }
}

guest!(spin, "b .");
guest!(uart_spin, "mov x1, #0x09000000", "2:", "strb w0, [x1]", "b 2b");
guest!(wfi_spin, "3:", "wfi", "b 3b");

#[test]
fn timeout_preempts_every_kind_of_loop() {
    let limits = RunLimits { max_exits: u64::MAX, timeout: Duration::from_millis(50) };
    for code in [spin(), uart_spin(), wfi_spin()] {
        let mut vm = boot(code);
        for _ in 0..3 {
            let start = Instant::now();
            assert_eq!(vm.run(limits).unwrap(), ExitReason::Timeout);
            let took = start.elapsed();
            assert!(took >= limits.timeout && took < Duration::from_millis(500), "{took:?}");
        }
    }
}

#[test]
fn exit_limit_and_serial_cap() {
    let config = VmConfig { serial_buffer_cap: 10, ..VmConfig::default() };
    let mut vm = Vm::new(config).unwrap();
    vm.load_binary(0, uart_spin()).unwrap();
    for (max_exits, total) in [(0, 0), (25, 25)] {
        let limits = RunLimits { max_exits, ..LIMITS };
        assert_eq!(vm.run(limits).unwrap(), ExitReason::ExitLimitExceeded);
        assert_eq!(vm.telemetry().total_exits, total);
    }
    assert_eq!((vm.serial_output().len(), vm.serial_dropped()), (10, 15));
}

// Runs for roughly 20 us, so that a deadline often lands near its end.
guest!(short_loop,
    "hvc #2", "mov x0, #20000", "4:", "subs x0, x0, #1", "b.ne 4b", "hvc #1",
);

#[test]
fn a_late_watchdog_never_leaks_into_the_next_run() {
    let mut vm = boot_to_snapshot(short_loop());
    let mut timeouts = 0;
    for i in 0..5_000u64 {
        let tight = RunLimits { timeout: Duration::from_nanos(i * 10), ..LIMITS };
        match vm.run(tight).unwrap() {
            ExitReason::Timeout => timeouts += 1,
            other => assert_eq!(other, ExitReason::Halted { code: 0 }),
        }
        vm.restore_snapshot().unwrap();
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 }, "after {i}");
        vm.restore_snapshot().unwrap();
    }
    assert!(timeouts > 0);
}

// Sums every kind of register state that could survive a restore into x0, then
// pollutes it all.
guest!(register_leak,
    "mov x2, #(3 << 20)", "msr cpacr_el1, x2", "isb",
    "movi v7.16b, #0", "msr tpidr_el1, xzr", "msr tpidr_el0, xzr", "msr sp_el0, xzr",
    "msr fpsr, xzr",
    "hvc #2",
    "umov x0, v7.d[1]",
    "mrs x3, tpidr_el1", "orr x0, x0, x3",
    "mrs x3, tpidr_el0", "orr x0, x0, x3",
    "mrs x3, sp_el0", "orr x0, x0, x3",
    "mrs x3, fpsr", "orr x0, x0, x3",
    "orr x0, x0, x28",
    "mov x28, #0x10",
    "movi v7.16b, #0xff", "msr tpidr_el1, x28", "msr tpidr_el0, x28", "msr sp_el0, x28",
    "msr fpsr, x28",
    "msr cpacr_el1, xzr", "isb",
    "hvc #1",
);

#[test]
fn registers_do_not_leak_between_runs() {
    let mut vm = boot_to_snapshot(register_leak());
    for _ in 0..100 {
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0 });
        vm.restore_snapshot().unwrap();
    }
}

// Calls a function that returns 1, patches it to return 2, and calls it again.
guest!(patch_self,
    "hvc #2",
    "adr x9, 6f",
    "blr x9", "mov x20, x0",
    "ldr w1, 7f", "str w1, [x9]",
    "dc cvau, x9", "dsb ish", "ic ivau, x9", "dsb ish", "isb",
    "blr x9",
    "add x0, x0, x20, lsl #4",
    "hvc #1",
    ".p2align 6",
    "6:", "mov x0, #1", "ret",
    "7:", "mov x0, #2",
);

#[test]
fn restored_code_is_what_executes() {
    let mut vm = boot_to_snapshot(patch_self());
    for i in 0..1_000 {
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 0x12 }, "run {i}");
        if i % 10 == 0 {
            vm.full_restore_snapshot().unwrap();
        } else {
            assert_eq!(vm.restore_snapshot().unwrap(), 1);
        }
    }
}

#[test]
fn lifecycle_and_argument_checks() {
    for ram_size in [0, 4096, PAGE_SIZE + 1, 1 << 37] {
        let config = VmConfig { ram_size, ..VmConfig::default() };
        assert!(matches!(Vm::new(config), Err(VmError::InvalidConfig(_))));
    }
    for _ in 0..20 {
        let mut vm = boot(uart_ok());
        assert!(matches!(Vm::new(VmConfig::default()), Err(VmError::AlreadyActive)));
        assert_eq!(vm.run(LIMITS).unwrap(), ExitReason::Halted { code: 42 });
    }
    // Another thread has to wait for this one's VM.
    let vm = boot(uart_ok());
    let other = std::thread::spawn(|| boot(uart_ok()).run(LIMITS).unwrap());
    std::thread::sleep(Duration::from_millis(20));
    assert!(!other.is_finished());
    drop(vm);
    assert_eq!(other.join().unwrap(), ExitReason::Halted { code: 42 });

    let mut vm = boot(&[]);
    let end = RAM_BASE + 16 * MIB as u64;
    let mut buf = [0; 2];
    vm.read_guest_mem(end - 2, &mut buf).unwrap();
    for ipa in [0, RAM_BASE - 1, end - 1, u64::MAX] {
        assert!(matches!(vm.read_guest_mem(ipa, &mut buf), Err(VmError::OutOfBounds { .. })));
        assert!(matches!(vm.write_guest_mem(ipa, &buf), Err(VmError::OutOfBounds { .. })));
    }
    assert!(matches!(vm.load_binary(usize::MAX, &buf), Err(VmError::OutOfBounds { .. })));
    assert!(matches!(vm.set_reg(31, 0), Err(VmError::InvalidRegister(31))));
    assert!(matches!(vm.get_reg(31), Err(VmError::InvalidRegister(31))));
}
