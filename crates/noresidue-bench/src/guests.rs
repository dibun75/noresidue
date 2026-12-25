//! Tiny guests for the exit-cost measurements, hand encoded. The words were
//! checked with `clang -c -arch arm64` and `otool -t`.

fn assemble(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Writes `A` to the UART, then halts.
pub fn one_byte() -> Vec<u8> {
    assemble(&[
        0xd2a1_2001, // movz x1, #0x900, lsl #16
        0x5280_0820, // movz w0, #0x41
        0x3900_0020, // strb w0, [x1]
        0xd400_0022, // hvc #1
    ])
}

/// The immediate is not one noresidue defines, so the host reads no register and
/// the exit is as bare as `Vm::run` can make it.
pub const BARE_HVC_IMM: u16 = 0x10;

pub fn hvc_loop() -> Vec<u8> {
    assemble(&[
        0xd400_0202, // hvc #0x10
        0x17ff_ffff, // b .-4
    ])
}

/// Stores to `[x1]` forever; the host points X1 at the UART.
pub fn uart_loop() -> Vec<u8> {
    assemble(&[
        0x3900_0020, // strb w0, [x1]
        0x17ff_ffff, // b .-4
    ])
}
