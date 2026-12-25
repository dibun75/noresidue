//! Deterministic bare-metal AArch64 guest payloads.
//!
//! Each function returns machine code to load at offset 0 of guest RAM.
//! Guests that issue `HVC #2` do so once, before touching any other RAM.

pub mod asm;

use asm::{Asm, Cond, Label, Size, SP, XZR};

/// First page written by [`snapshot_dirty_storm`]: 2 MiB into RAM.
pub const STORM_BASE_IPA: u64 = 0x4020_0000;

// The SPEC section 2 addresses. This crate has no dependency on the VMM, so that
// the payloads can be built and inspected anywhere.
const UART: u64 = 0x0900_0000;
const RAM: u64 = 0x4000_0000;
const PAGE: u64 = 16_384;

const HALT: u16 = 1;
const SNAPSHOT: u16 = 2;
const PANIC: u16 = 3;

/// `Halted` codes of [`fuzz_parser_target`].
pub mod fuzz_code {
    /// Every record was processed.
    pub const OK: u64 = 0;
    /// Shorter than the header, or the magic is wrong.
    pub const BAD_MAGIC: u64 = 1;
    /// A record header or payload runs past the end of the input.
    pub const TRUNCATED: u64 = 2;
    pub const UNKNOWN_TYPE: u64 = 3;
    /// The payload length is wrong for the record type.
    pub const BAD_LENGTH: u64 = 4;
    /// A field is out of range.
    pub const REJECTED: u64 = 5;
}

/// The `GuestPanic` code of [`fuzz_parser_target`]'s planted assertion.
pub const FUZZ_PANIC_CODE: u64 = 0xa55e;

fn halt(a: &mut Asm, code: u64) {
    a.mov_imm(0, code);
    a.hvc(HALT);
}

fn build(body: impl FnOnce(&mut Asm)) -> Vec<u8> {
    let mut a = Asm::new();
    body(&mut a);
    a.finish()
}

/// Prints `Hello from EL1!\n`.
///
/// Expected exit: `Halted { code: 0 }`.
pub fn hello_uart() -> Vec<u8> {
    build(|a| {
        a.mov_imm(1, UART);
        for &byte in b"Hello from EL1!\n" {
            a.movz(0, byte.into(), 0);
            a.str(Size::B, 0, 1, 0);
        }
        halt(a, 0);
    })
}

/// `HVC #2`, then one 8-byte store to each of `num_pages` consecutive 16 KiB
/// pages from [`STORM_BASE_IPA`], then `Halted { code: num_pages }`.
///
/// The value stored is the number of pages still to go, which is never zero, so
/// every written page differs from zeroed RAM. The default 16 MiB of RAM holds
/// 896 storm pages; past the end of RAM the guest stops with
/// `UnmappedMemoryFault { ipa: <end of RAM>, is_write: true }`.
pub fn snapshot_dirty_storm(num_pages: u32) -> Vec<u8> {
    storm(num_pages, 1)
}

/// [`snapshot_dirty_storm`], but writing every second page: page `i` is at
/// [`STORM_BASE_IPA`]` + i * 32 KiB`.
///
/// No two dirty pages are adjacent, so a restore cannot merge any of them. This
/// is the worst case for per-page restore cost. 64 MiB of RAM holds 1,984 such
/// pages and 16 MiB holds 448.
pub fn snapshot_dirty_scattered(num_pages: u32) -> Vec<u8> {
    storm(num_pages, 2)
}

fn storm(num_pages: u32, stride_pages: u64) -> Vec<u8> {
    build(|a| {
        a.hvc(SNAPSHOT);
        a.mov_imm(1, STORM_BASE_IPA);
        a.mov_imm(2, num_pages.into());
        let (next, done) = (a.label(), a.label());
        a.bind(next);
        a.cbz(2, done);
        a.str(Size::X, 2, 1, 0);
        a.add_imm(1, 1, (stride_pages * PAGE) as u32);
        a.sub_imm(2, 2, 1);
        a.b(next);
        a.bind(done);
        halt(a, num_pages.into());
    })
}

/// A record parser with planted bugs, for fuzzing.
///
/// Issues `HVC #2` first. The host then writes the message to guest RAM
/// (normally `INPUT_IPA`), puts its address in `x0` and its length in `x1`, and
/// runs. No byte outside `x0 .. x0 + x1` is ever read.
///
/// # Message
///
/// ```text
/// 'H' 'V' 'F' 'Z'  count:u8  record * count        (trailing bytes are ignored)
/// record = type:u8  len:u8  payload:[u8; len]
/// ```
///
/// | type | name  | payload                    | effect                                   |
/// |------|-------|----------------------------|------------------------------------------|
/// | 1    | PRINT | any bytes                  | writes them to the UART                  |
/// | 2    | STORE | slot:u8, data:[u8; 1..=8]  | copies `data` to scratch page `slot<64`  |
/// | 3    | CHECK | a:u8, b:u8                 | **bug**: panics if `a ^ b == 0xA5`       |
/// | 4    | POKE  | index:i8, value:u8         | stores `value` in scratch page `index`   |
/// | 5    | OP    | opcode:u8                  | runs one of four handlers                |
/// | 6    | SKIP  | stride:u8                  | counts to 16 in steps of `stride`        |
///
/// Scratch page `n` is at [`STORM_BASE_IPA`]` + n * 16 KiB`. After each record
/// the guest increments a counter in scratch page 64.
///
/// # Planted bugs
///
/// * CHECK with `a ^ b == 0xA5`: `GuestPanic { code: FUZZ_PANIC_CODE }`.
/// * POKE bounds-checks `index < 64` as signed. A negative index is scaled by
///   4 MiB: `UnmappedMemoryFault { ipa: STORM_BASE_IPA - (-index << 22),
///   is_write: true }`.
/// * OP accepts `opcode <= 4` but has four handlers. Opcode 4 runs into a `UDF`:
///   `IllegalInstruction`.
/// * SKIP with stride 0 never ends: `Timeout`.
///
/// Every other input gives `Halted` with a [`fuzz_code`].
pub fn fuzz_parser_target() -> Vec<u8> {
    build(parser)
}

// x19 cursor, x20 end of input, x21 records left, x22 next record,
// x23 UART, x24 scratch base, x3 record type, x4 payload length.
fn parser(a: &mut Asm) {
    let bad_magic = a.label();
    let truncated = a.label();
    let unknown = a.label();
    let bad_length = a.label();
    let rejected = a.label();
    let (next_record, record_done, finished) = (a.label(), a.label(), a.label());
    let [print, store, check, poke, op, skip] = std::array::from_fn(|_| a.label());

    a.hvc(SNAPSHOT);
    a.mov(19, 0);
    a.add(20, 0, 1);
    a.cmp_imm(1, 5);
    a.b_cond(Cond::Lo, bad_magic);
    // Byte loads only: with the MMU off an unaligned access faults.
    for (i, &byte) in b"HVFZ".iter().enumerate() {
        a.ldr(Size::B, 2, 19, i as u32);
        a.cmp_imm(2, byte.into());
        a.b_cond(Cond::Ne, bad_magic);
    }
    a.ldr(Size::B, 21, 19, 4);
    a.add_imm(19, 19, 5);
    a.mov_imm(23, UART);
    a.mov_imm(24, STORM_BASE_IPA);

    a.bind(next_record);
    a.cbz(21, finished);
    a.sub(2, 20, 19);
    a.cmp_imm(2, 2);
    a.b_cond(Cond::Lo, truncated);
    a.ldr(Size::B, 3, 19, 0);
    a.ldr(Size::B, 4, 19, 1);
    a.add_imm(19, 19, 2);
    a.sub(2, 20, 19);
    a.cmp(2, 4);
    a.b_cond(Cond::Lo, truncated);
    a.add(22, 19, 4);
    for (kind, handler) in [print, store, check, poke, op, skip].into_iter().enumerate() {
        a.cmp_imm(3, kind as u32 + 1);
        a.b_cond(Cond::Eq, handler);
    }
    a.b(unknown);

    a.bind(record_done);
    a.add_imm(2, 24, (64 * PAGE) as u32);
    a.ldr(Size::X, 5, 2, 0);
    a.add_imm(5, 5, 1);
    a.str(Size::X, 5, 2, 0);
    a.mov(19, 22);
    a.sub_imm(21, 21, 1);
    a.b(next_record);

    let require_len = |a: &mut Asm, len: u32, bad: Label| {
        a.cmp_imm(4, len);
        a.b_cond(Cond::Ne, bad);
    };

    a.bind(print);
    let byte = a.here();
    a.cbz(4, record_done);
    a.ldr_post(Size::B, 5, 19, 1);
    a.str(Size::B, 5, 23, 0);
    a.sub_imm(4, 4, 1);
    a.b(byte);

    a.bind(store);
    a.cmp_imm(4, 2);
    a.b_cond(Cond::Lo, bad_length);
    a.cmp_imm(4, 9);
    a.b_cond(Cond::Hi, bad_length);
    a.ldr_post(Size::B, 5, 19, 1);
    a.cmp_imm(5, 64);
    a.b_cond(Cond::Hs, rejected);
    a.add_lsl(6, 24, 5, 14);
    a.sub_imm(4, 4, 1);
    let copy = a.here();
    a.ldr_post(Size::B, 5, 19, 1);
    a.str_post(Size::B, 5, 6, 1);
    a.subs_imm(4, 4, 1);
    a.b_cond(Cond::Ne, copy);
    a.b(record_done);

    a.bind(check);
    require_len(a, 2, bad_length);
    a.ldr(Size::B, 5, 19, 0);
    a.ldr(Size::B, 6, 19, 1);
    a.eor(5, 5, 6);
    a.cmp_imm(5, 0xa5);
    a.b_cond(Cond::Ne, record_done);
    a.mov_imm(0, FUZZ_PANIC_CODE);
    a.hvc(PANIC);

    a.bind(poke);
    require_len(a, 2, bad_length);
    a.ldr(Size::B, 5, 19, 0);
    a.ldr(Size::B, 6, 19, 1);
    a.sxtb(5, 5);
    // The planted bug: a signed comparison lets negative indexes through.
    a.cmp_imm(5, 64);
    a.b_cond(Cond::Ge, rejected);
    let (negative, write) = (a.label(), a.label());
    a.cmp_imm(5, 0);
    a.b_cond(Cond::Lt, negative);
    a.add_lsl(7, 24, 5, 14);
    a.b(write);
    a.bind(negative);
    a.add_lsl(7, 24, 5, 22);
    a.bind(write);
    a.str(Size::B, 6, 7, 0);
    a.b(record_done);

    a.bind(op);
    require_len(a, 1, bad_length);
    a.ldr(Size::B, 5, 19, 0);
    // The planted bug: there are four handlers, so this should be `Hs`.
    a.cmp_imm(5, 4);
    a.b_cond(Cond::Hi, rejected);
    let table = a.label();
    a.adr(6, table);
    a.add_lsl(6, 6, 5, 2);
    a.br(6);
    let handlers: [Label; 4] = std::array::from_fn(|_| a.label());
    a.bind(table);
    for handler in handlers {
        a.b(handler);
    }
    a.udf(0);
    for (n, handler) in handlers.into_iter().enumerate() {
        a.bind(handler);
        a.movz(7, n as u16 + 1, 0);
        a.str(Size::B, 7, 24, n as u32);
        a.b(record_done);
    }

    a.bind(skip);
    require_len(a, 1, bad_length);
    a.ldr(Size::B, 5, 19, 0);
    a.mov(6, XZR);
    let step = a.here();
    // The planted bug: a zero stride makes no progress.
    a.add(6, 6, 5);
    a.cmp_imm(6, 16);
    a.b_cond(Cond::Lo, step);
    a.b(record_done);

    for (label, code) in [
        (finished, fuzz_code::OK),
        (bad_magic, fuzz_code::BAD_MAGIC),
        (truncated, fuzz_code::TRUNCATED),
        (unknown, fuzz_code::UNKNOWN_TYPE),
        (bad_length, fuzz_code::BAD_LENGTH),
        (rejected, fuzz_code::REJECTED),
    ] {
        a.bind(label);
        halt(a, code);
    }
}

/// A valid message for [`fuzz_parser_target`] that uses every record type and
/// trips no bug. It prints `seed` and halts with [`fuzz_code::OK`].
pub fn fuzz_seed_input() -> Vec<u8> {
    let records: [(u8, &[u8]); 6] = [
        (1, b"seed"),
        (2, &[1, 0xde, 0xad, 0xbe, 0xef]),
        (3, &[1, 2]),
        (4, &[3, 0x7f]),
        (5, &[1]),
        (6, &[4]),
    ];
    let mut message = b"HVFZ".to_vec();
    message.push(records.len() as u8);
    for (kind, payload) in records {
        message.push(kind);
        message.push(payload.len() as u8);
        message.extend_from_slice(payload);
    }
    message
}

/// Stores 8 bytes just below RAM, in the guard region.
///
/// Expected exit: `UnmappedMemoryFault { ipa: 0x3FFF_FFF8, is_write: true }`.
pub fn adversarial_oob_write() -> Vec<u8> {
    build(|a| {
        a.mov_imm(1, RAM - 8);
        a.str(Size::X, 1, 1, 0);
        halt(a, 0);
    })
}

/// Loads a byte from near address zero.
///
/// Expected exit: `UnmappedMemoryFault { ipa: 0x1000, is_write: false }`.
pub fn adversarial_oob_read() -> Vec<u8> {
    build(|a| {
        a.mov_imm(1, 0x1000);
        a.ldr(Size::B, 0, 1, 0);
        halt(a, 0);
    })
}

/// Executes `UDF #0` as its third instruction.
///
/// Expected exit: `IllegalInstruction { esr: 0x0200_0000, pc: 0x4000_0008 }`
/// (class 0, unknown reason, 32-bit instruction).
pub fn adversarial_illegal_insn() -> Vec<u8> {
    build(|a| {
        a.nop();
        a.nop();
        a.udf(0);
        halt(a, 0);
    })
}

/// Branches to itself without ever exiting.
///
/// Expected exit: `Timeout`.
pub fn adversarial_infinite_loop() -> Vec<u8> {
    build(|a| {
        let spin = a.here();
        a.b(spin);
    })
}

/// Writes `A` to the UART forever.
///
/// Expected exit: `ExitLimitExceeded` or `Timeout`, whichever limit comes first.
pub fn adversarial_uart_flood() -> Vec<u8> {
    build(|a| {
        a.mov_imm(1, UART);
        a.movz(0, b'A'.into(), 0);
        let again = a.here();
        a.str(Size::B, 0, 1, 0);
        a.b(again);
    })
}

/// MMIO transfers that name register 31, between a `<` and a `>`: three stores
/// of the zero register, then loads that must discard their result.
///
/// A VMM that took 31 for a register index would read or overwrite `PC`.
///
/// Expected exit: `Halted { code: 0 }` with serial output `<\0\0\0>`.
/// `Halted { code: 1 }` means that `SP` changed.
pub fn adversarial_xzr_mmio_store() -> Vec<u8> {
    build(|a| {
        a.mov_imm(1, UART);
        a.add_imm(9, SP, 0);
        a.movz(0, b'<'.into(), 0);
        a.str(Size::B, 0, 1, 0);
        a.str(Size::B, XZR, 1, 0);
        a.str(Size::W, XZR, 1, 0);
        a.str(Size::X, XZR, 1, 0);
        a.ldr(Size::B, XZR, 1, 0);
        a.ldr(Size::W, XZR, 1, 0);
        a.ldr(Size::X, XZR, 1, 0);
        a.movz(0, b'>'.into(), 0);
        a.str(Size::B, 0, 1, 0);
        a.add_imm(10, SP, 0);
        let changed = a.label();
        a.cmp(9, 10);
        a.b_cond(Cond::Ne, changed);
        halt(a, 0);
        a.bind(changed);
        halt(a, 1);
    })
}

/// `HVC #2`, then calls a function that returns 1, overwrites its first
/// instruction so that it returns 2, and calls it again.
///
/// Expected exit: `Halted { code: 0x12 }`, on every run from the snapshot. 0x22
/// means a restore left the patched code in the instruction cache; 0x11 means
/// the patch never took effect.
pub fn adversarial_self_modifying_code() -> Vec<u8> {
    let patched = {
        let mut a = Asm::new();
        a.movz(0, 2, 0);
        u32::from_le_bytes(a.finish().try_into().expect("one instruction"))
    };
    build(|a| {
        let function = a.label();
        a.hvc(SNAPSHOT);
        a.adr(9, function);
        a.blr(9);
        a.mov(20, 0);
        a.mov_imm(1, patched.into());
        a.str(Size::W, 1, 9, 0);
        // Clean the data cache to the point of unification, then discard the
        // stale instructions.
        a.dc_cvau(9);
        a.dsb_ish();
        a.ic_ivau(9);
        a.dsb_ish();
        a.isb();
        a.blr(9);
        a.add_lsl(0, 0, 20, 4);
        a.hvc(HALT);
        a.bind(function);
        a.movz(0, 1, 0);
        a.ret();
    })
}
